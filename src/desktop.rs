use crate::uled::LED_NAME;
use std::io;
use std::path::Path;
use std::time::Duration;
use zbus::blocking::{connection::Builder, Connection, Proxy};
use zbus::zvariant::OwnedObjectPath;

const DESTINATION: &str = "org.freedesktop.UPower";
const ROOT: &str = "/org/freedesktop/UPower";
const INTERFACE: &str = "org.freedesktop.UPower.KbdBacklight";

/// A failed notification is retried, but never replayed after a newer change.
#[derive(Default)]
pub struct DesktopSync {
    pending: Option<u8>,
}

impl DesktopSync {
    pub fn queue(&mut self, brightness: u8) {
        self.pending = Some(brightness);
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }

    pub fn flush(&mut self, mut notify: impl FnMut(u8) -> io::Result<()>) -> io::Result<()> {
        if let Some(brightness) = self.pending {
            notify(brightness)?;
            self.pending = None;
        }
        Ok(())
    }
}

pub fn notify(brightness: u8) -> io::Result<()> {
    // uleds cannot emit brightness_hw_changed. Going through UPower's setter
    // both updates sysfs and emits the D-Bus signals that Plasma listens to.
    // Reconnect for each publication so UPower/bus restarts recover naturally.
    let result = (|| {
        let connection = Builder::system()?
            .method_timeout(Duration::from_secs(1))
            .build()?;
        notify_on(&connection, brightness, only_keyboard_led_is_ours())
    })();
    result.map_err(io::Error::other)
}

fn notify_on(connection: &Connection, brightness: u8, sole_keyboard: bool) -> zbus::Result<()> {
    let root = Proxy::new(connection, DESTINATION, ROOT, DESTINATION)?;
    let paths: Vec<OwnedObjectPath> = match root.call("EnumerateKbdBacklights", &()) {
        Ok(paths) => paths,
        Err(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod" && sole_keyboard =>
        {
            vec![OwnedObjectPath::try_from(format!("{ROOT}/KbdBacklight"))?]
        }
        Err(error) => return Err(error),
    };
    let single_device = paths.len() == 1;
    let composite_path = format!("{ROOT}/KbdBacklight");
    for path in paths {
        let proxy = Proxy::new(connection, DESTINATION, path.clone(), INTERFACE)?;
        let composite = path.as_str() == composite_path;
        let ours = if composite {
            sole_keyboard
        } else {
            let native: String = proxy.get_property("NativePath")?;
            Path::new(&native)
                .file_name()
                .is_some_and(|name| name == LED_NAME)
        };
        if ours {
            proxy.call::<_, _, ()>("SetBrightness", &(i32::from(brightness),))?;
            // UPower 1.91's per-device setter does not update/notify the
            // composite API used by older Plasma. Its setter affects *all*
            // keyboards, so use it only when the Framework LED is the sole one.
            if !composite && sole_keyboard && single_device {
                let composite =
                    Proxy::new(connection, DESTINATION, composite_path.as_str(), INTERFACE)?;
                let maximum: i32 = composite.call("GetMaxBrightness", &())?;
                if maximum != i32::from(u8::MAX) {
                    return Err(zbus::Error::Failure(
                        "UPower composite backlight is not ready".into(),
                    ));
                }
                composite.call::<_, _, ()>("SetBrightness", &(i32::from(brightness),))?;
            }
            return Ok(());
        }
    }
    Err(zbus::Error::Failure(
        "UPower has not discovered the Framework backlight yet".into(),
    ))
}

fn only_keyboard_led_is_ours() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/class/leds") else {
        return false;
    };
    let names: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .filter(|name| name.to_string_lossy().contains("kbd_backlight"))
        .collect();
    names.len() == 1 && names[0] == LED_NAME
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::{mpsc, Arc, Mutex};

    struct TestBus(Child);

    impl TestBus {
        fn start() -> (Self, String) {
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("D-Bus integration tests require dbus-daemon");
            let mut address = String::new();
            BufReader::new(child.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            (Self(child), address.trim().to_owned())
        }
    }

    impl Drop for TestBus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct MockRoot(Arc<Mutex<Vec<OwnedObjectPath>>>);

    #[zbus::interface(name = "org.freedesktop.UPower")]
    impl MockRoot {
        fn enumerate_kbd_backlights(&self) -> Vec<OwnedObjectPath> {
            self.0.lock().unwrap().clone()
        }
    }

    struct LegacyRoot;

    #[zbus::interface(name = "org.freedesktop.UPower")]
    impl LegacyRoot {
        fn get_daemon_version(&self) -> &str {
            "legacy-test"
        }
    }

    struct MockKeyboard {
        native_path: String,
        writes: mpsc::Sender<i32>,
    }

    #[zbus::interface(name = "org.freedesktop.UPower.KbdBacklight")]
    impl MockKeyboard {
        fn get_max_brightness(&self) -> i32 {
            255
        }

        #[zbus(property)]
        fn native_path(&self) -> &str {
            &self.native_path
        }

        async fn set_brightness(
            &self,
            value: i32,
            #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        ) -> zbus::fdo::Result<()> {
            self.writes.send(value).unwrap();
            Self::brightness_changed(&emitter, value).await?;
            Ok(())
        }

        #[zbus(signal)]
        async fn brightness_changed(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            value: i32,
        ) -> zbus::Result<()>;
    }

    #[test]
    fn hardware_publication_uses_the_matching_upower_device_and_emits_a_signal() {
        // A private bus and mock UPower: never touch the real system bus or LED.
        let (_bus, address) = TestBus::start();
        let framework_path = "/org/freedesktop/UPower/KbdBacklight/frameworkookbd_backlight";
        let other_path = "/org/freedesktop/UPower/KbdBacklight/other";
        let (framework_sender, framework_writes) = mpsc::channel();
        let (other_sender, other_writes) = mpsc::channel();
        let paths = Arc::new(Mutex::new(vec![
            OwnedObjectPath::try_from(other_path).unwrap(),
            OwnedObjectPath::try_from(framework_path).unwrap(),
        ]));
        let _server = Builder::address(address.as_str())
            .unwrap()
            .name(DESTINATION)
            .unwrap()
            .serve_at(ROOT, MockRoot(paths))
            .unwrap()
            .serve_at(
                other_path,
                MockKeyboard {
                    native_path: "/sys/class/leds/other::kbd_backlight".into(),
                    writes: other_sender,
                },
            )
            .unwrap()
            .serve_at(
                framework_path,
                MockKeyboard {
                    native_path: format!("/sys/devices/virtual/misc/uleds/leds/{LED_NAME}"),
                    writes: framework_sender,
                },
            )
            .unwrap()
            .build()
            .unwrap();
        let connection = Builder::address(address.as_str())
            .unwrap()
            .method_timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let proxy = Proxy::new(&connection, DESTINATION, framework_path, INTERFACE).unwrap();
        let mut signals = proxy.receive_signal("BrightnessChanged").unwrap();
        let (signal_sender, signal_receiver) = mpsc::channel();
        let listener = std::thread::spawn(move || {
            let message = signals.next().unwrap();
            signal_sender
                .send(message.body().deserialize::<i32>().unwrap())
                .unwrap();
        });

        let mut sync = DesktopSync::default();
        sync.queue(170);
        sync.flush(|value| notify_on(&connection, value, false).map_err(io::Error::other))
            .unwrap();

        assert_eq!(
            framework_writes
                .recv_timeout(Duration::from_secs(2))
                .unwrap(),
            170
        );
        assert_eq!(
            signal_receiver
                .recv_timeout(Duration::from_secs(2))
                .unwrap(),
            170
        );
        assert!(other_writes.try_recv().is_err());
        listener.join().unwrap();
    }

    #[test]
    fn retries_when_upower_has_not_discovered_the_led_yet() {
        let (_bus, address) = TestBus::start();
        let path = "/org/freedesktop/UPower/KbdBacklight/frameworkookbd_backlight";
        let paths = Arc::new(Mutex::new(Vec::new()));
        let (sender, writes) = mpsc::channel();
        let _server = Builder::address(address.as_str())
            .unwrap()
            .name(DESTINATION)
            .unwrap()
            .serve_at(ROOT, MockRoot(paths.clone()))
            .unwrap()
            .serve_at(
                path,
                MockKeyboard {
                    native_path: format!("/sys/class/leds/{LED_NAME}"),
                    writes: sender,
                },
            )
            .unwrap()
            .build()
            .unwrap();
        let connection = Builder::address(address.as_str())
            .unwrap()
            .method_timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let mut sync = DesktopSync::default();
        sync.queue(85);
        assert!(sync
            .flush(|value| notify_on(&connection, value, false).map_err(io::Error::other))
            .is_err());
        assert!(writes.try_recv().is_err());
        paths
            .lock()
            .unwrap()
            .push(OwnedObjectPath::try_from(path).unwrap());
        sync.queue(170);
        sync.flush(|value| notify_on(&connection, value, false).map_err(io::Error::other))
            .unwrap();
        assert_eq!(writes.recv_timeout(Duration::from_secs(2)).unwrap(), 170);
    }

    #[test]
    fn legacy_upower_is_only_used_when_the_virtual_led_is_the_only_keyboard_backlight() {
        let (_bus, address) = TestBus::start();
        let (sender, writes) = mpsc::channel();
        let _server = Builder::address(address.as_str())
            .unwrap()
            .name(DESTINATION)
            .unwrap()
            .serve_at(ROOT, LegacyRoot)
            .unwrap()
            .serve_at(
                format!("{ROOT}/KbdBacklight"),
                MockKeyboard {
                    native_path: String::new(),
                    writes: sender,
                },
            )
            .unwrap()
            .build()
            .unwrap();
        let connection = Builder::address(address.as_str())
            .unwrap()
            .method_timeout(Duration::from_secs(2))
            .build()
            .unwrap();

        assert!(notify_on(&connection, 85, false).is_err());
        assert!(
            writes.try_recv().is_err(),
            "must not change an unrelated legacy device"
        );
        notify_on(&connection, 170, true).unwrap();
        assert_eq!(writes.recv_timeout(Duration::from_secs(2)).unwrap(), 170);
    }

    #[test]
    fn sole_framework_backlight_notifies_both_per_device_and_composite_clients() {
        let (_bus, address) = TestBus::start();
        let path = "/org/freedesktop/UPower/KbdBacklight/frameworkookbd_backlight";
        let composite_path = format!("{ROOT}/KbdBacklight");
        let (device_sender, device_writes) = mpsc::channel();
        let (composite_sender, composite_writes) = mpsc::channel();
        let paths = Arc::new(Mutex::new(vec![OwnedObjectPath::try_from(path).unwrap()]));
        let _server = Builder::address(address.as_str())
            .unwrap()
            .name(DESTINATION)
            .unwrap()
            .serve_at(ROOT, MockRoot(paths))
            .unwrap()
            .serve_at(
                path,
                MockKeyboard {
                    native_path: format!("/sys/class/leds/{LED_NAME}"),
                    writes: device_sender,
                },
            )
            .unwrap()
            .serve_at(
                composite_path.as_str(),
                MockKeyboard {
                    native_path: String::new(),
                    writes: composite_sender,
                },
            )
            .unwrap()
            .build()
            .unwrap();
        let connection = Builder::address(address.as_str())
            .unwrap()
            .method_timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let proxy =
            Proxy::new(&connection, DESTINATION, composite_path.as_str(), INTERFACE).unwrap();
        let mut signals = proxy.receive_signal("BrightnessChanged").unwrap();
        let (sender, signal) = mpsc::channel();
        let listener = std::thread::spawn(move || {
            sender
                .send(signals.next().unwrap().body().deserialize::<i32>().unwrap())
                .unwrap();
        });

        notify_on(&connection, 170, true).unwrap();
        assert_eq!(
            device_writes.recv_timeout(Duration::from_secs(2)).unwrap(),
            170
        );
        assert_eq!(
            composite_writes
                .recv_timeout(Duration::from_secs(2))
                .unwrap(),
            170
        );
        assert_eq!(signal.recv_timeout(Duration::from_secs(2)).unwrap(), 170);
        listener.join().unwrap();
    }

    #[test]
    fn retries_failed_notifications_and_stops_after_success() {
        let mut sync = DesktopSync::default();
        sync.queue(85);
        assert!(sync
            .flush(|value| {
                assert_eq!(value, 85);
                Err(io::Error::other("UPower not ready"))
            })
            .is_err());
        let mut delivered = Vec::new();
        sync.flush(|value| {
            delivered.push(value);
            Ok(())
        })
        .unwrap();
        sync.flush(|value| {
            delivered.push(value);
            Ok(())
        })
        .unwrap();
        assert_eq!(delivered, [85]);
    }

    #[test]
    fn newer_hardware_change_replaces_pending_notification() {
        let mut sync = DesktopSync::default();
        sync.queue(85);
        sync.queue(170);
        sync.flush(|value| {
            assert_eq!(value, 170);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn slider_request_cancels_old_notification() {
        let mut sync = DesktopSync::default();
        sync.queue(85);
        sync.cancel();
        sync.flush(|_| panic!("must not overwrite a newer slider request"))
            .unwrap();
    }
}

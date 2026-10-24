mod desktop;
mod hid;
mod protocol;
mod resume;
mod uled;

use hid::{Device, Module};
use std::fmt;
use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use uled::VirtualLed;

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const RESCAN_INTERVAL: Duration = Duration::from_secs(2);

trait BacklightHardware: fmt::Display {
    fn get_brightness(&mut self) -> io::Result<u8>;
    fn set_brightness(&mut self, brightness: u8) -> io::Result<()>;
    fn disable_breathing(&mut self) -> io::Result<bool>;
}

impl BacklightHardware for Module {
    fn get_brightness(&mut self) -> io::Result<u8> {
        Module::get_brightness(self)
    }

    fn set_brightness(&mut self, brightness: u8) -> io::Result<()> {
        Module::set_brightness(self, brightness)
    }

    fn disable_breathing(&mut self) -> io::Result<bool> {
        Module::disable_breathing(self)
    }
}

struct Backlight<M = Module> {
    module: M,
    last_brightness: u8,
}

impl Backlight {
    /// Without a brightness to apply, the module's current brightness is kept.
    fn connect(device: Device, brightness: Option<u8>) -> io::Result<Self> {
        let mut module = Module::open(device)?;
        stop_breathing(&mut module)?;
        let last_brightness = match brightness {
            Some(brightness) => {
                module.set_brightness(brightness)?;
                brightness
            }
            None => module.get_brightness()?,
        };
        eprintln!("using {module} with brightness {last_brightness}");
        Ok(Self {
            module,
            last_brightness,
        })
    }
}

impl<M: BacklightHardware> Backlight<M> {
    fn set_brightness(&mut self, brightness: u8) -> io::Result<()> {
        self.module.set_brightness(brightness)?;
        self.last_brightness = brightness;
        Ok(())
    }

    fn poll(&mut self) -> io::Result<Option<u8>> {
        stop_breathing(&mut self.module)?;
        let brightness = self.module.get_brightness()?;
        let changed = brightness != self.last_brightness;
        // VIA reports QMK's configured level, not the physical PWM output.
        // Wake-up can reset that output without changing the reported level.
        // Reapply the level even when unchanged, but read it first so hardware
        // brightness keys remain authoritative. This is a volatile write.
        self.set_brightness(brightness)?;
        Ok(changed.then_some(brightness))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut backlights = Vec::new();
    let Some(mut brightness) = attach_new_modules(&mut backlights, None)? else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no usable Framework 16 keyboard or numpad module found",
        )
        .into());
    };

    let led = VirtualLed::create()?;
    let (sender, receiver) = mpsc::channel();
    led.monitor(sender)?;

    match receiver.recv_timeout(Duration::from_secs(1)) {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => return Err(error.into()),
        Err(error) => return Err(error.into()),
    }
    led.publish_brightness(brightness)?;
    let mut desktop = desktop::DesktopSync::default();
    desktop.queue(brightness);
    eprintln!("created /sys/class/leds/{}", uled::LED_NAME);

    let mut last_scan = Instant::now();
    let mut resume = resume::ResumeDetector::new()?;
    run_event_loop(&receiver, POLL_INTERVAL, |event| {
        // Do this before *either* a queued uleds event or a hardware poll can
        // replace the pre-suspend target with a firmware/desktop reset value.
        if resume.check()? {
            eprintln!("resume detected: restoring pre-suspend brightness {brightness}");
            restore_after_resume(
                &mut backlights,
                brightness,
                |value| led.publish_brightness(value),
                &mut desktop,
            )?;
        }
        match event {
            Some(requested) => {
                apply_request(
                    requested,
                    led.brightness()?,
                    &mut brightness,
                    &mut backlights,
                    &mut desktop,
                );
            }
            None => {
                poll_backlights(
                    &mut backlights,
                    &mut brightness,
                    &led,
                    &mut last_scan,
                    &mut desktop,
                )?;
                // A slider write can arrive while HID I/O is in progress. Do
                // not let a pending desktop notification overwrite that write.
                let latest = led.brightness()?;
                apply_request(
                    latest,
                    latest,
                    &mut brightness,
                    &mut backlights,
                    &mut desktop,
                );
                if let Err(error) = desktop.flush(desktop::notify) {
                    eprintln!("cannot notify UPower (will retry): {error}");
                }
            }
        }
        Ok(())
    })?;
    Ok(())
}

fn run_event_loop(
    receiver: &mpsc::Receiver<io::Result<u8>>,
    interval: Duration,
    mut handle: impl FnMut(Option<u8>) -> io::Result<()>,
) -> io::Result<()> {
    let mut next_poll = Instant::now() + interval;
    loop {
        match receiver.recv_timeout(next_poll.saturating_duration_since(Instant::now())) {
            Ok(request) => handle(Some(request?))?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "virtual LED monitor stopped",
                ));
            }
        }
        // Check after every event, not just on an idle-channel timeout.
        if Instant::now() >= next_poll {
            handle(None)?;
            next_poll = Instant::now() + interval;
        }
    }
}

fn accept_request(requested: u8, current_sysfs: u8, brightness: u8) -> bool {
    // Publications feed back through uleds too. Ignore echoes, and queued
    // events superseded by a newer sysfs write, rather than replaying them.
    requested == current_sysfs && requested != brightness
}

fn apply_request<M: BacklightHardware>(
    requested: u8,
    current_sysfs: u8,
    brightness: &mut u8,
    backlights: &mut Vec<Backlight<M>>,
    desktop: &mut desktop::DesktopSync,
) {
    if accept_request(requested, current_sysfs, *brightness) {
        eprintln!(
            "virtual LED brightness request: {} -> {requested}",
            *brightness
        );
        desktop.cancel();
        *brightness = requested;
        retain_working(backlights, |backlight| backlight.set_brightness(requested));
    }
}

fn restore_after_resume<M: BacklightHardware>(
    backlights: &mut Vec<Backlight<M>>,
    brightness: u8,
    mut publish: impl FnMut(u8) -> io::Result<()>,
    desktop: &mut desktop::DesktopSync,
) -> io::Result<()> {
    retain_working(backlights, |backlight| {
        stop_breathing(&mut backlight.module)?;
        backlight.set_brightness(brightness)
    });
    publish(brightness)?;
    desktop.queue(brightness);
    Ok(())
}

fn poll_backlights(
    backlights: &mut Vec<Backlight>,
    brightness: &mut u8,
    led: &VirtualLed,
    last_scan: &mut Instant,
    desktop: &mut desktop::DesktopSync,
) -> io::Result<()> {
    let previous = *brightness;
    publish_hardware_changes(
        backlights,
        brightness,
        |changed| {
            if led.brightness()? != previous {
                return Ok(false);
            }
            led.publish_brightness(changed)?;
            Ok(true)
        },
        desktop,
    )?;
    if last_scan.elapsed() >= RESCAN_INTERVAL {
        attach_new_modules(backlights, Some(*brightness))?;
        *last_scan = Instant::now();
    }
    Ok(())
}

fn publish_hardware_changes<M: BacklightHardware>(
    backlights: &mut Vec<Backlight<M>>,
    brightness: &mut u8,
    mut publish: impl FnMut(u8) -> io::Result<bool>,
    desktop: &mut desktop::DesktopSync,
) -> io::Result<()> {
    if let Some(changed) = sync_hardware_changes(backlights) {
        // The publisher can decline if a newer slider write arrived during
        // HID I/O. The caller then reconciles that sysfs request instead.
        if changed != *brightness && publish(changed)? {
            eprintln!(
                "hardware-reported brightness change: {} -> {changed}",
                *brightness
            );
            *brightness = changed;
            desktop.queue(changed);
        }
    }
    Ok(())
}

fn attach_new_modules(
    backlights: &mut Vec<Backlight>,
    mut brightness: Option<u8>,
) -> io::Result<Option<u8>> {
    for device in hid::find_modules()? {
        if backlights
            .iter()
            .any(|backlight| backlight.module.path() == device.path)
        {
            continue;
        }
        let description = device.to_string();
        match Backlight::connect(device, brightness) {
            Ok(backlight) => {
                brightness = Some(backlight.last_brightness);
                backlights.push(backlight);
            }
            Err(error) => eprintln!("cannot use {description}: {error}"),
        }
    }
    Ok(brightness)
}

fn sync_hardware_changes<M: BacklightHardware>(backlights: &mut Vec<Backlight<M>>) -> Option<u8> {
    let mut changed = None;
    retain_working(backlights, |backlight| {
        changed = changed.or(backlight.poll()?);
        Ok(())
    });
    let brightness = changed?;
    retain_working(backlights, |backlight| {
        if backlight.last_brightness != brightness {
            backlight.set_brightness(brightness)?;
        }
        Ok(())
    });
    Some(brightness)
}

fn retain_working<M: BacklightHardware>(
    backlights: &mut Vec<Backlight<M>>,
    mut operation: impl FnMut(&mut Backlight<M>) -> io::Result<()>,
) {
    backlights.retain_mut(|backlight| match operation(backlight) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("dropping {}: {error}", backlight.module);
            false
        }
    });
}

fn stop_breathing(module: &mut impl BacklightHardware) -> io::Result<()> {
    if module.disable_breathing()? {
        eprintln!("disabled backlight breathing on {module}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_slider_events_do_not_starve_polling() {
        let (sender, receiver) = mpsc::channel();
        sender.send(Ok(85)).unwrap();
        let start = Instant::now();
        let mut requests = 0;
        let error = run_event_loop(&receiver, Duration::from_millis(5), |event| {
            if event.is_none() {
                return Err(io::Error::other("poll reached"));
            }
            requests += 1;
            // Keep the channel nonempty, without sleeps or a racing producer.
            sender.send(Ok(85)).unwrap();
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "polling was starved"
            );
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "poll reached");
        assert!(requests > 0);
    }

    #[test]
    fn idle_channel_still_polls() {
        let (_sender, receiver) = mpsc::channel();
        let error = run_event_loop(&receiver, Duration::from_millis(1), |event| {
            assert!(event.is_none());
            Err(io::Error::other("poll reached"))
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "poll reached");
    }

    #[test]
    fn publications_and_superseded_requests_are_not_replayed_to_hardware() {
        assert!(!accept_request(85, 85, 85), "own publication echo");
        assert!(!accept_request(85, 170, 170), "old queued publication");
        assert!(!accept_request(85, 170, 0), "superseded slider event");
        assert!(accept_request(170, 170, 85), "latest slider request");
    }

    #[test]
    fn hardware_change_publishes_sysfs_and_queues_desktop_notification() {
        let mut backlights = vec![backlight(0), backlight(0)];
        backlights[0].module.reported = 85;
        let mut brightness = 0;
        let mut desktop = desktop::DesktopSync::default();
        let mut published = Vec::new();
        publish_hardware_changes(
            &mut backlights,
            &mut brightness,
            |value| {
                published.push(value);
                Ok(true)
            },
            &mut desktop,
        )
        .unwrap();
        assert_eq!(published, [85]);
        assert_eq!(brightness, 85);
        let mut notifications = Vec::new();
        desktop
            .flush(|value| {
                notifications.push(value);
                Ok(())
            })
            .unwrap();
        assert_eq!(notifications, [85]);
        assert_eq!(backlights[1].module.output, 85);
    }

    #[test]
    fn stale_echo_cannot_undo_new_hardware_change() {
        let mut backlights = vec![backlight(170)];
        let mut brightness = 170;
        let mut desktop = desktop::DesktopSync::default();
        desktop.queue(170);
        apply_request(85, 170, &mut brightness, &mut backlights, &mut desktop);
        assert!(backlights[0].module.writes.is_empty());
        assert_eq!(brightness, 170);
        desktop
            .flush(|value| {
                assert_eq!(value, 170);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn slider_write_cancels_pending_hardware_notification_and_updates_all_modules() {
        let mut backlights = vec![backlight(85), backlight(85)];
        let mut brightness = 85;
        let mut desktop = desktop::DesktopSync::default();
        desktop.queue(85);
        apply_request(170, 170, &mut brightness, &mut backlights, &mut desktop);
        assert_eq!(brightness, 170);
        assert!(backlights
            .iter()
            .all(|backlight| backlight.module.output == 170));
        desktop
            .flush(|_| panic!("old hardware notification overwrote slider"))
            .unwrap();
    }

    #[test]
    fn slider_write_during_hardware_poll_takes_priority_over_publication() {
        let mut backlights = vec![backlight(0), backlight(0)];
        backlights[0].module.reported = 85;
        let mut brightness = 0;
        let mut desktop = desktop::DesktopSync::default();
        publish_hardware_changes(
            &mut backlights,
            &mut brightness,
            |_| Ok(false),
            &mut desktop,
        )
        .unwrap();
        assert_eq!(brightness, 0);
        desktop
            .flush(|_| panic!("must not notify about the superseded hardware change"))
            .unwrap();
        // This is the sysfs write detected by the publisher after the HID read.
        apply_request(170, 170, &mut brightness, &mut backlights, &mut desktop);
        assert_eq!(brightness, 170);
        assert!(backlights
            .iter()
            .all(|backlight| backlight.module.output == 170));
    }

    struct FakeModule {
        reported: u8,
        output: u8,
        breathing: bool,
        fail_write: bool,
        writes: Vec<u8>,
    }

    impl fmt::Display for FakeModule {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("test keyboard")
        }
    }

    impl BacklightHardware for FakeModule {
        fn get_brightness(&mut self) -> io::Result<u8> {
            Ok(self.reported)
        }

        fn set_brightness(&mut self, brightness: u8) -> io::Result<()> {
            if self.fail_write {
                return Err(io::Error::other("module disconnected"));
            }
            self.reported = brightness;
            self.output = brightness;
            self.writes.push(brightness);
            Ok(())
        }

        fn disable_breathing(&mut self) -> io::Result<bool> {
            Ok(std::mem::take(&mut self.breathing))
        }
    }

    fn backlight(brightness: u8) -> Backlight<FakeModule> {
        Backlight {
            module: FakeModule {
                reported: brightness,
                output: brightness,
                breathing: false,
                fail_write: false,
                writes: Vec::new(),
            },
            last_brightness: brightness,
        }
    }

    #[test]
    fn polling_restores_output_after_wake_without_changing_reported_brightness() {
        for brightness in [0, 85, 170, 255] {
            let mut backlight = backlight(brightness);
            backlight.module.output = 255;

            assert_eq!(backlight.poll().unwrap(), None);
            assert_eq!(backlight.module.output, brightness);
            assert_eq!(backlight.module.writes, [brightness]);
        }
    }

    #[test]
    fn resume_restores_target_even_when_firmware_reported_brightness_also_resets() {
        for target in [0, 85, 170, 255] {
            let mut backlights = vec![backlight(target), backlight(target)];
            for backlight in &mut backlights {
                backlight.module.reported = 255;
                backlight.module.output = 255;
                backlight.module.breathing = true;
            }
            let mut brightness = target;
            let mut desktop = desktop::DesktopSync::default();
            desktop.queue(255);
            let mut sysfs = 255;
            restore_after_resume(
                &mut backlights,
                brightness,
                |value| {
                    sysfs = value;
                    Ok(())
                },
                &mut desktop,
            )
            .unwrap();

            // A pre-existing wake/reset event must not undo the restoration.
            apply_request(255, sysfs, &mut brightness, &mut backlights, &mut desktop);
            assert_eq!(brightness, target);
            assert_eq!(sysfs, target);
            assert_eq!(sync_hardware_changes(&mut backlights), None);
            for backlight in &backlights {
                assert_eq!(backlight.last_brightness, target);
                assert_eq!(backlight.module.reported, target);
                assert_eq!(backlight.module.output, target);
                assert!(!backlight.module.breathing);
            }
            desktop
                .flush(|value| {
                    assert_eq!(value, target);
                    Ok(())
                })
                .unwrap();
        }
    }

    #[test]
    fn resume_keeps_target_when_a_module_is_temporarily_unavailable() {
        let mut backlights = vec![backlight(0), backlight(0)];
        backlights[0].module.fail_write = true;
        let mut desktop = desktop::DesktopSync::default();
        let mut published = Vec::new();
        restore_after_resume(
            &mut backlights,
            0,
            |value| {
                published.push(value);
                Ok(())
            },
            &mut desktop,
        )
        .unwrap();
        assert_eq!(backlights.len(), 1);
        assert_eq!(backlights[0].module.output, 0);
        assert_eq!(published, [0]);
        desktop
            .flush(|value| {
                assert_eq!(value, 0);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn hardware_keys_still_work_after_resume_restoration() {
        let mut backlights = vec![backlight(0), backlight(0)];
        let mut desktop = desktop::DesktopSync::default();
        restore_after_resume(&mut backlights, 0, |_| Ok(()), &mut desktop).unwrap();
        backlights[0].module.reported = 85;
        assert_eq!(sync_hardware_changes(&mut backlights), Some(85));
        assert!(backlights
            .iter()
            .all(|backlight| backlight.module.output == 85));
    }

    #[test]
    fn repeated_brightness_request_restores_output() {
        let mut backlight = backlight(0);
        backlight.module.output = 255;

        backlight.set_brightness(0).unwrap();

        assert_eq!(backlight.module.output, 0);
        assert_eq!(backlight.module.writes, [0]);
    }

    #[test]
    fn hardware_key_changes_are_kept_and_copied_to_other_modules() {
        let mut backlights = vec![backlight(0), backlight(0)];
        backlights[0].module.reported = 85;
        backlights[0].module.output = 85;

        assert_eq!(sync_hardware_changes(&mut backlights), Some(85));
        for backlight in &backlights {
            assert_eq!(backlight.last_brightness, 85);
            assert_eq!(backlight.module.output, 85);
        }
        assert_eq!(sync_hardware_changes(&mut backlights), None);
    }

    #[test]
    fn polling_still_disables_breathing() {
        let mut backlight = backlight(0);
        backlight.module.breathing = true;
        backlight.module.output = 255;

        assert_eq!(backlight.poll().unwrap(), None);
        assert!(!backlight.module.breathing);
        assert_eq!(backlight.module.output, 0);
    }

    #[test]
    fn failed_reapply_does_not_update_cached_brightness() {
        let mut backlight = backlight(0);
        backlight.module.reported = 85;
        backlight.module.fail_write = true;

        assert!(backlight.poll().is_err());
        assert_eq!(backlight.last_brightness, 0);
    }

    #[test]
    fn disconnected_modules_are_dropped_during_reconciliation() {
        let mut backlights = vec![backlight(0), backlight(0)];
        backlights[0].module.fail_write = true;
        backlights[1].module.output = 255;

        assert_eq!(sync_hardware_changes(&mut backlights), None);
        assert_eq!(backlights.len(), 1);
        assert_eq!(backlights[0].module.output, 0);
    }
}

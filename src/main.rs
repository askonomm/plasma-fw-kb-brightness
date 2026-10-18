mod hid;
mod protocol;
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
    eprintln!("created /sys/class/leds/{}", uled::LED_NAME);

    let mut last_scan = Instant::now();
    loop {
        match receiver.recv_timeout(POLL_INTERVAL) {
            Ok(Ok(requested)) => {
                brightness = requested;
                retain_working(&mut backlights, |backlight| {
                    backlight.set_brightness(requested)
                });
            }
            Ok(Err(error)) => return Err(error.into()),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "virtual LED monitor stopped",
                )
                .into());
            }
            Err(RecvTimeoutError::Timeout) => {
                poll_backlights(&mut backlights, &mut brightness, &led, &mut last_scan)?;
            }
        }
    }
}

fn poll_backlights(
    backlights: &mut Vec<Backlight>,
    brightness: &mut u8,
    led: &VirtualLed,
    last_scan: &mut Instant,
) -> io::Result<()> {
    if let Some(changed) = sync_hardware_changes(backlights) {
        if changed != *brightness {
            *brightness = changed;
            led.publish_brightness(changed)?;
        }
    }
    if last_scan.elapsed() >= RESCAN_INTERVAL {
        attach_new_modules(backlights, Some(*brightness))?;
        *last_scan = Instant::now();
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

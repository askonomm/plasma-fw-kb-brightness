mod hid;
mod protocol;
mod uled;

use hid::{Device, Module};
use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use uled::VirtualLed;

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const RESCAN_INTERVAL: Duration = Duration::from_secs(2);

struct Backlight {
    module: Module,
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

    fn set_brightness(&mut self, brightness: u8) -> io::Result<()> {
        self.module.set_brightness(brightness)?;
        self.last_brightness = brightness;
        Ok(())
    }

    fn poll(&mut self) -> io::Result<Option<u8>> {
        stop_breathing(&mut self.module)?;
        let brightness = self.module.get_brightness()?;
        let changed = brightness != self.last_brightness;
        self.last_brightness = brightness;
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
            Ok(Ok(requested)) if requested != brightness => {
                brightness = requested;
                retain_working(&mut backlights, |backlight| {
                    backlight.set_brightness(requested)
                });
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => return Err(error.into()),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "virtual LED monitor stopped",
                )
                .into());
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(changed) = sync_hardware_changes(&mut backlights) {
                    if changed != brightness {
                        brightness = changed;
                        led.publish_brightness(brightness)?;
                    }
                }
                if last_scan.elapsed() >= RESCAN_INTERVAL {
                    attach_new_modules(&mut backlights, Some(brightness))?;
                    last_scan = Instant::now();
                }
            }
        }
    }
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

fn sync_hardware_changes(backlights: &mut Vec<Backlight>) -> Option<u8> {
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

fn retain_working(
    backlights: &mut Vec<Backlight>,
    mut operation: impl FnMut(&mut Backlight) -> io::Result<()>,
) {
    backlights.retain_mut(|backlight| match operation(backlight) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("dropping {}: {error}", backlight.module);
            false
        }
    });
}

fn stop_breathing(module: &mut Module) -> io::Result<()> {
    if module.disable_breathing()? {
        eprintln!("disabled backlight breathing on {module}");
    }
    Ok(())
}

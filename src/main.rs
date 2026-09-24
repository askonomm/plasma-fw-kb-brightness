mod hid;
mod protocol;
mod uled;

use hid::Keyboard;
use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use uled::VirtualLed;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut keyboard = Keyboard::discover()?;
    let mut brightness = keyboard.get_brightness()?;
    eprintln!(
        "using {} with initial brightness {}",
        keyboard.path().display(),
        brightness
    );

    let led = VirtualLed::create()?;
    let (sender, receiver) = mpsc::channel();
    led.monitor(sender)?;

    // uleds emits its initial zero immediately. Ignore it, then publish the
    // keyboard's actual value so UPower starts with synchronized state.
    match receiver.recv_timeout(Duration::from_secs(1)) {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => return Err(error.into()),
        Err(error) => return Err(error.into()),
    }
    led.publish_brightness(brightness)?;
    eprintln!("created /sys/class/leds/{}", uled::LED_NAME);

    loop {
        match receiver.recv_timeout(Duration::from_millis(500)) {
            Ok(Ok(requested)) if requested != brightness => {
                keyboard.set_brightness(requested)?;
                brightness = requested;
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
                let hardware_brightness = keyboard.get_brightness()?;
                if hardware_brightness != brightness {
                    brightness = hardware_brightness;
                    led.publish_brightness(brightness)?;
                }
            }
        }
    }
}

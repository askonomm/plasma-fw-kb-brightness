use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

pub const LED_NAME: &str = "framework::kbd_backlight";
const LED_NAME_SIZE: usize = 64;
const REGISTRATION_SIZE: usize = LED_NAME_SIZE + size_of::<libc::c_int>();

pub struct VirtualLed {
    file: File,
    brightness_path: PathBuf,
}

impl VirtualLed {
    pub fn create() -> io::Result<Self> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/uleds")?;
        let registration = registration_bytes();
        file.write_all(&registration)?;

        Ok(Self {
            file,
            brightness_path: Path::new("/sys/class/leds")
                .join(LED_NAME)
                .join("brightness"),
        })
    }

    pub fn monitor(&self, sender: Sender<io::Result<u8>>) -> io::Result<()> {
        let mut file = self.file.try_clone()?;
        std::thread::spawn(move || loop {
            let mut bytes = [0; size_of::<libc::c_int>()];
            let result = file.read_exact(&mut bytes).map(|()| {
                let value = libc::c_int::from_ne_bytes(bytes);
                value.clamp(0, u8::MAX as libc::c_int) as u8
            });
            let failed = result.is_err();
            if sender.send(result).is_err() || failed {
                break;
            }
        });
        Ok(())
    }

    pub fn publish_brightness(&self, brightness: u8) -> io::Result<()> {
        std::fs::write(&self.brightness_path, brightness.to_string())
    }

    pub fn brightness(&self) -> io::Result<u8> {
        std::fs::read_to_string(&self.brightness_path)?
            .trim()
            .parse()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}

fn registration_bytes() -> [u8; REGISTRATION_SIZE] {
    let mut registration = [0; REGISTRATION_SIZE];
    registration[..LED_NAME.len()].copy_from_slice(LED_NAME.as_bytes());
    registration[LED_NAME_SIZE..].copy_from_slice(&(u8::MAX as libc::c_int).to_ne_bytes());
    registration
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_matches_kernel_layout() {
        let bytes = registration_bytes();
        assert_eq!(bytes.len(), 68);
        assert_eq!(&bytes[..LED_NAME.len()], LED_NAME.as_bytes());
        assert_eq!(&bytes[64..], &255_i32.to_ne_bytes());
    }
}

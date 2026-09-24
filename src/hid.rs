use crate::protocol::{self, REPORT_SIZE};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

const FRAMEWORK_VENDOR: &str = "000032AC";
const SUPPORTED_PRODUCTS: &[&str] = &["00000012", "00000018", "00000019"];
const QMK_RAW_DESCRIPTOR: &[u8] = &[
    0x06, 0x60, 0xff, 0x09, 0x61, 0xa1, 0x01, 0x09, 0x62, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x20,
    0x75, 0x08, 0x81, 0x02, 0x09, 0x63, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x20, 0x75, 0x08, 0x91,
    0x02, 0xc0,
];

pub struct Keyboard {
    file: File,
    path: PathBuf,
}

impl Keyboard {
    pub fn discover() -> io::Result<Self> {
        Self::discover_in(Path::new("/sys/class/hidraw"), Path::new("/dev"))
    }

    fn discover_in(sysfs: &Path, dev: &Path) -> io::Result<Self> {
        for entry in fs::read_dir(sysfs)? {
            let entry = entry?;
            let device = entry.path().join("device");
            if !is_supported_keyboard(&device)? || !is_qmk_raw_interface(&device)? {
                continue;
            }

            let path = dev.join(entry.file_name());
            let file = OpenOptions::new().read(true).write(true).open(&path)?;
            return Ok(Self { file, path });
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no supported Framework 16 QMK raw-HID interface found",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get_brightness(&mut self) -> io::Result<u8> {
        let response = self.transact(&protocol::get_brightness_report())?;
        protocol::parse_brightness_response(&response)
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidData, message))
    }

    pub fn set_brightness(&mut self, brightness: u8) -> io::Result<()> {
        self.transact(&protocol::set_brightness_report(brightness))?;
        Ok(())
    }

    fn transact(&mut self, report: &[u8; REPORT_SIZE]) -> io::Result<[u8; REPORT_SIZE]> {
        // hidraw writes include a leading report ID. QMK's raw interface uses
        // unnumbered reports, represented by report ID zero.
        let mut hidraw_report = [0; REPORT_SIZE + 1];
        hidraw_report[1..].copy_from_slice(report);
        self.file.write_all(&hidraw_report)?;
        self.file.flush()?;

        let mut poll_fd = libc::pollfd {
            fd: self.file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let result = unsafe { libc::poll(&mut poll_fd, 1, 1000) };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        if result == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "keyboard did not answer the VIA request",
            ));
        }

        let mut response = [0; REPORT_SIZE];
        self.file.read_exact(&mut response)?;
        Ok(response)
    }
}

fn is_supported_keyboard(device: &Path) -> io::Result<bool> {
    let uevent = fs::read_to_string(device.join("uevent"))?;
    let Some(id) = uevent.lines().find_map(|line| line.strip_prefix("HID_ID=")) else {
        return Ok(false);
    };
    let mut fields = id.split(':');
    let _bus = fields.next();
    let vendor = fields.next();
    let product = fields.next();
    Ok(vendor == Some(FRAMEWORK_VENDOR)
        && product.is_some_and(|product| SUPPORTED_PRODUCTS.contains(&product)))
}

fn is_qmk_raw_interface(device: &Path) -> io::Result<bool> {
    Ok(fs::read(device.join("report_descriptor"))? == QMK_RAW_DESCRIPTOR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn recognizes_supported_qmk_interface() {
        let root = temp_dir();
        let device = root.join("device");
        fs::create_dir_all(&device).unwrap();
        fs::write(
            device.join("uevent"),
            "DRIVER=hid-generic\nHID_ID=0003:000032AC:00000012\n",
        )
        .unwrap();
        fs::write(device.join("report_descriptor"), QMK_RAW_DESCRIPTOR).unwrap();

        assert!(is_supported_keyboard(&device).unwrap());
        assert!(is_qmk_raw_interface(&device).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_unrelated_framework_device() {
        let root = temp_dir();
        let device = root.join("device");
        fs::create_dir_all(&device).unwrap();
        fs::write(
            device.join("uevent"),
            "DRIVER=hid-generic\nHID_ID=0003:000032AC:00000013\n",
        )
        .unwrap();

        assert!(!is_supported_keyboard(&device).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    fn temp_dir() -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "framework-kbd-test-{}-{unique}",
            std::process::id()
        ))
    }
}

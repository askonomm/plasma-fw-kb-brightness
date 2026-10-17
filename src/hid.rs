use crate::protocol::{self, REPORT_SIZE};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

const FRAMEWORK_VENDOR: &str = "000032AC";
const SUPPORTED_MODULES: &[(&str, &str)] = &[
    ("00000012", "ANSI keyboard"),
    ("00000018", "ISO keyboard"),
    ("00000019", "JIS keyboard"),
    ("00000014", "numpad"),
];
const QMK_RAW_DESCRIPTOR: &[u8] = &[
    0x06, 0x60, 0xff, 0x09, 0x61, 0xa1, 0x01, 0x09, 0x62, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x20,
    0x75, 0x08, 0x81, 0x02, 0x09, 0x63, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x20, 0x75, 0x08, 0x91,
    0x02, 0xc0,
];

#[derive(Debug, PartialEq)]
pub struct Device {
    pub path: PathBuf,
    pub name: &'static str,
}

impl fmt::Display for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.name, self.path.display())
    }
}

pub fn find_modules() -> io::Result<Vec<Device>> {
    find_modules_in(Path::new("/sys/class/hidraw"), Path::new("/dev"))
}

fn find_modules_in(sysfs: &Path, dev: &Path) -> io::Result<Vec<Device>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(sysfs)? {
        let entry = entry?;
        let device = entry.path().join("device");
        let Some(index) = supported_module(&device) else {
            continue;
        };
        if is_qmk_raw_interface(&device) {
            found.push((index, dev.join(entry.file_name())));
        }
    }
    found.sort();
    Ok(found
        .into_iter()
        .map(|(index, path)| Device {
            path,
            name: SUPPORTED_MODULES[index].1,
        })
        .collect())
}

pub struct Module {
    file: File,
    device: Device,
}

impl fmt::Display for Module {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.device.fmt(f)
    }
}

impl Module {
    pub fn open(device: Device) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&device.path)?;
        Ok(Self { file, device })
    }

    pub fn path(&self) -> &Path {
        &self.device.path
    }

    pub fn get_brightness(&mut self) -> io::Result<u8> {
        let response = self.transact(&protocol::get_brightness_report())?;
        protocol::parse_brightness_response(&response).map_err(invalid_data)
    }

    pub fn set_brightness(&mut self, brightness: u8) -> io::Result<()> {
        self.transact(&protocol::set_brightness_report(brightness))?;
        Ok(())
    }

    /// Returns whether breathing was on.
    pub fn disable_breathing(&mut self) -> io::Result<bool> {
        let response = self.transact(&protocol::get_breathing_report())?;
        let breathing = protocol::parse_breathing_response(&response).map_err(invalid_data)?;
        if breathing {
            self.transact(&protocol::disable_breathing_report())?;
        }
        Ok(breathing)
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
                "module did not answer the VIA request",
            ));
        }

        let mut response = [0; REPORT_SIZE];
        self.file.read_exact(&mut response)?;
        Ok(response)
    }
}

fn invalid_data(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

// Unreadable sysfs entries are skipped: they vanish while a module is detached.
fn supported_module(device: &Path) -> Option<usize> {
    let uevent = fs::read_to_string(device.join("uevent")).ok()?;
    let id = uevent
        .lines()
        .find_map(|line| line.strip_prefix("HID_ID="))?;
    let mut fields = id.split(':');
    let _bus = fields.next();
    if fields.next() != Some(FRAMEWORK_VENDOR) {
        return None;
    }
    let product = fields.next()?;
    SUPPORTED_MODULES
        .iter()
        .position(|(supported, _)| *supported == product)
}

fn is_qmk_raw_interface(device: &Path) -> bool {
    fs::read(device.join("report_descriptor"))
        .is_ok_and(|descriptor| descriptor == QMK_RAW_DESCRIPTOR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    const OTHER_DESCRIPTOR: &[u8] = &[0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0xc0];

    #[test]
    fn finds_keyboard_before_numpad() {
        let root = temp_dir();
        add_hidraw(&root, "hidraw1", "00000014", QMK_RAW_DESCRIPTOR);
        add_hidraw(&root, "hidraw6", "00000018", QMK_RAW_DESCRIPTOR);

        let found = find_modules_in(&root.join("sys"), &root.join("dev")).unwrap();
        assert_eq!(
            found,
            [
                Device {
                    path: root.join("dev/hidraw6"),
                    name: "ISO keyboard",
                },
                Device {
                    path: root.join("dev/hidraw1"),
                    name: "numpad",
                },
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn skips_unsupported_interfaces() {
        let root = temp_dir();
        add_hidraw(&root, "hidraw0", "00000012", OTHER_DESCRIPTOR);
        add_hidraw(&root, "hidraw1", "00000013", QMK_RAW_DESCRIPTOR);
        fs::create_dir_all(root.join("sys/hidraw2")).unwrap();

        let found = find_modules_in(&root.join("sys"), &root.join("dev")).unwrap();
        assert!(found.is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    fn add_hidraw(root: &Path, name: &str, product: &str, descriptor: &[u8]) {
        let device = root.join("sys").join(name).join("device");
        fs::create_dir_all(&device).unwrap();
        fs::write(
            device.join("uevent"),
            format!("DRIVER=hid-generic\nHID_ID=0003:000032AC:{product}\n"),
        )
        .unwrap();
        fs::write(device.join("report_descriptor"), descriptor).unwrap();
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

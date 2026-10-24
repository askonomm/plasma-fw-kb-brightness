use crate::protocol::{self, REPORT_SIZE};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(1);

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
            .custom_flags(libc::O_NONBLOCK)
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
        transact(&mut self.file, report, REQUEST_TIMEOUT)
    }
}

fn transact(
    file: &mut File,
    report: &[u8; REPORT_SIZE],
    timeout: Duration,
) -> io::Result<[u8; REPORT_SIZE]> {
    let deadline = Instant::now() + timeout;
    // hidraw broadcasts replies to every open reader. Discard packets queued
    // before our request, including stale replies with the same command header.
    while wait_readable(file, Duration::ZERO)? {
        read_report(file)?;
        remaining_time(deadline)?;
    }
    // Unnumbered HID writes require a leading report ID zero.
    let mut hidraw_report = [0; REPORT_SIZE + 1];
    hidraw_report[1..].copy_from_slice(report);
    file.write_all(&hidraw_report)?;

    loop {
        if !wait_readable(file, remaining_time(deadline)?)? {
            return Err(request_timeout());
        }
        let response = match read_report(file) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) =>
            {
                continue
            }
            result => result?,
        };
        if response[..3] == [0xff, report[1], report[2]] {
            return Err(invalid_data("module rejected the VIA request".into()));
        }
        if protocol::response_matches(report, &response) {
            return Ok(response);
        }
        // An unrelated reply is not a disconnect, nor a write acknowledgement.
        // Keep the original deadline even if another client floods the device.
    }
}

fn read_report(file: &mut File) -> io::Result<[u8; REPORT_SIZE]> {
    let mut response = [0; REPORT_SIZE];
    match file.read(&mut response)? {
        REPORT_SIZE => Ok(response),
        0 => Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "module disconnected",
        )),
        size => Err(invalid_data(format!(
            "expected a {REPORT_SIZE}-byte VIA response, got {size}"
        ))),
    }
}

fn wait_readable(file: &File, timeout: Duration) -> io::Result<bool> {
    let deadline = Instant::now() + timeout;
    let mut poll_fd = libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // Round up so a sub-millisecond remainder doesn't time out early.
        let remaining = deadline.saturating_duration_since(Instant::now());
        let milliseconds = remaining
            .as_millis()
            .saturating_add(u128::from(!remaining.is_zero()))
            .min(i32::MAX as u128) as i32;
        let result = unsafe { libc::poll(&mut poll_fd, 1, milliseconds) };
        if result >= 0 {
            break;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
    }
    if poll_fd.revents & libc::POLLIN != 0 {
        return Ok(true);
    }
    if poll_fd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "module disconnected",
        ));
    }
    Ok(false)
}

fn remaining_time(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|time| !time.is_zero())
        .ok_or_else(request_timeout)
}

fn request_timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "module did not answer the VIA request",
    )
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
    use std::os::fd::FromRawFd;
    use std::time::{SystemTime, UNIX_EPOCH};

    const OTHER_DESCRIPTOR: &[u8] = &[0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0xc0];

    fn packet_pair() -> (File, File) {
        let mut fds = [0; 2];
        assert_eq!(
            unsafe {
                libc::socketpair(
                    libc::AF_UNIX,
                    libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
                    0,
                    fds.as_mut_ptr(),
                )
            },
            0
        );
        unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
    }

    fn reply_after_request(
        mut peer: File,
        request: [u8; REPORT_SIZE],
        replies: Vec<Vec<u8>>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut received = [0; REPORT_SIZE + 1];
            assert_eq!(peer.read(&mut received).unwrap(), REPORT_SIZE + 1);
            assert_eq!(received[0], 0);
            assert_eq!(received[1..], request);
            for reply in replies {
                peer.write_all(&reply).unwrap();
            }
        })
    }

    #[test]
    fn skips_interleaved_protocol_and_other_backlight_replies() {
        let (mut file, peer) = packet_pair();
        let request = protocol::get_brightness_report();
        let mut unrelated = [0; REPORT_SIZE];
        unrelated[..3].copy_from_slice(&[1, 0, 12]);
        let mut expected = request;
        expected[3] = 170;
        let server = reply_after_request(
            peer,
            request,
            vec![
                unrelated.to_vec(),
                protocol::get_breathing_report().to_vec(),
                expected.to_vec(),
            ],
        );
        assert_eq!(
            transact(&mut file, &request, REQUEST_TIMEOUT).unwrap(),
            expected
        );
        server.join().unwrap();
    }

    #[test]
    fn writes_wait_for_the_exact_acknowledgement() {
        let (mut file, peer) = packet_pair();
        let request = protocol::set_brightness_report(170);
        let server = reply_after_request(
            peer,
            request,
            vec![
                protocol::get_brightness_report().to_vec(),
                protocol::set_brightness_report(85).to_vec(),
                request.to_vec(),
            ],
        );
        assert_eq!(
            transact(&mut file, &request, REQUEST_TIMEOUT).unwrap(),
            request
        );
        server.join().unwrap();
    }

    #[test]
    fn discards_already_queued_replies_even_with_matching_headers() {
        let (mut file, mut peer) = packet_pair();
        let request = protocol::get_brightness_report();
        let mut stale = request;
        stale[3] = 85;
        peer.write_all(&stale).unwrap();
        let mut expected = request;
        expected[3] = 170;
        let server = reply_after_request(peer, request, vec![expected.to_vec()]);
        assert_eq!(
            transact(&mut file, &request, REQUEST_TIMEOUT).unwrap(),
            expected
        );
        server.join().unwrap();
    }

    #[test]
    fn short_packets_are_not_combined_into_a_fake_response() {
        let (mut file, peer) = packet_pair();
        let request = protocol::get_brightness_report();
        let server =
            reply_after_request(peer, request, vec![request[..3].to_vec(), request.to_vec()]);
        assert_eq!(
            transact(&mut file, &request, REQUEST_TIMEOUT)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        server.join().unwrap();
    }

    #[test]
    fn unrelated_packets_do_not_extend_the_request_deadline() {
        let (mut file, mut peer) = packet_pair();
        let server = std::thread::spawn(move || {
            let mut received = [0; REPORT_SIZE + 1];
            peer.read_exact(&mut received).unwrap();
            for _ in 0..200 {
                if peer.write_all(&[1; REPORT_SIZE]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let result = transact(
            &mut file,
            &protocol::get_brightness_report(),
            Duration::from_millis(20),
        );
        drop(file);
        server.join().unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn explicit_via_rejection_is_not_treated_as_a_successful_write() {
        let (mut file, peer) = packet_pair();
        let request = protocol::set_brightness_report(85);
        let mut rejected = request;
        rejected[0] = 0xff;
        let server = reply_after_request(peer, request, vec![rejected.to_vec()]);
        assert_eq!(
            transact(&mut file, &request, REQUEST_TIMEOUT)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        server.join().unwrap();
    }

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

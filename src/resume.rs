use std::io;
use std::time::Duration;

const RESUME_THRESHOLD: Duration = Duration::from_millis(100);
const MAX_SAMPLE_TIME: Duration = Duration::from_millis(10);

/// CLOCK_BOOTTIME advances during suspend; CLOCK_MONOTONIC does not.
/// Compare their offset, not wall time or time between polls: a busy process
/// or an NTP adjustment must not be mistaken for a suspend/resume cycle.
pub struct ResumeDetector {
    suspended_time: Option<Duration>,
}

impl ResumeDetector {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            suspended_time: suspended_time()?,
        })
    }

    pub fn check(&mut self) -> io::Result<bool> {
        let Some(sample) = suspended_time()? else {
            return Ok(false);
        };
        Ok(self.observe(sample))
    }

    fn observe(&mut self, sample: Duration) -> bool {
        self.suspended_time
            .replace(sample)
            .is_some_and(|previous| sample.saturating_sub(previous) >= RESUME_THRESHOLD)
    }
}

fn suspended_time() -> io::Result<Option<Duration>> {
    let before = clock_time(libc::CLOCK_MONOTONIC)?;
    let boot = clock_time(libc::CLOCK_BOOTTIME)?;
    let after = clock_time(libc::CLOCK_MONOTONIC)?;
    // Discard a sample interrupted by scheduling or suspend between reads.
    if after.saturating_sub(before) > MAX_SAMPLE_TIME {
        return Ok(None);
    }
    Ok(Some(boot.saturating_sub(before)))
}

fn clock_time(clock: libc::clockid_t) -> io::Result<Duration> {
    let mut value = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(clock, &mut value) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Duration::new(value.tv_sec as u64, value.tv_nsec as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_suspend_once_even_when_monotonic_poll_deadline_has_not_expired() {
        let mut detector = ResumeDetector {
            suspended_time: Some(Duration::from_secs(10)),
        };
        assert!(detector.observe(Duration::from_secs(70)));
        assert!(!detector.observe(Duration::from_secs(70)));
        assert!(detector.observe(Duration::from_secs(75)));
    }

    #[test]
    fn small_clock_sampling_variations_are_not_resume_events() {
        let mut detector = ResumeDetector {
            suspended_time: Some(Duration::from_secs(10)),
        };
        for millis in [10001, 9999, 10002, 10000] {
            assert!(!detector.observe(Duration::from_millis(millis)));
        }
    }

    #[test]
    fn first_valid_sample_is_a_baseline_not_a_resume() {
        let mut detector = ResumeDetector {
            suspended_time: None,
        };
        assert!(!detector.observe(Duration::from_secs(3600)));
        assert!(detector.observe(Duration::from_secs(3660)));
    }

    #[test]
    fn reads_linux_clocks_without_requiring_device_or_bus_access() {
        let mut detector = ResumeDetector::new().unwrap();
        assert!(!detector.check().unwrap());
    }
}

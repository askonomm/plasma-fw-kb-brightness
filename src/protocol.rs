pub const REPORT_SIZE: usize = 32;

const CUSTOM_SET_VALUE: u8 = 0x07;
const CUSTOM_GET_VALUE: u8 = 0x08;
const QMK_BACKLIGHT_CHANNEL: u8 = 0x01;
const QMK_BACKLIGHT_BRIGHTNESS: u8 = 0x01;

pub fn get_brightness_report() -> [u8; REPORT_SIZE] {
    report(CUSTOM_GET_VALUE, 0)
}

pub fn set_brightness_report(brightness: u8) -> [u8; REPORT_SIZE] {
    report(CUSTOM_SET_VALUE, brightness)
}

pub fn parse_brightness_response(response: &[u8]) -> Result<u8, String> {
    if response.len() != REPORT_SIZE {
        return Err(format!("expected a {REPORT_SIZE}-byte VIA response"));
    }
    let expected_header = [
        CUSTOM_GET_VALUE,
        QMK_BACKLIGHT_CHANNEL,
        QMK_BACKLIGHT_BRIGHTNESS,
    ];
    if response[..3] != expected_header {
        return Err(format!(
            "unexpected VIA response header: {:02x} {:02x} {:02x}",
            response[0], response[1], response[2]
        ));
    }
    Ok(response[3])
}

fn report(command: u8, brightness: u8) -> [u8; REPORT_SIZE] {
    let mut data = [0; REPORT_SIZE];
    data[0] = command;
    data[1] = QMK_BACKLIGHT_CHANNEL;
    data[2] = QMK_BACKLIGHT_BRIGHTNESS;
    data[3] = brightness;
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_get_report() {
        let report = get_brightness_report();
        assert_eq!(&report[..4], &[0x08, 0x01, 0x01, 0x00]);
        assert!(report[4..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn creates_set_report() {
        let report = set_brightness_report(173);
        assert_eq!(&report[..4], &[0x07, 0x01, 0x01, 173]);
    }

    #[test]
    fn parses_matching_response() {
        let mut response = get_brightness_report();
        response[3] = 85;
        assert_eq!(parse_brightness_response(&response), Ok(85));
    }

    #[test]
    fn rejects_unrelated_response() {
        let mut response = get_brightness_report();
        response[1] = 3;
        assert!(parse_brightness_response(&response).is_err());
    }
}

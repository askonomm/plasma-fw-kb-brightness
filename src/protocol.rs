pub const REPORT_SIZE: usize = 32;

const CUSTOM_SET_VALUE: u8 = 0x07;
const CUSTOM_GET_VALUE: u8 = 0x08;
const QMK_BACKLIGHT_CHANNEL: u8 = 0x01;
const QMK_BACKLIGHT_BRIGHTNESS: u8 = 0x01;
const QMK_BACKLIGHT_EFFECT: u8 = 0x02;

pub fn response_matches(request: &[u8; REPORT_SIZE], response: &[u8; REPORT_SIZE]) -> bool {
    if request[0] == CUSTOM_SET_VALUE {
        // VIA echoes the entire write, including the requested value.
        response == request
    } else {
        response[..3] == request[..3]
    }
}

pub fn get_brightness_report() -> [u8; REPORT_SIZE] {
    report(CUSTOM_GET_VALUE, QMK_BACKLIGHT_BRIGHTNESS, 0)
}

pub fn set_brightness_report(brightness: u8) -> [u8; REPORT_SIZE] {
    report(CUSTOM_SET_VALUE, QMK_BACKLIGHT_BRIGHTNESS, brightness)
}

pub fn parse_brightness_response(response: &[u8]) -> Result<u8, String> {
    parse_value_response(response, QMK_BACKLIGHT_BRIGHTNESS)
}

pub fn get_breathing_report() -> [u8; REPORT_SIZE] {
    report(CUSTOM_GET_VALUE, QMK_BACKLIGHT_EFFECT, 0)
}

pub fn disable_breathing_report() -> [u8; REPORT_SIZE] {
    report(CUSTOM_SET_VALUE, QMK_BACKLIGHT_EFFECT, 0)
}

pub fn parse_breathing_response(response: &[u8]) -> Result<bool, String> {
    parse_value_response(response, QMK_BACKLIGHT_EFFECT).map(|effect| effect != 0)
}

fn parse_value_response(response: &[u8], value_id: u8) -> Result<u8, String> {
    if response.len() != REPORT_SIZE {
        return Err(format!("expected a {REPORT_SIZE}-byte VIA response"));
    }
    let expected_header = [CUSTOM_GET_VALUE, QMK_BACKLIGHT_CHANNEL, value_id];
    if response[..3] != expected_header {
        return Err(format!(
            "unexpected VIA response header: {:02x} {:02x} {:02x}",
            response[0], response[1], response[2]
        ));
    }
    Ok(response[3])
}

fn report(command: u8, value_id: u8, value: u8) -> [u8; REPORT_SIZE] {
    let mut data = [0; REPORT_SIZE];
    data[0] = command;
    data[1] = QMK_BACKLIGHT_CHANNEL;
    data[2] = value_id;
    data[3] = value;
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

    #[test]
    fn creates_breathing_reports() {
        let get = get_breathing_report();
        assert_eq!(&get[..4], &[0x08, 0x01, 0x02, 0x00]);
        assert!(get[4..].iter().all(|byte| *byte == 0));

        let disable = disable_breathing_report();
        assert_eq!(&disable[..4], &[0x07, 0x01, 0x02, 0x00]);
    }

    #[test]
    fn parses_breathing_response() {
        let mut response = get_breathing_report();
        assert_eq!(parse_breathing_response(&response), Ok(false));
        response[3] = 1;
        assert_eq!(parse_breathing_response(&response), Ok(true));
    }

    #[test]
    fn does_not_mistake_brightness_for_breathing() {
        let mut response = get_brightness_report();
        response[3] = 1;
        assert!(parse_breathing_response(&response).is_err());
    }
}

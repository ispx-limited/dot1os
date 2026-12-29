//! What the factory wrote about this one unit (decision 0020). The model says in which part of the flash it is, and
//! under which name. Nothing else that is there is kept, because there are passwords beside it.

use dot1os_flash::Part;
use std::io;

const SERIAL: &str = "DOT1OS_SERIAL";
const PLACE: &str = "DOT1OS_FACTORY_SERIAL";
/// As much as `Device.DeviceInfo.SerialNumber` holds.
const LONGEST: usize = 64;

/// Adds the serial number, unless the settings of this one gateway have another.
pub fn add(settings: &mut Vec<(String, String)>) {
    let get = |name: &str| settings.iter().find(|(is, _)| is == name).map(|(_, value)| value.clone());
    let Some(place) = get(PLACE).filter(|_| get(SERIAL).is_none()) else { return };
    match place.rsplit_once(' ').ok_or(io::ErrorKind::InvalidInput.into()).and_then(|(part, name)| read(part, name)) {
        Ok(serial) => settings.push((SERIAL.into(), serial)),
        // It starts all the same, because the home needs it.
        Err(error) => eprintln!("init: no serial number from the factory: {error}"),
    }
}

fn read(part: &str, name: &str) -> io::Result<String> {
    let part = Part::open_to_read(part)?;
    let mut text = Vec::new();
    let mut page = vec![0; part.page.max(2048) as usize];
    // It is at the start of a part that is mostly empty, and flash is slow.
    for at in (0..part.size).step_by(page.len()) {
        let length = page.len().min((part.size - at) as usize);
        part.read(at, &mut page[..length])?;
        text.extend_from_slice(&page[..length]);
        if page[..length].iter().all(|byte| matches!(byte, 0 | 0xff)) {
            break;
        }
    }
    find(&text, name).map_err(io::Error::other)
}

/// Lines of `NAME=value`. Makers end them with a new line or with a zero.
fn find(text: &[u8], name: &str) -> Result<String, String> {
    let mut lines = text.split(|byte| matches!(byte, 0 | b'\n' | b'\r' | 0xff));
    let value = lines
        .find_map(|line| line.strip_prefix(name.as_bytes())?.strip_prefix(b"="))
        .ok_or_else(|| format!("{name} is not there"))?
        .trim_ascii();
    // It becomes a part of the name of the gateway, in topics of MQTT as well.
    let is_good = |byte: &u8| byte.is_ascii_alphanumeric() || b"-._".contains(byte);
    if value.is_empty() || value.len() > LONGEST || !value.iter().all(is_good) {
        return Err(format!("{name} is not a serial number"));
    }
    Ok(String::from_utf8_lossy(value).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_serial_number_is_found_among_the_rest() {
        for end in ["\0", "\n", "\r\n"] {
            let lines =
                ["default_passphrase=secret", "old_serial_number=1", "serial_number=20J-1.a ", "wps_pin=12345678"];
            let text = [lines.map(|line| format!("{line}{end}")).concat().as_bytes(), &[0xff; 9]].concat();
            assert_eq!(find(&text, "serial_number").as_deref(), Ok("20J-1.a"));
            assert_eq!(find(&text, "serial"), Err("serial is not there".into()));
        }
    }

    #[test]
    fn what_is_no_serial_number_is_not_taken() {
        let long = "1".repeat(LONGEST + 1);
        for value in ["", " ", "a/b", "a b", "+", "#", "\u{e9}", &long] {
            let found = find(format!("serial={value}\0").as_bytes(), "serial");
            assert_eq!(found, Err("serial is not a serial number".into()), "{value}");
        }
        assert!(find(&[0xff; 64], "serial").is_err() && find(&[], "serial").is_err());
    }

    #[test]
    fn the_settings_of_one_gateway_come_first() {
        let mut settings = vec![(PLACE.into(), "devinfo serial".into()), (SERIAL.into(), "LAB1".into())];
        let before: Vec<(String, String)> = settings.clone();
        add(&mut settings);
        assert_eq!(settings, before);
    }
}

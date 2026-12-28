//! The device manager: who the gateway is and how it is doing.
//!
//! Identity comes from the environment for now. On a router it will come from
//! the hardware interface.

use dot1os_bus::{Def, Hear, Kind, Say, connection, receive, send};
use std::collections::BTreeMap;
use std::io;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const EVERY: Duration = Duration::from_secs(10);

pub fn run() -> io::Result<()> {
    let mut bus = connection()?;
    let mut reader = bus.try_clone()?;
    let (heard, inbox) = channel();
    thread::spawn(move || while receive::<Hear>(&mut reader).is_ok_and(|hear| heard.send(hear).is_ok()) {});

    send(&mut bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;

    let mut values = BTreeMap::new();
    let mut put = |name: &str, value: String| values.insert(format!("Device.DeviceInfo.{name}"), value);
    let setting = |name: &str, or: &str| std::env::var(name).unwrap_or_else(|_| or.into());
    put("Manufacturer", "ISPX LIMITED".into());
    put("ManufacturerOUI", setting("DOT1OS_OUI", "000000"));
    put("ModelName", setting("DOT1OS_MODEL", "container"));
    put("ProductClass", "dot1os".into());
    put("SerialNumber", setting("DOT1OS_SERIAL", "0"));
    put("HardwareVersion", setting("DOT1OS_HARDWARE", ""));
    put("SoftwareVersion", env!("CARGO_PKG_VERSION").into());
    values.extend(readings());
    send(&mut bus, &Say::Publish { values })?;

    loop {
        match inbox.recv_timeout(EVERY) {
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => send(&mut bus, &Say::Publish { values: readings() })?,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let text = |name, max| Def::status(&format!("Device.DeviceInfo.{name}"), Kind::Text { max });
    let number = |name| Def::status(&format!("Device.DeviceInfo.{name}"), Kind::Uint);
    vec![
        text("Manufacturer", 64),
        text("ManufacturerOUI", 6),
        text("ModelName", 64),
        text("ProductClass", 64),
        text("SerialNumber", 64),
        text("HardwareVersion", 64),
        text("SoftwareVersion", 64),
        number("UpTime"),
        number("MemoryStatus.Total"),
        number("MemoryStatus.Free"),
        Def::config("Device.DeviceInfo.FriendlyName", Kind::Text { max: 32 }, ""),
        Def::config("Device.DeviceInfo.ProvisioningCode", Kind::Text { max: 64 }, ""),
    ]
}

fn readings() -> BTreeMap<String, String> {
    let started = std::env::var("DOT1OS_STARTED").ok().and_then(|text| text.parse::<u64>().ok());
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    let mut out = BTreeMap::from([(
        "Device.DeviceInfo.UpTime".to_string(),
        now.saturating_sub(started.unwrap_or(now)).to_string(),
    )]);
    let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    for (label, name) in [("MemTotal:", "Total"), ("MemFree:", "Free")] {
        if let Some(value) = kilobytes(&meminfo, label) {
            out.insert(format!("Device.DeviceInfo.MemoryStatus.{name}"), value.to_string());
        }
    }
    out
}

fn kilobytes(meminfo: &str, label: &str) -> Option<u32> {
    meminfo.lines().find_map(|line| line.strip_prefix(label))?.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_read_in_kilobytes() {
        let text = "MemTotal:         505732 kB\nMemFree:          146124 kB\n";
        assert_eq!(kilobytes(text, "MemFree:"), Some(146124));
        assert_eq!(kilobytes(text, "Missing:"), None);
    }
}

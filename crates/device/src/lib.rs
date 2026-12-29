//! The device manager: who the gateway is and how it is doing.
//!
//! Who made it and which model it is are in the file of its model, and come as
//! settings. So does the serial number, until it is read from the router.

use dot1os_sdk::{Bus, Def, Object, Text, object};
use std::io;
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(10);
const INFO: &str = "Device.DeviceInfo.";
const MEMORY: &str = "Device.DeviceInfo.MemoryStatus.";

object! {
    /// What it is. This does not change while it runs.
    pub status struct Identity in "Device.DeviceInfo." {
        Manufacturer: Text<64>,
        ManufacturerOUI: Text<6>,
        ModelName: Text<64>,
        ProductClass: Text<64>,
        SerialNumber: Text<64>,
        HardwareVersion: Text<64>,
        SoftwareVersion: Text<64>,
    }
}
object! {
    pub status struct Running in "Device.DeviceInfo." { UpTime: u32 }
}
object! {
    /// In kilobytes.
    pub status struct Memory in "Device.DeviceInfo.MemoryStatus." {
        Total: Option<u32>,
        Free: Option<u32>,
    }
}
object! {
    /// What the provider calls it.
    pub config struct Names in "Device.DeviceInfo." {
        FriendlyName: Text<32> = "",
        ProvisioningCode: Text<64> = "",
    }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    [Identity::defs(), Running::defs(), Memory::defs(), Names::defs()].concat()
}

pub fn run() -> io::Result<()> {
    let mut bus = Bus::<()>::open(defs(), &[], || {})?;
    let setting = |name: &str, or: &str| std::env::var(name).unwrap_or_else(|_| or.into()).into();
    let model = std::env::var("DOT1OS_MODEL").unwrap_or_else(|_| "container".into());
    let identity = Identity {
        Manufacturer: setting("DOT1OS_MANUFACTURER", ""),
        ManufacturerOUI: std::env::var("DOT1OS_OUI").unwrap_or_else(|_| "000000".into()).into(),
        ProductClass: setting("DOT1OS_CLASS", &model),
        ModelName: model.into(),
        SerialNumber: setting("DOT1OS_SERIAL", "0"),
        HardwareVersion: setting("DOT1OS_HARDWARE", ""),
        SoftwareVersion: setting("DOT1OS_VERSION", env!("CARGO_PKG_VERSION")),
    };
    bus.say(INFO, &identity)?;
    // Not by the time of day, which is set after the start and would add years.
    let now = || dot1os_clock::running().as_secs();
    let started = std::env::var("DOT1OS_STARTED").ok().and_then(|text| text.parse::<u64>().ok()).unwrap_or_else(now);
    loop {
        bus.say(INFO, &Running { UpTime: now().saturating_sub(started) as u32 })?;
        let read = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let memory = Memory { Total: kilobytes(&read, "MemTotal:"), Free: kilobytes(&read, "MemFree:") };
        bus.say(MEMORY, &memory)?;
        bus.next(EVERY)?;
    }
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

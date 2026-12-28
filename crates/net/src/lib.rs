//! What `wan` and `lan` share: a port, its state, and the calls to the kernel
//! that change it.

mod netlink;

use dot1os_bus::{Def, Kind};
pub use netlink::{Netlink, attribute, number};
use std::collections::BTreeMap;
use std::fs;
use std::time::{Duration, Instant};

/// The hardware address of a port.
pub fn mac(name: &str) -> Option<[u8; 6]> {
    let text = fs::read_to_string(format!("/sys/class/net/{name}/address")).ok()?;
    let bytes = text.trim().split(':').map(|part| u8::from_str_radix(part, 16)).collect::<Result<Vec<_>, _>>().ok()?;
    bytes.try_into().ok()
}

/// What the kernel counts for each port, and what TR-181 calls it.
const COUNTERS: [(&str, &str); 8] = [
    ("BytesSent", "tx_bytes"),
    ("BytesReceived", "rx_bytes"),
    ("PacketsSent", "tx_packets"),
    ("PacketsReceived", "rx_packets"),
    ("ErrorsSent", "tx_errors"),
    ("ErrorsReceived", "rx_errors"),
    ("DiscardPacketsSent", "tx_dropped"),
    ("DiscardPacketsReceived", "rx_dropped"),
];

/// How often the counters are read.
const COUNT_EVERY: Duration = Duration::from_secs(10);

/// What is known about a port. Each manager answers for its own ports.
pub fn defs() -> Vec<Def> {
    let text = |name, max| Def::status(&format!("Device.Ethernet.Interface.{{i}}.{name}"), Kind::Text { max });
    let mut defs = vec![text("Name", 16), text("Status", 16), text("MACAddress", 17)];
    let path = |name| format!("Device.Ethernet.Interface.{{i}}.Stats.{name}");
    defs.extend(COUNTERS.map(|(name, _)| Def::status(&path(name), Kind::Ulong)));
    defs
}

/// A port, as row `row` of the table of ports.
pub struct Port {
    name: String,
    row: u32,
    counted: Option<Instant>,
    said: BTreeMap<String, String>,
}

impl Port {
    pub fn new(name: &str, row: u32) -> Port {
        Port { name: name.into(), row, counted: None, said: BTreeMap::new() }
    }

    /// What has changed since the last time. The counters are read now and then only.
    pub fn news(&mut self) -> BTreeMap<String, String> {
        let read = |file: &str| {
            let text = fs::read_to_string(format!("/sys/class/net/{}/{file}", self.name));
            text.unwrap_or_default().trim().to_string()
        };
        let path = |field: &str| format!("Device.Ethernet.Interface.{}.{field}", self.row);
        let status = if read("carrier") == "1" { "Up" } else { "Down" };
        let mut now = BTreeMap::from([
            (path("Name"), self.name.clone()),
            (path("Status"), status.into()),
            (path("MACAddress"), read("address")),
        ]);
        if self.counted.is_none_or(|at| at.elapsed() >= COUNT_EVERY) {
            self.counted = Some(Instant::now());
            now.extend(
                COUNTERS.map(|(name, file)| (path(&format!("Stats.{name}")), read(&format!("statistics/{file}")))),
            );
        }
        now.retain(|path, value| self.said.get(path) != Some(value));
        self.said.extend(now.clone());
        now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_says_only_what_is_new() {
        let mut port = Port::new("lo", 7);
        let first = port.news();
        assert_eq!(first["Device.Ethernet.Interface.7.Name"], "lo");
        assert!(Kind::Ulong.accepts(&first["Device.Ethernet.Interface.7.Stats.BytesReceived"]));
        assert_eq!(port.news(), BTreeMap::new(), "the counters wait");
    }
}

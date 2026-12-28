//! What `wan` and `lan` share: a port, its state, and the calls to the kernel
//! that change it.

mod generic;
mod netlink;

use dot1os_bus::{Def, Kind};
pub use generic::Generic;
pub use netlink::{Changes, Member, Netlink, attribute, attributes, number};
use std::collections::BTreeMap;
use std::fs;

/// The hardware address of a port.
pub fn mac(name: &str) -> Option<[u8; 6]> {
    let text = fs::read_to_string(format!("/sys/class/net/{name}/address")).ok()?;
    let bytes = text.trim().split(':').map(|part| u8::from_str_radix(part, 16)).collect::<Result<Vec<_>, _>>().ok()?;
    bytes.try_into().ok()
}

/// Where a port is in the hardware: its device, and which of the ports of that device it is.
/// The name that Linux gives it may depend on the order in which devices start.
pub fn place(name: &str) -> String {
    let folder = format!("/sys/class/net/{name}");
    let device = fs::canonicalize(format!("{folder}/device")).ok();
    let Some(device) = device.as_ref().and_then(|path| path.file_name()?.to_str()) else { return name.into() };
    let read = |file: &str| fs::read_to_string(format!("{folder}/{file}")).unwrap_or_default().trim().to_string();
    let port = match (read("phys_port_name"), read("dev_port")) {
        (port, _) if !port.is_empty() => format!("-{port}"),
        (_, port) if !port.is_empty() && port != "0" => format!("-{port}"),
        _ => String::new(),
    };
    format!("{device}{port}")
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

/// What the kernel has counted for a port, by the names of TR-181.
pub fn counters(device: &str) -> impl Iterator<Item = (&'static str, String)> {
    let read = move |file| fs::read_to_string(format!("/sys/class/net/{device}/statistics/{file}")).ok();
    COUNTERS.into_iter().filter_map(move |(name, file)| Some((name, read(file)?.trim().to_string())))
}

/// The names of what is counted.
pub fn counted() -> impl Iterator<Item = &'static str> {
    COUNTERS.into_iter().map(|(name, _)| name)
}

/// What is known about a port. Each manager answers for its own ports.
pub fn defs() -> Vec<Def> {
    let text = |name, max| Def::status(&format!("Device.Ethernet.Interface.{{i}}.{name}"), Kind::Text { max });
    let mut defs = vec![text("Name", 16), text("Status", 16), text("MACAddress", 17)];
    let path = |name| format!("Device.Ethernet.Interface.{{i}}.Stats.{name}");
    defs.extend(counted().map(|name| Def::status(&path(name), Kind::Ulong)));
    defs
}

/// A port, in its row of the table of ports.
pub struct Port {
    name: String,
    /// Such as `Device.Ethernet.Interface.2.`.
    row: String,
    said: BTreeMap<String, String>,
}

impl Port {
    pub fn new(name: &str, row: &str) -> Port {
        Port { name: name.into(), row: row.into(), said: BTreeMap::new() }
    }

    /// What has changed since the last time. The counters change always, so they are read
    /// only when somebody asks, and the first time.
    pub fn news(&mut self, count: bool) -> BTreeMap<String, String> {
        let read = |file: &str| {
            let text = fs::read_to_string(format!("/sys/class/net/{}/{file}", self.name));
            text.unwrap_or_default().trim().to_string()
        };
        let path = |field: &str| format!("{}{field}", self.row);
        let status = if read("carrier") == "1" { "Up" } else { "Down" };
        let mut now = BTreeMap::from([
            (path("Name"), self.name.clone()),
            (path("Status"), status.into()),
            (path("MACAddress"), read("address")),
        ]);
        if count || self.said.is_empty() {
            now.extend(counters(&self.name).map(|(name, value)| (path(&format!("Stats.{name}")), value)));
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
        let mut port = Port::new("lo", "Device.Ethernet.Interface.7.");
        let first = port.news(false);
        assert_eq!(first["Device.Ethernet.Interface.7.Name"], "lo");
        assert!(Kind::Ulong.accepts(&first["Device.Ethernet.Interface.7.Stats.BytesReceived"]));
        assert_eq!(port.news(false), BTreeMap::new(), "the counters wait");
    }
}

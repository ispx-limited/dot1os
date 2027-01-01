//! The calls to the kernel that change ports, and what it says about each of them.

mod generic;
mod netlink;
mod talk;
mod tc;

use dot1os_sdk::{Mac, object};
pub use generic::Generic;
pub use netlink::{Address6, Changes, Member, Netlink, Way, number};
/// The part of the kernel that has the rules of the firewall.
pub use rustix::net::netlink::NETFILTER;
use std::fs;
use std::net::IpAddr;
pub use talk::{ANSWERED, NESTED, Talk, attribute, attributes, message};
pub use tc::{
    CakeDiffserv, FQ_CODEL_HANDLE, QdiscSpec, QdiscStats, ROOT_HANDLE, TBF_CHILD_PARENT, TC_H_ROOT, TinStats,
};

/// The hardware address of a port.
pub fn mac(name: &str) -> Option<[u8; 6]> {
    Mac::parse(&read(name, "address")).map(|mac| mac.0)
}

/// Addresses that begin alike, such as `192.0.2.0/24`, or one address.
pub fn prefix(text: &str) -> Option<(IpAddr, u8)> {
    let (address, length) = text.split_once('/').map_or((text, None), |(address, length)| (address, Some(length)));
    let address = address.parse::<IpAddr>().ok()?;
    let most = if address.is_ipv4() { 32 } else { 128 };
    let length = length.map_or(Some(most), |length| length.parse().ok())?;
    (length <= most).then_some((address, length))
}

/// Where a port is in the hardware: its device, and which of the ports of that device it is.
/// The name that Linux gives it may depend on the order in which devices start.
pub fn place(name: &str) -> String {
    let folder = format!("/sys/class/net/{name}");
    let device = fs::canonicalize(format!("{folder}/device")).ok();
    let Some(device) = device.as_ref().and_then(|path| path.file_name()?.to_str()) else { return name.into() };
    let port = match (read(name, "phys_port_name"), read(name, "dev_port")) {
        (port, _) if !port.is_empty() => format!("-{port}"),
        (_, port) if !port.is_empty() && port != "0" => format!("-{port}"),
        _ => String::new(),
    };
    format!("{device}{port}")
}

object! {
    /// What the kernel has counted for a port. The same for a socket, a radio, a name of a radio, a connection over
    /// PPP, an IP interface, and a bridge port.
    pub status struct Stats in "Device.Ethernet.Interface.{i}.Stats." | "Device.WiFi.Radio.{i}.Stats."
        | "Device.WiFi.SSID.{i}.Stats." | "Device.PPP.Interface.{i}.Stats." | "Device.IP.Interface.{i}.Stats."
        | "Device.Bridging.Bridge.{i}.Port.{i}.Stats." {
        BytesSent: Option<u64>,
        BytesReceived: Option<u64>,
        PacketsSent: Option<u64>,
        PacketsReceived: Option<u64>,
        ErrorsSent: Option<u64>,
        ErrorsReceived: Option<u64>,
        DiscardPacketsSent: Option<u64>,
        DiscardPacketsReceived: Option<u64>,
    }
}

impl Stats {
    pub fn of(device: &str) -> Stats {
        let read = |file| read(device, &format!("statistics/{file}")).parse().ok();
        Stats {
            BytesSent: read("tx_bytes"),
            BytesReceived: read("rx_bytes"),
            PacketsSent: read("tx_packets"),
            PacketsReceived: read("rx_packets"),
            ErrorsSent: read("tx_errors"),
            ErrorsReceived: read("rx_errors"),
            DiscardPacketsSent: read("tx_dropped"),
            DiscardPacketsReceived: read("rx_dropped"),
        }
    }
}

/// One of the files that Linux has about a port. Empty if there is none.
pub fn read(device: &str, file: &str) -> String {
    fs::read_to_string(format!("/sys/class/net/{device}/{file}")).unwrap_or_default().trim().to_string()
}

/// Whether there is something at the other end of its cable.
pub fn carrier(device: &str) -> bool {
    read(device, "carrier") == "1"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_is_counted() {
        assert!(Stats::of("lo").BytesReceived.is_some());
        assert_eq!(Stats::of("nothing"), Stats::default());
    }
}

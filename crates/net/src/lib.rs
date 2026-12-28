//! What `wan` and `lan` share: a port, its state, and the calls to the kernel
//! that change it.

mod netlink;

use dot1os_bus::{Def, Kind};
pub use netlink::{Netlink, attribute, number};
use std::collections::BTreeMap;
use std::fs;

/// What is known about a port. Each manager answers for its own ports.
pub fn defs() -> Vec<Def> {
    let text = |name, max| Def::status(&format!("Device.Ethernet.Interface.{{i}}.{name}"), Kind::Text { max });
    vec![text("Name", 16), text("Status", 16), text("MACAddress", 17)]
}

/// How the port is now, as row `row` of the table of ports.
pub fn port_state(name: &str, row: u32) -> BTreeMap<String, String> {
    let read =
        |file: &str| fs::read_to_string(format!("/sys/class/net/{name}/{file}")).unwrap_or_default().trim().to_string();
    let status = if read("carrier") == "1" { "Up" } else { "Down" };
    [("Name", name.to_string()), ("Status", status.to_string()), ("MACAddress", read("address"))]
        .map(|(field, value)| (format!("Device.Ethernet.Interface.{row}.{field}"), value))
        .into()
}

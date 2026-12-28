//! The LAN manager: the home's side of the gateway. That is one network, a bridge,
//! with the address of the gateway on it. Every port of the home is in it. The others
//! hear its name and address on the bus.

use dot1os_bus::{Def, Hear, Kind, Say, connection, receive, send};
use dot1os_net::{Netlink, Port, number};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::net::Ipv4Addr;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::Duration;

/// What Linux calls the network of the home.
const HOME: &str = "home";
const LOOK_EVERY: Duration = Duration::from_millis(250);

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let text = |name| Def::status(&format!("Device.IP.Interface.{{i}}.{name}"), Kind::Text { max: 15 });
    [dot1os_net::defs(), vec![text("Name"), text("IPv4Address.{i}.IPAddress"), text("IPv4Address.{i}.SubnetMask")]]
        .concat()
}

/// An address and the size of its network, such as `192.168.1.1/24`.
fn network(text: &str) -> io::Result<(Ipv4Addr, u8)> {
    let read = || {
        let (address, prefix) = text.split_once('/')?;
        let prefix = prefix.parse().ok().filter(|prefix| (8..=30).contains(prefix))?;
        Some((address.parse().ok()?, prefix))
    };
    read().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "DOT1OS_LAN_ADDRESS is not like 192.168.1.1/24"))
}

pub fn run() -> io::Result<()> {
    let setting = |name: &str| std::env::var(name).map_err(|_| io::Error::other(format!("{name} is not set")));
    let names = setting("DOT1OS_LAN")?;
    let (address, prefix) = network(&setting("DOT1OS_LAN_ADDRESS")?)?;
    let mut bus = connection()?;
    let mut reader = bus.try_clone()?;
    let (heard, inbox) = channel();
    thread::spawn(move || while receive::<Hear>(&mut reader).is_ok_and(|hear| heard.send(hear).is_ok()) {});
    send(&mut bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;

    let kernel = Netlink::open()?;
    // The first row of the table is the port to the provider.
    let mut waiting = names.split_whitespace().zip(2..).collect::<Vec<_>>();
    let mut ports = Vec::new();
    let mut home = None;
    loop {
        // A port may take a while to appear.
        for (name, row) in std::mem::take(&mut waiting) {
            let Ok(port) = number(name) else {
                waiting.push((name, row));
                continue;
            };
            let bridge = match home {
                Some(bridge) => bridge,
                None => {
                    let mac =
                        dot1os_net::mac(name).ok_or_else(|| io::Error::other(format!("{name} has no address")))?;
                    let bridge = start(&kernel, mac, address, prefix)?;
                    send(&mut bus, &Say::Publish { values: describe(address, prefix) })?;
                    *home.insert(bridge)
                }
            };
            kernel.join(port, bridge)?;
            kernel.up(port)?;
            ports.push(Port::new(name, row));
        }
        let values = ports.iter_mut().flat_map(Port::news).collect::<BTreeMap<_, _>>();
        if !values.is_empty() {
            send(&mut bus, &Say::Publish { values })?;
        }
        match inbox.recv_timeout(LOOK_EVERY) {
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// Makes the network that the ports of the home join, and gives the gateway its address there.
fn start(kernel: &Netlink, mac: [u8; 6], address: Ipv4Addr, prefix: u8) -> io::Result<u32> {
    kernel.add_bridge(HOME, mac)?;
    let bridge = number(HOME)?;
    keep_apart(HOME)?;
    kernel.up(bridge)?;
    kernel.add_address(bridge, address, prefix)?;
    Ok(bridge)
}

fn describe(address: Ipv4Addr, prefix: u8) -> BTreeMap<String, String> {
    let mask = Ipv4Addr::from(u32::MAX << (32 - u32::from(prefix)));
    [
        ("Name", HOME.to_string()),
        ("IPv4Address.1.IPAddress", address.to_string()),
        ("IPv4Address.1.SubnetMask", mask.to_string()),
    ]
    .map(|(field, value)| (format!("Device.IP.Interface.2.{field}"), value))
    .into()
}

/// Linux answers for each of its addresses on every port, and believes any
/// computer that says it is a router. Neither is right with a home on one side.
fn keep_apart(name: &str) -> io::Result<()> {
    fs::write("/proc/sys/net/ipv4/conf/all/arp_ignore", "1")?;
    fs::write(format!("/proc/sys/net/ipv6/conf/{name}/accept_ra"), "0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_network_is_an_address_and_a_size() {
        assert_eq!(network("10.20.0.1/22").unwrap(), (Ipv4Addr::new(10, 20, 0, 1), 22));
        assert_eq!(
            describe(Ipv4Addr::new(10, 20, 0, 1), 22)["Device.IP.Interface.2.IPv4Address.1.SubnetMask"],
            "255.255.252.0"
        );
        for text in ["", "10.20.0.1", "10.20.0.1/0", "10.20.0.1/31", "10.20.0/24", "10.20.0.1/x"] {
            assert!(network(text).is_err(), "{text:?}");
        }
    }
}

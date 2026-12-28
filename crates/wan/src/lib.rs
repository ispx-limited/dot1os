//! The WAN manager: how the gateway reaches the provider. So far that is one port
//! with an address from DHCP. It has the right to change the network, so it reads
//! nothing from the network: what it does comes from the bus.

mod netlink;

use dot1os_bus::{Def, Hear, Kind, Say, connection, receive, send};
use netlink::{Netlink, number};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::net::Ipv4Addr;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::Duration;

const LEASE: &str = "Device.DHCPv4.Client.1.";
const RESOLVER: &str = "/etc/resolv.conf";
const LOOK_EVERY: Duration = Duration::from_millis(250);

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let text = |name, max| Def::status(&format!("Device.Ethernet.Interface.{{i}}.{name}"), Kind::Text { max });
    vec![text("Name", 16), text("Status", 16), text("MACAddress", 17)]
}

/// What a lease asks for.
#[derive(Debug, Clone, PartialEq)]
struct Wanted {
    address: Ipv4Addr,
    prefix: u8,
    router: Option<Ipv4Addr>,
    dns: Vec<Ipv4Addr>,
}

pub fn run() -> io::Result<()> {
    let name = std::env::var("DOT1OS_WAN").map_err(|_| io::Error::other("DOT1OS_WAN is not set"))?;
    let mut bus = connection()?;
    let mut reader = bus.try_clone()?;
    let (heard, inbox) = channel();
    thread::spawn(move || while receive::<Hear>(&mut reader).is_ok_and(|hear| heard.send(hear).is_ok()) {});
    send(&mut bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;
    send(&mut bus, &Say::Watch { prefixes: vec![LEASE.into()] })?;

    let kernel = Netlink::open()?;
    // Programs on the gateway talk to each other through this one.
    kernel.up(number("lo")?)?;
    let mut lease = BTreeMap::new();
    let mut now: Option<Wanted> = None;
    let mut ready = false;
    let mut said = BTreeMap::new();
    loop {
        match inbox.recv_timeout(LOOK_EVERY) {
            Ok(Hear::Changed { values }) => lease.extend(values),
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        // A port may take a while to appear.
        let Ok(port) = number(&name) else { continue };
        if !ready {
            kernel.up(port)?;
            // DHCP has to send before there is an address or any other route.
            kernel.add_route(port, Ipv4Addr::BROADCAST, 32, None)?;
            ready = true;
        }
        let next = wanted(&lease);
        if next != now {
            if let Err(error) = apply(&kernel, port, now.as_ref(), next.as_ref()) {
                eprintln!("wan: {name}: {error}");
            }
            now = next;
        }
        let state = describe(&name);
        if state != said {
            send(&mut bus, &Say::Publish { values: state.clone() })?;
            said = state;
        }
    }
}

fn apply(kernel: &Netlink, port: u32, old: Option<&Wanted>, new: Option<&Wanted>) -> io::Result<()> {
    if let Some(old) = old.filter(|old| new.is_none_or(|new| (new.address, new.prefix) != (old.address, old.prefix))) {
        // Its routes go with it.
        kernel.remove_address(port, old.address, old.prefix)?;
    }
    let Some(new) = new else { return Ok(()) };
    kernel.add_address(port, new.address, new.prefix)?;
    if let Some(router) = new.router {
        kernel.add_route(port, Ipv4Addr::UNSPECIFIED, 0, Some(router))?;
    }
    let servers = new.dns.iter().map(|server| format!("nameserver {server}\n")).collect::<String>();
    fs::write(RESOLVER, servers)
}

/// The lease on the bus, if it is whole.
fn wanted(lease: &BTreeMap<String, Option<String>>) -> Option<Wanted> {
    let get = |name: &str| lease.get(&format!("{LEASE}{name}")).cloned().flatten().unwrap_or_default();
    if get("DHCPStatus") != "Bound" {
        return None;
    }
    Some(Wanted {
        address: get("IPAddress").parse().ok()?,
        prefix: u32::from(get("SubnetMask").parse::<Ipv4Addr>().ok()?).leading_ones() as u8,
        router: get("IPRouters").parse().ok(),
        dns: get("DNSServers").split(',').filter_map(|server| server.parse().ok()).collect(),
    })
}

fn describe(name: &str) -> BTreeMap<String, String> {
    let read =
        |file: &str| fs::read_to_string(format!("/sys/class/net/{name}/{file}")).unwrap_or_default().trim().to_string();
    let status = if read("carrier") == "1" { "Up" } else { "Down" };
    [("Name", name.to_string()), ("Status", status.to_string()), ("MACAddress", read("address"))]
        .map(|(field, value)| (format!("Device.Ethernet.Interface.1.{field}"), value))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lease_is_used_when_it_is_whole() {
        let mut lease = BTreeMap::new();
        let mut put = |name: &str, value: &str| lease.insert(format!("{LEASE}{name}"), Some(value.to_string()));
        put("DHCPStatus", "Bound");
        put("IPAddress", "192.0.2.9");
        put("SubnetMask", "255.255.255.0");
        put("IPRouters", "192.0.2.1");
        put("DNSServers", "192.0.2.2,192.0.2.3");
        let whole = wanted(&lease).unwrap();
        assert_eq!((whole.address, whole.prefix), (Ipv4Addr::new(192, 0, 2, 9), 24));
        assert_eq!((whole.router, whole.dns.len()), (Some(Ipv4Addr::new(192, 0, 2, 1)), 2));
        lease.insert(format!("{LEASE}DHCPStatus"), Some("Selecting".into()));
        assert_eq!(wanted(&lease), None);
    }
}

//! The LAN manager: the home's side of the gateway. So far that is one port with
//! a fixed address. The DHCP server hears of both on the bus.

use dot1os_bus::{Def, Hear, Kind, Say, connection, receive, send};
use dot1os_net::{Netlink, Port, number};
use std::fs;
use std::io;
use std::net::Ipv4Addr;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::Duration;

const ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);
const PREFIX: u8 = 24;
const MASK: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);
const LOOK_EVERY: Duration = Duration::from_millis(250);

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let text =
        |name| Def::status(&format!("Device.IP.Interface.{{i}}.IPv4Address.{{i}}.{name}"), Kind::Text { max: 15 });
    [dot1os_net::defs(), vec![text("IPAddress"), text("SubnetMask")]].concat()
}

pub fn run() -> io::Result<()> {
    let name = std::env::var("DOT1OS_LAN").map_err(|_| io::Error::other("DOT1OS_LAN is not set"))?;
    let mut bus = connection()?;
    let mut reader = bus.try_clone()?;
    let (heard, inbox) = channel();
    thread::spawn(move || while receive::<Hear>(&mut reader).is_ok_and(|hear| heard.send(hear).is_ok()) {});
    send(&mut bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;

    let kernel = Netlink::open()?;
    let mut ready = false;
    let mut state = Port::new(&name, 2);
    loop {
        // A port may take a while to appear.
        if let Ok(port) = number(&name) {
            if !ready {
                keep_apart(&name)?;
                kernel.up(port)?;
                kernel.add_address(port, ADDRESS, PREFIX)?;
                let path = |field| format!("Device.IP.Interface.2.IPv4Address.1.{field}");
                let values = [("IPAddress", ADDRESS), ("SubnetMask", MASK)];
                let values = values.map(|(field, value)| (path(field), value.to_string())).into();
                send(&mut bus, &Say::Publish { values })?;
                ready = true;
            }
            let values = state.news();
            if !values.is_empty() {
                send(&mut bus, &Say::Publish { values })?;
            }
        }
        match inbox.recv_timeout(LOOK_EVERY) {
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// Linux answers for each of its addresses on every port, and believes any
/// computer that says it is a router. Neither is right with a home on one side.
fn keep_apart(name: &str) -> io::Result<()> {
    fs::write("/proc/sys/net/ipv4/conf/all/arp_ignore", "1")?;
    fs::write(format!("/proc/sys/net/ipv6/conf/{name}/accept_ra"), "0")
}

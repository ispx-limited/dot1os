//! What makes a picture of the network real. Linux does it here. A chip can do it in a
//! crate of its own, with the same picture, and say what it did not take.

use crate::picture::{Picture, WayOut};
use dot1os_net::{Member, Netlink, mac, number};
use dot1os_sdk::Gather;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::net::Ipv4Addr;

const RESOLVER: &str = "/etc/resolv.conf";

pub trait Hardware {
    /// Makes everything as in the picture, whatever there was before, and takes away what is
    /// not in it. It goes on after a fault, and says for each port what did not work.
    fn make(&mut self, picture: &Picture) -> BTreeMap<String, String>;
}

pub struct Linux {
    kernel: Netlink,
    /// The VLANs of each port, as they were set last. Nothing is known at first.
    members: BTreeMap<String, Vec<Member>>,
    dns: Option<Vec<Ipv4Addr>>,
}

impl Linux {
    pub fn open() -> io::Result<Linux> {
        let kernel = Netlink::open()?;
        // Programs on the gateway talk to each other through this one.
        kernel.up(number("lo")?)?;
        Ok(Linux { kernel, members: BTreeMap::new(), dns: None })
    }

    fn bridge(&mut self, name: &str, picture: &Picture) -> io::Result<()> {
        let wanted = &picture.bridges[name];
        if number(name).is_err() {
            // The address of its first port, so that it is the same one after a restart.
            let own = wanted.ports.keys().find_map(|port| mac(port)).unwrap_or([2, 0xd1, 5, 0, 0, 1]);
            self.kernel.add_bridge(name, own)?;
            self.members.remove(name);
        }
        let bridge = number(name)?;
        self.kernel.knows_vlans(bridge, wanted.knows_vlans)?;
        believe_routers(name, false)?;
        self.kernel.up(bridge)
    }

    fn vlan(&self, name: &str, on: &str, id: u16) -> io::Result<()> {
        if number(name).is_err() {
            self.kernel.add_vlan(name, number(on)?, id)?;
        }
        self.kernel.up(number(name)?)
    }

    fn join(&mut self, port: &str, bridge: Option<&str>) -> io::Result<()> {
        let master = fs::read_link(format!("/sys/class/net/{port}/master")).ok();
        let now = master.as_ref().and_then(|path| path.file_name()?.to_str());
        if now != bridge && (bridge.is_some() || now.is_some_and(ours)) {
            self.kernel.join(number(port)?, bridge.map(number).transpose()?)?;
            self.members.remove(port);
        }
        Ok(())
    }

    /// Puts a port in these VLANs and takes it out of all others.
    fn be_in(&mut self, port: &str, wanted: Vec<Member>, own: bool) -> io::Result<()> {
        let index = number(port)?;
        match self.members.get(port) {
            Some(now) if *now == wanted => return Ok(()),
            // Only what differs, so that the others go on undisturbed.
            Some(now) => {
                for member in now.iter().filter(|member| wanted.iter().all(|other| other.id != member.id)) {
                    self.kernel.remove_members(index, own, member.id, member.id)?;
                }
            }
            // What an earlier life of this process left is not known, so everything else goes.
            None => {
                let mut from = 1;
                for id in wanted.iter().map(|member| member.id).chain([4095]) {
                    if from < id {
                        // There may be nothing to take away.
                        let _ = self.kernel.remove_members(index, own, from, id - 1);
                    }
                    from = id + 1;
                }
            }
        }
        let known = self.members.remove(port).unwrap_or_default();
        for member in wanted.iter().filter(|member| !known.contains(member)) {
            self.kernel.add_member(index, *member)?;
        }
        self.members.insert(port.into(), wanted);
        Ok(())
    }

    fn addresses(&self, picture: &Picture, wrong: &mut BTreeMap<String, String>) -> io::Result<()> {
        let there = self.kernel.addresses()?;
        // A socket that nobody uses any more had an address when somebody did.
        let sockets = crate::devices().into_iter().filter(|device| crate::is_socket(device));
        let used = picture.sockets.iter().chain(picture.bridges.keys()).chain(picture.vlans.keys()).cloned();
        for device in &sockets.chain(used).gather::<BTreeSet<_>>() {
            let Ok(index) = number(device) else { continue };
            let none = BTreeSet::new();
            let wanted = picture.addresses.get(device).unwrap_or(&none);
            let now = there.iter().filter(|(port, ..)| *port == index).map(|(_, address, prefix)| (*address, *prefix));
            let now = now.gather::<BTreeSet<_>>();
            let gone =
                now.difference(wanted).map(|(address, prefix)| self.kernel.remove_address(index, *address, *prefix));
            let new =
                wanted.difference(&now).map(|(address, prefix)| self.kernel.add_address(index, *address, *prefix));
            for error in gone.chain(new).filter_map(Result::err) {
                wrong.insert(device.clone(), error.to_string());
            }
        }
        Ok(())
    }

    fn ways_out(&self, wanted: &[WayOut]) -> io::Result<()> {
        let order = |index: usize| 100 * (index as u32 + 1);
        for (index, way) in wanted.iter().enumerate() {
            self.kernel.add_way_out(number(&way.port)?, way.router, order(index))?;
        }
        for (port, router, metric) in routes(&fs::read_to_string("/proc/net/route")?) {
            let kept = wanted
                .iter()
                .enumerate()
                .any(|(index, way)| way.port == port && way.router == router && order(index) == metric);
            if !kept {
                self.kernel.remove_way_out(number(&port)?, router, metric)?;
            }
        }
        Ok(())
    }
}

impl Hardware for Linux {
    fn make(&mut self, picture: &Picture) -> BTreeMap<String, String> {
        let mut wrong = BTreeMap::new();
        let mut note = |device: &str, result: io::Result<()>| {
            if let Err(error) = result {
                wrong.insert(device.to_string(), error.to_string());
            }
        };
        // What stands on others goes first, and comes last.
        for device in devices().into_iter().filter(|device| ours(device)) {
            if !picture.bridges.contains_key(&device) && !picture.vlans.contains_key(&device) {
                note(&device, number(&device).and_then(|port| self.kernel.remove(port)));
                self.members.remove(&device);
            }
        }
        for name in picture.bridges.keys() {
            note(name, self.bridge(name, picture));
        }
        for socket in &picture.sockets {
            let bridge =
                picture.bridges.iter().find(|(_, bridge)| bridge.ports.contains_key(socket)).map(|(name, _)| name);
            note(socket, self.join(socket, bridge.map(String::as_str)));
            note(socket, number(socket).and_then(|port| self.kernel.up(port)));
        }
        for (name, bridge) in picture.bridges.iter().filter(|(_, bridge)| bridge.knows_vlans) {
            let list = |members: &BTreeMap<u16, crate::picture::Untagged>, own| {
                let member = |(id, untagged): (&u16, &crate::picture::Untagged)| Member {
                    id: *id,
                    out: untagged.out,
                    into: untagged.into,
                    own,
                };
                members.iter().map(member).collect::<Vec<_>>()
            };
            note(name, self.be_in(name, list(&bridge.own, true), true));
            for (port, members) in &bridge.ports {
                note(port, self.be_in(port, list(members, false), false));
            }
        }
        for (name, vlan) in &picture.vlans {
            note(name, self.vlan(name, &vlan.on, vlan.id));
        }
        for device in picture.sockets.iter().chain(picture.vlans.keys()) {
            note(device, believe_routers(device, picture.outside.contains(device)));
        }
        if let Err(error) = self.addresses(picture, &mut wrong) {
            eprintln!("network: cannot read the addresses: {error}");
        }
        if let Err(error) = self.ways_out(&picture.ways_out) {
            eprintln!("network: cannot set the way out: {error}");
        }
        if self.dns.as_ref() != Some(&picture.dns) {
            let servers = picture.dns.iter().map(|server| format!("nameserver {server}\n")).collect::<String>();
            match fs::write(RESOLVER, servers) {
                Ok(()) => self.dns = Some(picture.dns.clone()),
                Err(error) => eprintln!("network: {RESOLVER}: {error}"),
            }
        }
        wrong
    }
}

/// Linux believes any computer that says it is a router. Only a provider's may.
fn believe_routers(device: &str, yes: bool) -> io::Result<()> {
    let file = format!("/proc/sys/net/ipv6/conf/{device}/accept_ra");
    let wanted = if yes { "1" } else { "0" };
    if fs::read_to_string(&file).is_ok_and(|now| now.trim() != wanted) { fs::write(file, wanted) } else { Ok(()) }
}

/// Whether this process made it: `br1`, or `wan.20` for a VLAN of another port.
pub fn ours(device: &str) -> bool {
    let number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    device.strip_prefix("br").is_some_and(number)
        || device.rsplit_once('.').is_some_and(|(on, id)| !on.is_empty() && number(id))
}

/// Every port that Linux has. Those on others come before the bridges that they may be on.
pub fn devices() -> Vec<String> {
    let entries = fs::read_dir("/sys/class/net").into_iter().flatten();
    let mut names = entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok()).collect::<Vec<_>>();
    names.sort_by(|a, b| b.contains('.').cmp(&a.contains('.')).then(a.cmp(b)));
    names
}

/// The ways out in `/proc/net/route`: the port, the router and the order.
fn routes(text: &str) -> Vec<(String, Ipv4Addr, u32)> {
    let route = |line: &str| {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        let (to, mask) = (fields.get(1)?, fields.get(7)?);
        // An address is there as the number that it is in memory.
        let router = Ipv4Addr::from(u32::from_str_radix(fields.get(2)?, 16).ok()?.to_ne_bytes());
        let away = *to == "00000000" && *mask == "00000000" && !router.is_unspecified();
        away.then(|| Some((fields[0].to_string(), router, fields.get(6)?.parse().ok()?))).flatten()
    };
    text.lines().skip(1).filter_map(route).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picture::draw;
    use crate::picture::tests::{HOME, gateway};

    /// A chip that has room for two VLANs, and cannot carry one on a socket.
    struct Chip;

    impl Hardware for Chip {
        fn make(&mut self, picture: &Picture) -> BTreeMap<String, String> {
            let mut wrong = BTreeMap::new();
            for (name, bridge) in &picture.bridges {
                if bridge.own.len() > 2 {
                    wrong.insert(name.clone(), "this chip has room for 2 VLANs".into());
                }
            }
            for (name, vlan) in &picture.vlans {
                if !picture.bridges.contains_key(&vlan.on) {
                    wrong.insert(name.clone(), "this chip has no VLANs outside a bridge".into());
                }
            }
            wrong
        }
    }

    #[test]
    fn a_chip_says_what_it_does_not_take() {
        let wrong = Chip.make(&draw(&gateway(HOME)).picture);
        assert_eq!(wrong.keys().map(String::as_str).collect::<Vec<_>>(), ["br1", "wan.911"]);
    }

    #[test]
    fn only_what_was_made_here_is_taken_away() {
        assert!(ours("br1") && ours("wan.20") && ours("br1.4094"));
        assert!(!["br", ".20", "bridge0", "brx", "eth0", "wan.1a", "wlan0"].into_iter().any(ours));
    }

    #[test]
    fn ways_out_are_read() {
        let one = u32::from_ne_bytes([192, 0, 2, 1]);
        let text = format!(
            "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\n\
             wan 00000000 {one:08X} 0003 0 0 100 00000000 0 0 0\nbr1 0001A8C0 00000000 0001 0 0 0 00FFFFFF 0 0 0\n"
        );
        assert_eq!(routes(&text), [("wan".to_string(), Ipv4Addr::new(192, 0, 2, 1), 100)]);
    }
}

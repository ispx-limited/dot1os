//! What makes a picture of the network real. Linux does it here. A chip can do it in a
//! crate of its own, with the same picture, and say what it did not take.

use crate::picture::{Picture, Way, network6};
use dot1os_net::{Address6, Member, Netlink, mac, number};
use dot1os_sdk::Gather;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

/// The ways of one provider have this in the kernel, and those of the next twice as much. What
/// the kernel adds itself, for an address, has nothing.
const ORDER: u32 = 100;
/// And this one is of what the providers gave and nobody has.
const REFUSED: u32 = 4242;
/// And this one is of the networks of routers at home.
pub(crate) const DELEGATED: u32 = 4243;
/// As long as a computer at home can think that an address is good (RFC 9096, 4).
pub(crate) const GONE: Duration = Duration::from_secs(5400);
const RESOLVER: &str = "/etc/resolv.conf";

pub trait Hardware {
    /// Makes everything as in the picture, whatever there was before, and takes away what is
    /// not in it. It goes on after a fault, and says for each port what did not work.
    fn make(&mut self, picture: &Picture) -> BTreeMap<String, String>;

    /// Keeps the way to a deprecated prefix so senders receive an ICMPv6 policy error (RFC 7084, L-14).
    fn keep_gone(&mut self, _device: &str, _prefix: Ipv6Addr, _until: Instant) {}

    /// Synchronizes Layer 2 bridge hardware offload when supported, falling back to software.
    fn sync_bridge_offload(&mut self, _bridge: &str) -> bool {
        false
    }

    /// Flushes stale Layer 2 bridge FDB entries on a backhaul topology change.
    fn flush_offload(&mut self, _bridge: &str) {}

    /// Is called now and then, for what ends by itself.
    fn tidy(&mut self) {}
}

pub struct Linux {
    kernel: Netlink,
    /// The ifindex and VLANs of each port, as they were set last. Nothing is known at first.
    members: BTreeMap<String, (u32, Vec<Member>)>,
    dns: Option<Vec<IpAddr>>,
    /// Sockets that were turned on before it was known what they are for.
    awake: BTreeSet<String>,
    /// The ports whose size was changed here.
    sizes: BTreeSet<String>,
    /// The ports that something was on the last time.
    used: BTreeSet<String>,
    /// Prefixes that networks at home had, and until when somebody there may still send from them. Whoever
    /// does is told, and for that the gateway has to know where they are.
    gone: Vec<(String, Ipv6Addr, Instant)>,
}

impl Linux {
    pub fn open() -> io::Result<Linux> {
        let kernel = Netlink::open()?;
        // Programs on the gateway talk to each other through this one.
        kernel.up(number("lo")?)?;
        // Linux DSA user ports require their conduit interface (e.g. eth0 on mt7531) to be up.
        for conduit in dsa_conduits(std::path::Path::new("/sys/class/net")) {
            let _ = speak_six(&conduit, false);
            if let Ok(index) = number(&conduit)
                && let Err(error) = kernel.up(index)
            {
                eprintln!("network: dsa conduit {conduit} cannot be turned on: {error}");
            }
        }
        Ok(Linux {
            kernel,
            members: BTreeMap::new(),
            dns: None,
            awake: BTreeSet::new(),
            sizes: BTreeSet::new(),
            used: BTreeSet::new(),
            gone: Vec::new(),
        })
    }

    /// Turns sockets on, before it is known what they are for. Nobody is answered on them yet, because they have no
    /// address. Linux would give them one for IPv6, and ask for a router before it may believe one, so that waits.
    pub fn wake<'a>(&mut self, sockets: impl Iterator<Item = &'a str>) {
        // Only one with a cable has something to agree on with the other end: it has a chip for that, or is a port of a
        // switch. One that is on already is in use, and this process was started again.
        let has_cable = |socket: &&str| {
            let has_chip = fs::exists(format!("/sys/class/net/{socket}/phydev")).unwrap_or(false);
            has_chip || !dot1os_net::read(socket, "phys_switch_id").is_empty()
        };
        let is_off = |socket: &&str| {
            let flags = dot1os_net::read(socket, "flags");
            u32::from_str_radix(flags.trim_start_matches("0x"), 16).is_ok_and(|flags| flags & 1 == 0)
        };
        for socket in sockets.filter(has_cable).filter(is_off) {
            let on = speak_six(socket, false).and_then(|()| self.kernel.up(number(socket)?));
            match on {
                Ok(()) => drop(self.awake.insert(socket.into())),
                Err(error) => eprintln!("network: {socket} cannot be turned on: {error}"),
            }
        }
    }

    fn bridge(&mut self, name: &str, picture: &Picture) -> io::Result<()> {
        let wanted = &picture.bridges[name];
        if number(name).is_err() {
            // The address of its first port, so that it is the same one after a restart. One without any has that of a
            // socket, because no other router may have it.
            let own = wanted.ports.keys().chain(&picture.sockets).find_map(|port| mac(port));
            let own = own.unwrap_or([2, 0xd1, 5, 0, 0, 1]);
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
        if self.members.get(port).is_some_and(|(old_index, _)| *old_index != index) {
            // A recreated interface reuses the same name with a new ifindex and loses prior bridge VLANs.
            self.members.remove(port);
        }
        match self.members.get(port) {
            Some((_, now)) if *now == wanted => return Ok(()),
            // Only what differs, so that the others go on undisturbed.
            Some((_, now)) => {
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
        let known = self.members.remove(port).map(|(_, members)| members).unwrap_or_default();
        for member in wanted.iter().filter(|member| !known.contains(member)) {
            self.kernel.add_member(index, *member)?;
        }
        self.members.insert(port.into(), (index, wanted));
        Ok(())
    }

    fn addresses(&mut self, picture: &Picture, wrong: &mut BTreeMap<String, String>) -> io::Result<()> {
        let there = self.kernel.addresses()?;
        let there6 = self.kernel.addresses6()?;
        let made = picture.bridges.keys().chain(picture.vlans.keys()).chain(&picture.connections);
        let used = picture.sockets.iter().chain(made).cloned().gather::<BTreeSet<_>>();
        // One that nobody uses any more had an address when somebody did. One that nobody ever used is not
        // ours, and is left alone.
        let before = std::mem::replace(&mut self.used, used.clone());
        for device in before.union(&used) {
            let Ok(index) = number(device) else { continue };
            let none = BTreeSet::new();
            let wanted = picture.addresses.get(device).unwrap_or(&none);
            let now = there.iter().filter(|(port, ..)| *port == index).map(|(_, address, prefix)| (*address, *prefix));
            let now = now.gather::<BTreeSet<_>>();
            let gone = now
                .difference(wanted)
                .map(|(address, prefix)| self.kernel.remove_address(index, IpAddr::V4(*address), *prefix));
            let new = wanted
                .difference(&now)
                .map(|(address, prefix)| self.kernel.add_address(index, IpAddr::V4(*address), *prefix));
            // Those that Linux took from a router are its own, and so are those on the link, where it makes them.
            let mine = |one: &&Address6| {
                one.port == index
                    && one.is_ours
                    && (!one.address.is_unicast_link_local() || picture.connections.contains(device))
            };
            let now6 = there6.iter().filter(mine).map(|one| (one.address, one.prefix)).gather::<BTreeSet<_>>();
            let none = BTreeSet::new();
            let wanted6 = picture.addresses6.get(device).unwrap_or(&none);
            for (address, _) in now6.difference(wanted6).filter(|(_, length)| *length == 64) {
                if !address.is_unicast_link_local() {
                    self.gone.push((device.clone(), network6(*address, 64), Instant::now() + GONE));
                }
            }
            let gone6 = now6
                .difference(wanted6)
                .map(|(address, prefix)| self.kernel.remove_address(index, IpAddr::V6(*address), *prefix));
            let new6 = wanted6
                .difference(&now6)
                .map(|(address, prefix)| self.kernel.add_address(index, IpAddr::V6(*address), *prefix));
            for error in gone.chain(new).chain(gone6).chain(new6).filter_map(Result::err) {
                wrong.insert(device.clone(), error.to_string());
            }
        }
        Ok(())
    }

    /// Keeps the ways to prefixes that are gone, as long as they matter, and takes away the others.
    fn near(&mut self) -> io::Result<()> {
        let now = Instant::now();
        self.gone.retain(|(.., until)| *until > now);
        let wanted = self.gone.iter().map(|(device, prefix, _)| (device.clone(), *prefix)).gather::<BTreeSet<_>>();
        let text = fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default();
        let there = routes6(&text).filter(|(.., order, port)| *order == REFUSED && *port != "lo");
        let there = there.map(|(to, .., port)| (port.to_string(), to)).gather::<BTreeSet<_>>();
        for (device, prefix) in there.difference(&wanted) {
            self.kernel.remove_near6(number(device)?, *prefix, 64, REFUSED)?;
        }
        for (device, prefix) in wanted.difference(&there) {
            self.kernel.add_near6(number(device)?, *prefix, 64, REFUSED)?;
        }
        Ok(())
    }

    fn size(&self, device: &str, size: u32) -> io::Result<()> {
        let now = dot1os_net::read(device, "mtu");
        if now.is_empty() || now == size.to_string() { Ok(()) } else { self.kernel.resize(number(device)?, size) }
    }

    fn ways(&self, wanted: &BTreeSet<Way>) -> io::Result<()> {
        let there = ways(&fs::read_to_string("/proc/net/route")?);
        // One that does not work leaves the others alone.
        let mut fault = Ok(());
        for way in there.difference(wanted) {
            let gone = number(&way.port).and_then(|port| self.kernel.remove_way(port, &told(way)));
            fault = fault.and(gone);
        }
        // Again also those that are there, because the kernel drops one with the address it needs.
        for way in wanted {
            fault = fault.and(number(&way.port).and_then(|port| self.kernel.add_way(port, &told(way))));
        }
        fault
    }
}

fn told(way: &Way) -> dot1os_net::Way {
    dot1os_net::Way { to: way.to, prefix: way.prefix, router: way.router, order: ORDER * (way.order as u32 + 1) }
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
        // One that nobody has a use for is off.
        for socket in std::mem::take(&mut self.awake).into_iter().filter(|socket| !picture.sockets.contains(socket)) {
            note(&socket, number(&socket).and_then(|port| self.kernel.down(port)));
        }
        for socket in &picture.sockets {
            let bridge =
                picture.bridges.iter().find(|(_, bridge)| bridge.ports.contains_key(socket)).map(|(name, _)| name);
            note(socket, self.join(socket, bridge.map(String::as_str)));
            note(socket, number(socket).and_then(|port| self.kernel.up(port)));
        }
        // Unjoin and bring down ports removed from a bridge (for example Port.Enable = false).
        for (name, bridge) in &picture.bridges {
            if let Ok(entries) = fs::read_dir(format!("/sys/class/net/{name}/brif")) {
                for entry in entries.flatten() {
                    let member = entry.file_name().to_string_lossy().into_owned();
                    if !bridge.ports.contains_key(&member) && !member.contains(".sta") {
                        note(&member, self.join(&member, None));
                        if !picture.sockets.contains(&member) {
                            note(&member, number(&member).and_then(|port| self.kernel.down(port)));
                        }
                    }
                }
            }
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
                let wanted = list(members, false);
                note(port, self.be_in(port, wanted.clone(), false));
                // Dynamic 4-address WDS AP links (`wifi*.sta*`) inherit bridge membership and VLANs.
                for wds in wds_children(std::path::Path::new("/sys/class/net"), port) {
                    note(&wds, self.join(&wds, Some(name)));
                    note(&wds, self.be_in(&wds, wanted.clone(), false));
                    note(&wds, number(&wds).and_then(|idx| self.kernel.up(idx)));
                }
            }
        }
        for (name, bridge) in picture.bridges.iter().filter(|(_, bridge)| !bridge.knows_vlans) {
            for port in bridge.ports.keys() {
                for wds in wds_children(std::path::Path::new("/sys/class/net"), port) {
                    note(&wds, self.join(&wds, Some(name)));
                    note(&wds, number(&wds).and_then(|idx| self.kernel.up(idx)));
                }
            }
        }
        for (name, vlan) in &picture.vlans {
            note(name, self.vlan(name, &vlan.on, vlan.id));
        }
        for name in &picture.connections {
            note(name, number(name).and_then(|port| self.kernel.up(port)));
        }
        // One that is under another has to be larger first, and smaller last. The next time will do.
        self.sizes.extend(picture.sizes.keys().cloned());
        for device in self.sizes.clone() {
            let wanted = picture.sizes.get(&device).copied();
            // A port that has no room for more keeps its size, and PPP sees that.
            if let Err(error) = self.size(&device, wanted.unwrap_or(1500)) {
                eprintln!("network: {device} cannot have packets of another size: {error}");
            }
            if wanted.is_none() {
                self.sizes.remove(&device);
            }
        }
        for device in picture.sockets.iter().chain(picture.vlans.keys()).chain(&picture.connections) {
            note(device, believe_routers(device, picture.outside.contains(device)));
            note(device, speak_six(device, true));
        }
        let routes = fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default();
        let there = routes6(&routes).filter(|(.., order, _)| *order == DELEGATED);
        let there = there.map(|(to, length, router, _, port)| ((to, length), port.to_string(), router));
        let there = there.gather::<BTreeSet<_>>();
        for ((to, length), port, router) in there.difference(&picture.delegated) {
            let gone = number(port).and_then(|port| self.kernel.remove_way6(port, *to, *length, *router, DELEGATED));
            note(port, gone);
        }
        for ((to, length), port, router) in picture.delegated.difference(&there) {
            let new = number(port).and_then(|port| self.kernel.add_way6(port, *to, *length, *router, DELEGATED));
            note(port, new);
        }
        let refused = refused(&fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default());
        for (address, length) in refused.difference(&picture.given) {
            note("lo", self.kernel.no_longer_refuse(*address, *length, REFUSED));
        }
        for (address, length) in picture.given.difference(&refused) {
            note("lo", self.kernel.refuse(*address, *length, REFUSED));
        }
        if let Err(error) = self.addresses(picture, &mut wrong) {
            eprintln!("network: cannot read the addresses: {error}");
        }
        // One that is back is no longer gone.
        let given = picture.addresses6.values().flat_map(|all| all.iter().map(|(address, _)| network6(*address, 64)));
        let given = given.gather::<BTreeSet<_>>();
        self.gone.retain(|(_, prefix, _)| !given.contains(prefix));
        self.tidy();
        if let Err(error) = self.ways(&picture.ways) {
            eprintln!("network: cannot set the ways: {error}");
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

    fn keep_gone(&mut self, device: &str, prefix: Ipv6Addr, until: Instant) {
        if let Some((_, _, existing)) = self.gone.iter_mut().find(|(d, p, _)| d == device && *p == prefix) {
            *existing = (*existing).max(until);
        } else {
            self.gone.push((device.to_string(), prefix, until));
        }
    }

    fn sync_bridge_offload(&mut self, bridge: &str) -> bool {
        // Check kernel bridge offload sysfs hook when available; falls back safely to software forwarding.
        let path = format!("/sys/class/net/{bridge}/bridge/nf_call_iptables");
        let _ = fs::write(path, "0");
        fs::metadata(format!("/sys/class/net/{bridge}/bridge/fdb_n_learned")).is_ok()
    }

    fn flush_offload(&mut self, bridge: &str) {
        // Toggle bridge ageing briefly via sysfs to expire learned FDB entries without dropping the link.
        let path = format!("/sys/class/net/{bridge}/bridge/flush");
        let _ = fs::write(path, "1");
    }

    fn tidy(&mut self) {
        if let Err(error) = self.near() {
            eprintln!("network: cannot keep the way to a prefix that is gone: {error}");
        }
    }
}

/// Linux believes any computer that says it is a router. Only a provider's may. Since the gateway is a
/// router itself, that takes a 2.
fn believe_routers(device: &str, yes: bool) -> io::Result<()> {
    let file = format!("/proc/sys/net/ipv6/conf/{device}/accept_ra");
    let wanted = if yes { "2" } else { "0" };
    if fs::read_to_string(&file).is_ok_and(|now| now.trim() != wanted) { fs::write(file, wanted) } else { Ok(()) }
}

/// Dynamic 4-address WDS AP links created by the kernel (e.g. `wifi2.sta1` for `wifi2`).
pub(crate) fn wds_children(net: &std::path::Path, port: &str) -> Vec<String> {
    let prefix = format!("{port}.sta");
    let Ok(entries) = fs::read_dir(net) else { return Vec::new() };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            name.starts_with(&prefix).then_some(name)
        })
        .collect();
    out.sort();
    out
}

/// Whether a port has IPv6 at all.
fn speak_six(device: &str, yes: bool) -> io::Result<()> {
    let file = format!("/proc/sys/net/ipv6/conf/{device}/disable_ipv6");
    let wanted = if yes { "0" } else { "1" };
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

/// The parts of `/proc/net/ipv6_route`: to where, how long, the router, the order and the port.
fn routes6(text: &str) -> impl Iterator<Item = (Ipv6Addr, u8, Ipv6Addr, u32, &str)> {
    text.lines().filter_map(|line| {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        let address = |at: usize| Some(Ipv6Addr::from(u128::from_str_radix(fields.get(at)?, 16).ok()?));
        let number = |at: usize| u32::from_str_radix(fields.get(at)?, 16).ok();
        Some((address(0)?, number(1)? as u8, address(4)?, number(5)?, *fields.last()?))
    })
}

/// Active, non-reject IPv6 routes from `/proc/net/ipv6_route`.
pub(crate) fn routes6_full(text: &str) -> Vec<(String, Ipv6Addr, u8, Option<Ipv6Addr>, u32)> {
    text.lines()
        .filter_map(|line| {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            let addr = |at: usize| Some(Ipv6Addr::from(u128::from_str_radix(fields.get(at)?, 16).ok()?));
            let hex = |at: usize| u32::from_str_radix(fields.get(at)?, 16).ok();
            let flags = hex(8)?;
            // RTF_UP (0x1) set and RTF_REJECT (0x200) clear.
            if flags & 0x1 == 0 || flags & 0x200 != 0 {
                return None;
            }
            let dest = addr(0)?;
            let len = hex(1)? as u8;
            let hop = addr(4)?;
            let metric = hex(5)?;
            let dev = (*fields.last()?).to_string();
            Some((dev, dest, len, (!hop.is_unspecified()).then_some(hop), metric))
        })
        .collect()
}

/// Active IPv4 routes from `/proc/net/route`.
pub(crate) fn routes4(text: &str) -> Vec<(String, Ipv4Addr, Ipv4Addr, Option<Ipv4Addr>, u32)> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            let flags = u32::from_str_radix(fields.get(3)?, 16).ok()?;
            if flags & 0x1 == 0 {
                return None;
            }
            let addr = |at: usize| Some(Ipv4Addr::from(u32::from_str_radix(fields.get(at)?, 16).ok()?.to_ne_bytes()));
            let dest = addr(1)?;
            let gw = addr(2)?;
            let metric = fields.get(6)?.parse::<u32>().ok()?;
            let mask = addr(7)?;
            Some((fields[0].to_string(), dest, mask, (!gw.is_unspecified()).then_some(gw), metric))
        })
        .collect()
}

fn refused(text: &str) -> BTreeSet<(Ipv6Addr, u8)> {
    routes6(text)
        .filter(|(.., order, port)| *order == REFUSED && *port == "lo")
        .map(|(to, length, ..)| (to, length))
        .gather()
}

/// The router that a provider named on this port.
#[cfg(test)]
pub fn router6(text: &str, port: &str) -> Option<Ipv6Addr> {
    let out = |(to, length, router, _, on): &(Ipv6Addr, u8, Ipv6Addr, u32, &str)| {
        to.is_unspecified() && *length == 0 && *on == port && !router.is_unspecified()
    };
    routes6(text).find(out).map(|(_, _, router, ..)| router)
}

/// Those in `/proc/net/route` that were made here.
fn ways(text: &str) -> BTreeSet<Way> {
    let way = |line: &str| {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        // An address is there as the number that it is in memory.
        let address = |at: usize| Some(Ipv4Addr::from(u32::from_str_radix(fields.get(at)?, 16).ok()?.to_ne_bytes()));
        let order = fields.get(6)?.parse::<u32>().ok()?;
        (order >= ORDER).then_some(())?;
        Some(Way {
            order: (order / ORDER - 1) as usize,
            port: fields[0].into(),
            to: address(1)?,
            prefix: u32::from(address(7)?).leading_ones() as u8,
            router: address(2).filter(|router| !router.is_unspecified()),
        })
    };
    text.lines().skip(1).filter_map(way).gather()
}

/// Finds Linux DSA conduit interfaces (entries containing a `dsa` directory).
fn dsa_conduits(sys_net: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(sys_net) {
        for entry in entries.flatten() {
            if entry.path().join("dsa").exists()
                && let Some(name) = entry.file_name().to_str()
            {
                out.push(name.to_string());
            }
        }
    }
    out.sort();
    out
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
    fn finds_only_dsa_conduits() {
        let dir = std::env::temp_dir().join(format!("dot1os-dsa-conduits-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("eth0/dsa")).unwrap();
        fs::create_dir_all(dir.join("lan1")).unwrap();
        fs::create_dir_all(dir.join("lo")).unwrap();
        assert_eq!(dsa_conduits(&dir), vec!["eth0".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_dynamic_wds_children_for_wifi_port() {
        let dir = std::env::temp_dir().join(format!("dot1os-wds-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("wifi2")).unwrap();
        fs::create_dir_all(dir.join("wifi2.sta1")).unwrap();
        fs::create_dir_all(dir.join("wifi2.sta2")).unwrap();
        fs::create_dir_all(dir.join("wifi1.sta1")).unwrap();
        fs::create_dir_all(dir.join("wifi20.sta1")).unwrap();
        assert_eq!(wds_children(&dir, "wifi2"), vec!["wifi2.sta1", "wifi2.sta2"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn routes_of_ipv6_are_read() {
        let zero = "0".repeat(32);
        let text = format!(
            "{zero} 00 {zero} 00 fe800000000000000000000000000001 00000400 00000001 00000000 00450003      wan\n\
             20010db8000100000000000000000000 38 {zero} 00 {zero} 00001092 00000001 00000000 00200200       lo\n\
             {zero} 00 {zero} 00 {zero} ffffffff 00000001 00000000 00200200       lo\n"
        );
        assert_eq!(refused(&text), [("2001:db8:1::".parse().unwrap(), 56)].into());
        assert_eq!(router6(&text, "wan"), Some("fe80::1".parse().unwrap()));
        assert_eq!(router6(&text, "lo"), None);
    }

    #[test]
    fn ways_are_read() {
        let one = u32::from_ne_bytes([192, 0, 2, 1]);
        let ten = u32::from_ne_bytes([10, 0, 0, 0]);
        let mask = u32::from_ne_bytes([255, 0, 0, 0]);
        let text = format!(
            "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\n\
             wan 00000000 {one:08X} 0003 0 0 200 00000000 0 0 0\nwan {ten:08X} 00000000 0001 0 0 100 {mask:08X} 0 0 0\n\
             br1 0001A8C0 00000000 0001 0 0 0 00FFFFFF 0 0 0\n"
        );
        let port = String::from("wan");
        let out =
            Way { order: 1, port: port.clone(), to: [0; 4].into(), prefix: 0, router: Some([192, 0, 2, 1].into()) };
        let near = Way { order: 0, port, to: [10, 0, 0, 0].into(), prefix: 8, router: None };
        assert_eq!(ways(&text), [out, near].into());
    }
}

//! Asks the kernel to change ports, bridges, VLANs, addresses and routes (rtnetlink),
//! and hears from it when a port changes.

use crate::talk::{ALL, ANSWERED, NESTED, Talk, attribute, attributes};
use rustix::io::Errno;
use rustix::net::{AddressFamily, RecvFlags, SocketType, bind, netlink, recv, socket};
use std::fs::File;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::OwnedFd;

const NEW_LINK: u16 = 16;
const DELETE_LINK: u16 = 17;
const SET_LINK: u16 = 19;
const NEW_ADDRESS: u16 = 20;
const DELETE_ADDRESS: u16 = 21;
const GET_ADDRESS: u16 = 22;
const NEW_ROUTE: u16 = 24;
const DELETE_ROUTE: u16 = 25;
const GET_NEIGH: u16 = 30;
const CREATE_OR_REPLACE: u16 = 0x400 | 0x100;
const CREATE_NEW: u16 = 0x400 | 0x200;
const ON_LINK: u32 = 4;
const IPV4: u8 = 2;
const IPV6: u8 = 10;
const BRIDGE: u8 = 7;
/// The group that hears of every change to a port.
const LINKS: u32 = 1;
/// Neighbor entries (MAC to IPv6 address), for pinholes that follow prefix changes.
const NEIGHBORS: u32 = 0x04;
/// IPv4 address changes, for port forwarding when a WAN address comes or goes.
const ADDRESSES4: u32 = 0x10;
/// And of every address and route of IPv6, because Linux takes some from routers by itself.
const ADDRESSES6: u32 = 0x100;
const ROUTES6: u32 = 0x400;

/// The way to some addresses, or with a prefix of 0 to all.
#[derive(Debug, Clone, PartialEq)]
pub struct Way {
    pub to: Ipv4Addr,
    pub prefix: u8,
    /// Without one they are on the network of the port itself.
    pub router: Option<Ipv4Addr>,
    /// The smallest is taken first.
    pub order: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Address6 {
    pub port: u32,
    pub address: Ipv6Addr,
    pub prefix: u8,
    /// Somebody put it there, and it is not one that Linux took from a router.
    pub is_ours: bool,
    /// Somebody else on the network has it.
    pub is_taken: bool,
    /// Nobody knows yet whether somebody has it.
    pub is_new: bool,
    /// It is only for what is going on already.
    pub is_old: bool,
}

pub struct Netlink {
    talk: Talk,
}

/// How a port of a bridge is in a VLAN.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Member {
    pub id: u16,
    /// Frames leave without a tag.
    pub out: bool,
    /// Frames that come without a tag belong to it.
    pub into: bool,
    /// The bridge itself, which is the gateway's own end, and not one of its ports.
    pub own: bool,
}

impl Netlink {
    pub fn open() -> io::Result<Netlink> {
        Ok(Netlink { talk: Talk::open(None)? })
    }

    pub fn up(&self, port: u32) -> io::Result<()> {
        self.be_up(port, true)
    }

    pub fn down(&self, port: u32) -> io::Result<()> {
        self.be_up(port, false)
    }

    fn be_up(&self, port: u32, yes: bool) -> io::Result<()> {
        let mut body = link(0, port);
        // The flag IFF_UP, and the mask that says only it changes.
        body[8..12].copy_from_slice(&u32::from(yes).to_ne_bytes());
        body[12..16].copy_from_slice(&1u32.to_ne_bytes());
        self.change(NEW_LINK, 0, &body)
    }

    /// Changes the largest packet that a port sends.
    pub fn resize(&self, port: u32, size: u32) -> io::Result<()> {
        let mut body = link(0, port);
        attribute(&mut body, 4, &size.to_ne_bytes());
        self.change(NEW_LINK, 0, &body)
    }

    /// Makes a bridge. It has an address of its own, because otherwise it takes one of its
    /// ports, and changes when they do.
    pub fn add_bridge(&self, name: &str, mac: [u8; 6]) -> io::Result<()> {
        let mut body = link(0, 0);
        attribute(&mut body, 3, &[name.as_bytes(), b"\0"].concat());
        attribute(&mut body, 1, &mac);
        attribute(&mut body, 18, &kind(b"bridge", &[]));
        self.change(NEW_LINK, CREATE_NEW, &body)
    }

    /// Whether a bridge keeps VLANs apart. If so, a port is in those it was put in and no other.
    pub fn knows_vlans(&self, bridge: u32, yes: bool) -> io::Result<()> {
        let mut data = Vec::new();
        attribute(&mut data, 39, &0u16.to_ne_bytes());
        attribute(&mut data, 7, &[yes.into()]);
        let mut body = link(0, bridge);
        attribute(&mut body, 18, &kind(b"bridge", &data));
        self.change(NEW_LINK, 0, &body)
    }

    /// Makes a port that carries one VLAN of another port.
    pub fn add_vlan(&self, name: &str, on: u32, id: u16) -> io::Result<()> {
        let mut data = Vec::new();
        attribute(&mut data, 1, &id.to_ne_bytes());
        let mut body = link(0, 0);
        attribute(&mut body, 3, &[name.as_bytes(), b"\0"].concat());
        attribute(&mut body, 5, &on.to_ne_bytes());
        attribute(&mut body, 18, &kind(b"vlan", &data));
        self.change(NEW_LINK, CREATE_NEW, &body)
    }

    /// Creates a veth pair with `host_name` in the caller's namespace and `peer_name` in `peer_pid`'s namespace.
    pub fn add_veth(&self, host_name: &str, peer_name: &str, peer_pid: u32) -> io::Result<()> {
        let mut peer = link(0, 0);
        attribute(&mut peer, 3, &[peer_name.as_bytes(), b"\0"].concat());
        attribute(&mut peer, 19, &peer_pid.to_ne_bytes());
        let mut data = Vec::new();
        attribute(&mut data, 1 | NESTED, &peer);
        let mut body = link(0, 0);
        attribute(&mut body, 3, &[host_name.as_bytes(), b"\0"].concat());
        attribute(&mut body, 18 | NESTED, &kind(b"veth", &data));
        self.change(NEW_LINK, CREATE_NEW, &body)
    }

    pub fn remove(&self, port: u32) -> io::Result<()> {
        self.change(DELETE_LINK, 0, &link(0, port))
    }

    /// Makes a port part of a bridge, or takes it out of the one it is in.
    pub fn join(&self, port: u32, bridge: Option<u32>) -> io::Result<()> {
        let mut body = link(0, port);
        attribute(&mut body, 10, &bridge.unwrap_or(0).to_ne_bytes());
        self.change(NEW_LINK, 0, &body)
    }

    pub fn add_member(&self, port: u32, member: Member) -> io::Result<()> {
        let flags = if member.into { 2 } else { 0 } | if member.out { 4 } else { 0 };
        self.change(SET_LINK, 0, &membership(port, member.own, &[(flags, member.id)]))
    }

    /// Takes a port out of these VLANs, both ends included.
    pub fn remove_members(&self, port: u32, own: bool, from: u16, to: u16) -> io::Result<()> {
        let range = if from == to { vec![(0, from)] } else { vec![(8, from), (16, to)] };
        self.change(DELETE_LINK, 0, &membership(port, own, &range))
    }

    pub fn add_address(&self, port: u32, address: IpAddr, prefix: u8) -> io::Result<()> {
        self.change(NEW_ADDRESS, CREATE_OR_REPLACE, &address_body(port, address, prefix))
    }

    pub fn remove_address(&self, port: u32, address: IpAddr, prefix: u8) -> io::Result<()> {
        self.change(DELETE_ADDRESS, 0, &address_body(port, address, prefix))
    }

    /// Every IPv4 address that there is: the number of its port, itself and its prefix.
    pub fn addresses(&self) -> io::Result<Vec<(u32, Ipv4Addr, u8)>> {
        let answers = self.talk.ask(GET_ADDRESS, ALL, &[IPV4, 0, 0, 0, 0, 0, 0, 0])?;
        let one = |body: &Vec<u8>| {
            let port = u32::from_ne_bytes(body.get(4..8)?.try_into().ok()?);
            let (_, local) = attributes(&body[8..]).find(|(kind, _)| *kind == 2)?;
            Some((port, <[u8; 4]>::try_from(local).ok()?.into(), body[1]))
        };
        Ok(answers.iter().filter_map(one).collect())
    }

    /// Every IPv6 address that there is.
    pub fn addresses6(&self) -> io::Result<Vec<Address6>> {
        let answers = self.talk.ask(GET_ADDRESS, ALL, &[IPV6, 0, 0, 0, 0, 0, 0, 0])?;
        let one = |body: &Vec<u8>| {
            let port = u32::from_ne_bytes(body.get(4..8)?.try_into().ok()?);
            let (_, address) = attributes(&body[8..]).find(|(kind, _)| *kind == 1)?;
            let flags = attributes(&body[8..]).find(|(kind, _)| *kind == 8).map(|(_, flags)| flags);
            let flags = u32::from_ne_bytes(flags?.try_into().ok()?);
            Some(Address6 {
                port,
                address: <[u8; 16]>::try_from(address).ok()?.into(),
                prefix: body[1],
                is_ours: flags & 0x80 != 0,
                is_taken: flags & 8 != 0,
                is_new: flags & 0x40 != 0,
                is_old: flags & 0x20 != 0,
            })
        };
        Ok(answers.iter().filter_map(one).collect())
    }

    /// Global IPv6 neighbors with a known hardware address: `(ifindex, mac, address)`.
    pub fn neighbors6(&self) -> io::Result<Vec<(u32, [u8; 6], Ipv6Addr)>> {
        let answers = self.talk.ask(GET_NEIGH, ALL, &[IPV6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])?;
        let one = |body: &Vec<u8>| {
            if body.len() < 12 {
                return None;
            }
            let port = u32::from_ne_bytes(body[4..8].try_into().ok()?);
            let state = u16::from_ne_bytes(body[8..10].try_into().ok()?);
            // REACHABLE | STALE | DELAY | PROBE | PERMANENT.
            if state & (0x02 | 0x04 | 0x08 | 0x10 | 0x80) == 0 {
                return None;
            }
            let mut dst = None;
            let mut mac = None;
            for (kind, value) in attributes(&body[12..]) {
                match kind {
                    1 => dst = <[u8; 16]>::try_from(value).ok().map(Ipv6Addr::from),
                    2 => mac = <[u8; 6]>::try_from(value).ok(),
                    _ => {}
                }
            }
            let address = dst?;
            if address.is_unspecified()
                || address.is_loopback()
                || address.is_multicast()
                || address.is_unicast_link_local()
            {
                return None;
            }
            Some((port, mac?, address))
        };
        Ok(answers.iter().filter_map(one).collect())
    }

    /// Says no to whatever goes to these addresses and to no network of ours. Otherwise it would go back to
    /// the provider, who sends it here again.
    pub fn refuse(&self, to: Ipv6Addr, prefix: u8, order: u32) -> io::Result<()> {
        self.change(NEW_ROUTE, CREATE_OR_REPLACE, &refusal(to, prefix, order))
    }

    /// The way to the networks of a router at home, by its address on the link.
    pub fn add_way6(&self, port: u32, to: Ipv6Addr, prefix: u8, router: Ipv6Addr, order: u32) -> io::Result<()> {
        self.change(NEW_ROUTE, CREATE_OR_REPLACE, &way6(port, to, prefix, router, order))
    }

    pub fn remove_way6(&self, port: u32, to: Ipv6Addr, prefix: u8, router: Ipv6Addr, order: u32) -> io::Result<()> {
        self.change(DELETE_ROUTE, 0, &way6(port, to, prefix, router, order))
    }

    /// These addresses are on the network of this port, though the gateway has none among them.
    pub fn add_near6(&self, port: u32, to: Ipv6Addr, prefix: u8, order: u32) -> io::Result<()> {
        self.change(NEW_ROUTE, CREATE_OR_REPLACE, &near6(port, to, prefix, order))
    }

    pub fn remove_near6(&self, port: u32, to: Ipv6Addr, prefix: u8, order: u32) -> io::Result<()> {
        self.change(DELETE_ROUTE, 0, &near6(port, to, prefix, order))
    }

    pub fn no_longer_refuse(&self, to: Ipv6Addr, prefix: u8, order: u32) -> io::Result<()> {
        self.change(DELETE_ROUTE, 0, &refusal(to, prefix, order))
    }

    pub fn add_way(&self, port: u32, way: &Way) -> io::Result<()> {
        self.change(NEW_ROUTE, CREATE_OR_REPLACE, &way_body(port, way))
    }

    pub fn remove_way(&self, port: u32, way: &Way) -> io::Result<()> {
        self.change(DELETE_ROUTE, 0, &way_body(port, way))
    }

    pub(crate) fn change(&self, kind: u16, flags: u16, body: &[u8]) -> io::Result<()> {
        self.talk.ask(kind, ANSWERED | flags, body).map(drop)
    }

    pub(crate) fn dump(&self, kind: u16, flags: u16, body: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        self.talk.ask(kind, flags, body)
    }
}

/// Hears when a port comes, goes, or gains or loses its cable.
pub struct Changes {
    socket: OwnedFd,
}

impl Changes {
    pub fn open() -> io::Result<Changes> {
        Changes::open_groups(LINKS | ADDRESSES6 | ROUTES6)
    }

    /// Hears of link, IPv4 address, and neighbor changes that affect firewall and NAT rules.
    pub fn firewall() -> io::Result<Changes> {
        Changes::open_groups(LINKS | ADDRESSES4 | NEIGHBORS)
    }

    fn open_groups(groups: u32) -> io::Result<Changes> {
        let socket = socket(AddressFamily::NETLINK, SocketType::RAW, None)?;
        bind(&socket, &netlink::SocketAddrNetlink::new(0, groups))?;
        Ok(Changes { socket })
    }

    /// Waits for the next one. What it was does not matter, because whoever hears it looks.
    pub fn wait(&self) -> io::Result<()> {
        match recv(&self.socket, &mut [0; 8192][..], RecvFlags::empty()) {
            // Too many at once for the kernel to keep. Something changed, all the same.
            Ok(_) | Err(Errno::NOBUFS | Errno::INTR) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

fn link(family: u8, port: u32) -> Vec<u8> {
    let mut body = vec![0; 16];
    body[0] = family;
    body[4..8].copy_from_slice(&port.to_ne_bytes());
    body
}

fn kind(name: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    attribute(&mut out, 1, name);
    if !data.is_empty() {
        attribute(&mut out, 2 | NESTED, data);
    }
    out
}

fn membership(port: u32, own: bool, vlans: &[(u16, u16)]) -> Vec<u8> {
    let mut about = Vec::new();
    attribute(&mut about, 0, &if own { 2u16 } else { 1 }.to_ne_bytes());
    for (flags, id) in vlans {
        attribute(&mut about, 2, &[flags.to_ne_bytes(), id.to_ne_bytes()].concat());
    }
    let mut body = link(BRIDGE, port);
    attribute(&mut body, 26 | NESTED, &about);
    body
}

fn address_body(port: u32, address: IpAddr, prefix: u8) -> Vec<u8> {
    let (family, bytes) = match address {
        IpAddr::V4(address) => (IPV4, address.octets().to_vec()),
        IpAddr::V6(address) => (IPV6, address.octets().to_vec()),
    };
    let mut body = vec![family, prefix, 0, 0];
    body.extend(port.to_ne_bytes());
    attribute(&mut body, 2, &bytes);
    attribute(&mut body, 1, &bytes);
    if let IpAddr::V4(address) = address {
        let host = u32::MAX.checked_shr(prefix.into()).unwrap_or(0);
        attribute(&mut body, 4, &(u32::from(address) | host).to_be_bytes());
    }
    body
}

fn refusal(to: Ipv6Addr, prefix: u8, order: u32) -> Vec<u8> {
    // The main table, made at boot, unreachable.
    let mut body = vec![IPV6, prefix, 0, 0, 254, 3, 0, 7, 0, 0, 0, 0];
    attribute(&mut body, 1, &to.octets());
    attribute(&mut body, 6, &order.to_ne_bytes());
    body
}

fn way6(port: u32, to: Ipv6Addr, prefix: u8, router: Ipv6Addr, order: u32) -> Vec<u8> {
    let mut body = near6(port, to, prefix, order);
    attribute(&mut body, 5, &router.octets());
    body
}

fn near6(port: u32, to: Ipv6Addr, prefix: u8, order: u32) -> Vec<u8> {
    let mut body = refusal(to, prefix, order);
    // An ordinary route, by this port.
    body[7] = 1;
    attribute(&mut body, 4, &port.to_ne_bytes());
    body
}

fn way_body(port: u32, way: &Way) -> Vec<u8> {
    // The main table, made at boot, a plain route.
    // Everywhere may be at the other end of a line, and the rest is on the network itself.
    let near = if way.router.is_some() || way.prefix == 0 { 0 } else { 253 };
    let mut body = vec![IPV4, way.prefix, 0, 0, 254, 3, near, 1];
    // The router is on this port, also where its address is not one of the network. A provider
    // may give each subscriber an address with a mask that has room for nobody else.
    let flags = if way.router.is_some() { ON_LINK } else { 0 };
    body.extend(flags.to_ne_bytes());
    if way.prefix > 0 {
        attribute(&mut body, 1, &way.to.octets());
    }
    attribute(&mut body, 4, &port.to_ne_bytes());
    if let Some(router) = way.router {
        attribute(&mut body, 5, &router.octets());
    }
    attribute(&mut body, 6, &way.order.to_ne_bytes());
    body
}

/// The kernel's number for a port.
pub fn number(name: &str) -> io::Result<u32> {
    let text = io::read_to_string(File::open(format!("/sys/class/net/{name}/ifindex"))?)?;
    text.trim().parse().map_err(|_| io::ErrorKind::InvalidData.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reading needs no rights, so this asks the kernel of whoever runs the tests.
    #[test]
    fn the_kernel_lists_its_addresses() {
        let found = Netlink::open().unwrap().addresses().unwrap();
        let own = (number("lo").unwrap(), Ipv4Addr::LOCALHOST, 8);
        assert!(found.contains(&own), "{found:?}");
    }

    #[test]
    fn the_kernel_lists_its_neighbors6() {
        let _ = Netlink::open().unwrap().neighbors6().unwrap();
    }
}

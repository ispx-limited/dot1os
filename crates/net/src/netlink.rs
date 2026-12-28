//! Asks the kernel to change ports, bridges, VLANs, addresses and routes (rtnetlink),
//! and hears from it when a port changes.

use rustix::io::Errno;
use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketType, bind, netlink, recv, sendto, socket};
use std::fs::File;
use std::io;
use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;

const NEW_LINK: u16 = 16;
const DELETE_LINK: u16 = 17;
const SET_LINK: u16 = 19;
const NEW_ADDRESS: u16 = 20;
const DELETE_ADDRESS: u16 = 21;
const GET_ADDRESS: u16 = 22;
const NEW_ROUTE: u16 = 24;
const DELETE_ROUTE: u16 = 25;
const REQUEST: u16 = 1;
const ANSWERED: u16 = 4;
const ALL: u16 = 0x300;
const CREATE_OR_REPLACE: u16 = 0x400 | 0x100;
const CREATE_NEW: u16 = 0x400 | 0x200;
const IPV4: u8 = 2;
const BRIDGE: u8 = 7;
const NESTED: u16 = 0x8000;
/// The group that hears of every change to a port.
const LINKS: u32 = 1;

pub struct Netlink {
    socket: OwnedFd,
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
        Ok(Netlink { socket: socket(AddressFamily::NETLINK, SocketType::RAW, None)? })
    }

    pub fn up(&self, port: u32) -> io::Result<()> {
        let mut body = link(0, port);
        // The flag IFF_UP, and the mask that says only it changes.
        body[8..12].copy_from_slice(&1u32.to_ne_bytes());
        body[12..16].copy_from_slice(&1u32.to_ne_bytes());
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

    pub fn add_address(&self, port: u32, address: Ipv4Addr, prefix: u8) -> io::Result<()> {
        self.change(NEW_ADDRESS, CREATE_OR_REPLACE, &address_body(port, address, prefix))
    }

    pub fn remove_address(&self, port: u32, address: Ipv4Addr, prefix: u8) -> io::Result<()> {
        self.change(DELETE_ADDRESS, 0, &address_body(port, address, prefix))
    }

    /// Every IPv4 address that there is: the number of its port, itself and its prefix.
    pub fn addresses(&self) -> io::Result<Vec<(u32, Ipv4Addr, u8)>> {
        self.say(GET_ADDRESS, ALL, &[IPV4, 0, 0, 0, 0, 0, 0, 0])?;
        let mut found = Vec::new();
        let mut buffer = vec![0; 32768];
        loop {
            let (length, _) = recv(&self.socket, &mut buffer, RecvFlags::empty())?;
            for (kind, body) in messages(&buffer[..length]) {
                match kind {
                    NEW_ADDRESS if body.len() >= 8 => {
                        let port = u32::from_ne_bytes([body[4], body[5], body[6], body[7]]);
                        let local = attributes(&body[8..]).find(|(kind, _)| *kind == 2);
                        let address = local.and_then(|(_, value)| <[u8; 4]>::try_from(value).ok());
                        found.extend(address.map(|address| (port, address.into(), body[1])));
                    }
                    // The end, or an error, which comes instead of it.
                    2 | 3 => return Ok(found),
                    _ => {}
                }
            }
        }
    }

    /// The way to everything else, through a router. The smallest `order` is taken first.
    pub fn add_way_out(&self, port: u32, router: Ipv4Addr, order: u32) -> io::Result<()> {
        self.change(NEW_ROUTE, CREATE_OR_REPLACE, &way_out(port, router, order))
    }

    pub fn remove_way_out(&self, port: u32, router: Ipv4Addr, order: u32) -> io::Result<()> {
        self.change(DELETE_ROUTE, 0, &way_out(port, router, order))
    }

    fn say(&self, kind: u16, flags: u16, body: &[u8]) -> io::Result<()> {
        let mut message = Vec::with_capacity(16 + body.len());
        message.extend((16 + body.len() as u32).to_ne_bytes());
        message.extend(kind.to_ne_bytes());
        message.extend((REQUEST | flags).to_ne_bytes());
        message.extend([0; 8]);
        message.extend(body);
        sendto(&self.socket, &message, SendFlags::empty(), &netlink::SocketAddrNetlink::new(0, 0))?;
        Ok(())
    }

    fn change(&self, kind: u16, flags: u16, body: &[u8]) -> io::Result<()> {
        self.say(kind, ANSWERED | flags, body)?;
        let mut answer = [0; 4096];
        let (length, _) = recv(&self.socket, &mut answer, RecvFlags::empty())?;
        // The answer is an error message, whose code is 0 when all is well.
        let code = answer[..length].get(16..20).and_then(|code| code.try_into().ok()).map(i32::from_ne_bytes);
        match code {
            Some(0) => Ok(()),
            Some(code) => Err(io::Error::from_raw_os_error(-code)),
            None => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

/// Hears when a port comes, goes, or gains or loses its cable.
pub struct Changes {
    socket: OwnedFd,
}

impl Changes {
    pub fn open() -> io::Result<Changes> {
        let socket = socket(AddressFamily::NETLINK, SocketType::RAW, None)?;
        bind(&socket, &netlink::SocketAddrNetlink::new(0, LINKS))?;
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

fn address_body(port: u32, address: Ipv4Addr, prefix: u8) -> Vec<u8> {
    let mut body = vec![IPV4, prefix, 0, 0];
    body.extend(port.to_ne_bytes());
    attribute(&mut body, 2, &address.octets());
    attribute(&mut body, 1, &address.octets());
    let host = u32::MAX.checked_shr(prefix.into()).unwrap_or(0);
    attribute(&mut body, 4, &(u32::from(address) | host).to_be_bytes());
    body
}

fn way_out(port: u32, router: Ipv4Addr, order: u32) -> Vec<u8> {
    // Everywhere, the main table, made at boot, a plain route.
    let mut body = vec![IPV4, 0, 0, 0, 254, 3, 0, 1, 0, 0, 0, 0];
    attribute(&mut body, 4, &port.to_ne_bytes());
    attribute(&mut body, 5, &router.octets());
    attribute(&mut body, 6, &order.to_ne_bytes());
    body
}

/// Adds one attribute to a message for the kernel.
pub fn attribute(body: &mut Vec<u8>, kind: u16, value: &[u8]) {
    body.extend((4 + value.len() as u16).to_ne_bytes());
    body.extend(kind.to_ne_bytes());
    body.extend(value);
    body.resize(body.len().next_multiple_of(4), 0);
}

/// The messages in what the kernel sent: the kind of each, and what follows its head.
pub fn messages(mut rest: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let length = u32::from_ne_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let kind = u16::from_ne_bytes(rest.get(4..6)?.try_into().ok()?);
        let body = rest.get(16..length)?;
        rest = rest.get(length.next_multiple_of(4)..).unwrap_or_default();
        Some((kind, body))
    })
}

/// The attributes in a message: the kind of each, and its value.
pub fn attributes(mut rest: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let length = usize::from(u16::from_ne_bytes(rest.get(..2)?.try_into().ok()?));
        let kind = u16::from_ne_bytes(rest.get(2..4)?.try_into().ok()?);
        let value = rest.get(4..length)?;
        rest = rest.get(length.next_multiple_of(4)..).unwrap_or_default();
        Some((kind & 0x3fff, value))
    })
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
}

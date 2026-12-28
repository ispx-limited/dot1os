//! Asks the kernel to change ports, addresses and routes (rtnetlink).

use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketType, netlink, recv, sendto, socket};
use std::fs::File;
use std::io;
use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;

const NEW_LINK: u16 = 16;
const NEW_ADDRESS: u16 = 20;
const DELETE_ADDRESS: u16 = 21;
const NEW_ROUTE: u16 = 24;
const REQUEST_ANSWERED: u16 = 1 | 4;
const CREATE_OR_REPLACE: u16 = 0x400 | 0x100;
const CREATE_NEW: u16 = 0x400 | 0x200;
const IPV4: u8 = 2;

pub struct Netlink {
    socket: OwnedFd,
}

impl Netlink {
    pub fn open() -> io::Result<Netlink> {
        Ok(Netlink { socket: socket(AddressFamily::NETLINK, SocketType::RAW, None)? })
    }

    pub fn up(&self, port: u32) -> io::Result<()> {
        let mut body = vec![0; 16];
        body[4..8].copy_from_slice(&port.to_ne_bytes());
        // The flag IFF_UP, and the mask that says only it changes.
        body[8..12].copy_from_slice(&1u32.to_ne_bytes());
        body[12..16].copy_from_slice(&1u32.to_ne_bytes());
        self.ask(NEW_LINK, 0, &body)
    }

    /// Makes a bridge, which joins ports into one network. It is no error if it is there.
    pub fn add_bridge(&self, name: &str, mac: [u8; 6]) -> io::Result<()> {
        let mut body = vec![0; 16];
        attribute(&mut body, 3, &[name.as_bytes(), b"\0"].concat());
        // Its own address. Otherwise it takes one of its ports, and changes when they do.
        attribute(&mut body, 1, &mac);
        let mut kind = Vec::new();
        attribute(&mut kind, 1, b"bridge");
        attribute(&mut body, 18, &kind);
        match self.ask(NEW_LINK, CREATE_NEW, &body) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            result => result,
        }
    }

    /// Makes a port part of a bridge.
    pub fn join(&self, port: u32, bridge: u32) -> io::Result<()> {
        let mut body = vec![0; 16];
        body[4..8].copy_from_slice(&port.to_ne_bytes());
        attribute(&mut body, 10, &bridge.to_ne_bytes());
        self.ask(NEW_LINK, 0, &body)
    }

    pub fn add_address(&self, port: u32, address: Ipv4Addr, prefix: u8) -> io::Result<()> {
        self.ask(NEW_ADDRESS, CREATE_OR_REPLACE, &address_body(port, address, prefix))
    }

    pub fn remove_address(&self, port: u32, address: Ipv4Addr, prefix: u8) -> io::Result<()> {
        self.ask(DELETE_ADDRESS, 0, &address_body(port, address, prefix))
    }

    /// A route through `router`, or straight out of the port without one.
    pub fn add_route(&self, port: u32, to: Ipv4Addr, prefix: u8, router: Option<Ipv4Addr>) -> io::Result<()> {
        let scope = if router.is_some() { 0 } else { 253 };
        // The main table, made at boot, a plain route.
        let mut body = vec![IPV4, prefix, 0, 0, 254, 3, scope, 1, 0, 0, 0, 0];
        if prefix > 0 {
            attribute(&mut body, 1, &to.octets());
        }
        attribute(&mut body, 4, &port.to_ne_bytes());
        if let Some(router) = router {
            attribute(&mut body, 5, &router.octets());
        }
        self.ask(NEW_ROUTE, CREATE_OR_REPLACE, &body)
    }

    fn ask(&self, kind: u16, flags: u16, body: &[u8]) -> io::Result<()> {
        let mut message = Vec::with_capacity(16 + body.len());
        message.extend((16 + body.len() as u32).to_ne_bytes());
        message.extend(kind.to_ne_bytes());
        message.extend((REQUEST_ANSWERED | flags).to_ne_bytes());
        message.extend([0; 8]);
        message.extend(body);
        sendto(&self.socket, &message, SendFlags::empty(), &netlink::SocketAddrNetlink::new(0, 0))?;
        let mut answer = [0; 1024];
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

fn address_body(port: u32, address: Ipv4Addr, prefix: u8) -> Vec<u8> {
    let mut body = vec![IPV4, prefix, 0, 0];
    body.extend(port.to_ne_bytes());
    attribute(&mut body, 2, &address.octets());
    attribute(&mut body, 1, &address.octets());
    let host = u32::MAX.checked_shr(prefix.into()).unwrap_or(0);
    attribute(&mut body, 4, &(u32::from(address) | host).to_be_bytes());
    body
}

/// Adds one attribute to a message for the kernel.
pub fn attribute(body: &mut Vec<u8>, kind: u16, value: &[u8]) {
    body.extend((4 + value.len() as u16).to_ne_bytes());
    body.extend(kind.to_ne_bytes());
    body.extend(value);
    body.resize(body.len().next_multiple_of(4), 0);
}

/// The kernel's number for a port.
pub fn number(name: &str) -> io::Result<u32> {
    let text = io::read_to_string(File::open(format!("/sys/class/net/{name}/ifindex"))?)?;
    text.trim().parse().map_err(|_| io::ErrorKind::InvalidData.into())
}

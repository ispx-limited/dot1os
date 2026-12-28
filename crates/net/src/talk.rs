//! How a program talks to any part of the kernel (netlink): what a message looks like, and what
//! comes back. The parts differ in what they are asked, and that is in the files beside this.

use rustix::io::Errno;
use rustix::net::netlink::SocketAddrNetlink;
use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::net::{AddressFamily, Protocol, RecvFlags, SendFlags, SocketType, bind, recv, sendto, socket};
use std::io;
use std::os::fd::OwnedFd;
use std::time::Duration;

const REQUEST: u16 = 1;
/// The kernel says whether it was done.
pub const ANSWERED: u16 = 4;
/// Everything of one kind that there is.
pub const ALL: u16 = 0x300;
const ERROR: u16 = 2;
const DONE: u16 = 3;
/// What an attribute has that holds others.
pub const NESTED: u16 = 0x8000;

pub struct Talk {
    socket: OwnedFd,
}

impl Talk {
    /// With the part that has this number. `None` is the one for ports, addresses and routes.
    pub fn open(part: Option<Protocol>) -> io::Result<Talk> {
        Ok(Talk { socket: socket(AddressFamily::NETLINK, SocketType::RAW, part)? })
    }

    /// Hears what this group is told of, from now on. `most` is the longest wait of `next`.
    pub fn hear(&self, group: u32, most: Duration) -> io::Result<()> {
        // The kernel has a bit for each of the first 32.
        let bit = group.checked_sub(1).and_then(|bit| 1u32.checked_shl(bit)).ok_or(io::ErrorKind::Unsupported)?;
        set_socket_timeout(&self.socket, Timeout::Recv, Some(most))?;
        Ok(bind(&self.socket, &SocketAddrNetlink::new(0, bit))?)
    }

    /// The next messages that came by themselves.
    pub fn next(&self) -> io::Result<Vec<Vec<u8>>> {
        let mut buffer = vec![0; 32768];
        let (length, _) = recv(&self.socket, &mut buffer, RecvFlags::empty())?;
        Ok(messages(&buffer[..length]).map(|(_, body)| body.to_vec()).collect())
    }

    /// Asks one thing, and returns the body of each answer.
    pub fn ask(&self, kind: u16, flags: u16, body: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        let mut out = Vec::with_capacity(16 + body.len());
        message(&mut out, kind, flags, body);
        self.send(&out)?;
        let mut answers = Vec::new();
        let mut buffer = vec![0; 32768];
        loop {
            let length = match recv(&self.socket, &mut buffer, RecvFlags::empty()) {
                Ok((length, _)) => length,
                Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            };
            for (kind, body) in messages(&buffer[..length]) {
                match kind {
                    ERROR | DONE => return code(body).map(|()| answers),
                    _ => answers.push(body.to_vec()),
                }
            }
        }
    }

    /// Asks many things that are done together or not at all. `count` of them are answered,
    /// and all the answers are there once they were sent.
    pub fn ask_together(&self, out: &[u8], count: usize) -> io::Result<()> {
        self.send(out)?;
        let mut good = 0;
        let mut buffer = vec![0; 32768];
        loop {
            let length = match recv(&self.socket, &mut buffer, RecvFlags::DONTWAIT) {
                Ok((length, _)) => length,
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) if good == count => return Ok(()),
                Err(Errno::AGAIN) => return Err(io::Error::other("the kernel did not answer for everything")),
                Err(error) => return Err(error.into()),
            };
            for (_, body) in messages(&buffer[..length]).filter(|(kind, _)| *kind == ERROR) {
                code(body)?;
                good += 1;
            }
        }
    }

    fn send(&self, out: &[u8]) -> io::Result<()> {
        sendto(&self.socket, out, SendFlags::empty(), &SocketAddrNetlink::new(0, 0))?;
        Ok(())
    }
}

/// What the last answer comes to. Its code is 0 when all is well.
fn code(body: &[u8]) -> io::Result<()> {
    match body.get(..4).and_then(|code| code.try_into().ok()).map(i32::from_ne_bytes) {
        Some(0) => Ok(()),
        Some(code) => Err(io::Error::from_raw_os_error(-code)),
        None => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// Adds a message for the kernel.
pub fn message(out: &mut Vec<u8>, kind: u16, flags: u16, body: &[u8]) {
    out.extend((16 + body.len() as u32).to_ne_bytes());
    out.extend(kind.to_ne_bytes());
    out.extend((REQUEST | flags).to_ne_bytes());
    out.extend([0; 8]);
    out.extend(body);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_not_the_end_of_a_list() {
        let refused = code(&(-(Errno::PERM.raw_os_error())).to_ne_bytes());
        assert_eq!(refused.unwrap_err().raw_os_error(), Some(Errno::PERM.raw_os_error()));
        assert!(code(&[0; 4]).is_ok() && code(&[]).is_err());
        // The kernel has no message of this kind, and says so.
        let nobody = Talk::open(None).unwrap().ask(0x3ff, ALL, &[0; 16]);
        assert!(nobody.unwrap_err().raw_os_error().is_some());
    }
}

//! Asks a part of the kernel that has a name and no number of its own, such as the one
//! for radios (generic netlink).

use crate::netlink::{attribute, attributes, messages};
use rustix::io::Errno;
use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketType, netlink, recv, sendto, socket};
use std::io;
use std::os::fd::OwnedFd;

/// The part that knows the numbers of the others.
const CONTROL: u16 = 16;
const GET_FAMILY: u8 = 3;
const REQUEST: u16 = 1;
const ANSWERED: u16 = 4;
const ALL: u16 = 0x300;
const ERROR: u16 = 2;
const DONE: u16 = 3;

pub struct Generic {
    socket: OwnedFd,
    family: u16,
}

impl Generic {
    /// The part of the kernel with this name. It is not there in a kernel without it.
    pub fn open(name: &str) -> io::Result<Generic> {
        let socket = socket(AddressFamily::NETLINK, SocketType::RAW, Some(netlink::GENERIC))?;
        let mut asked = Vec::new();
        attribute(&mut asked, 2, &[name.as_bytes(), b"\0"].concat());
        let mut part = Generic { socket, family: CONTROL };
        let answers = part.ask(GET_FAMILY, &asked)?;
        let number = answers.iter().flat_map(|answer| attributes(answer)).find(|(kind, _)| *kind == 1);
        let number = number.and_then(|(_, value)| Some(u16::from_ne_bytes(value.try_into().ok()?)));
        part.family = number.ok_or(io::ErrorKind::InvalidData)?;
        Ok(part)
    }

    /// Has it do something, and returns the attributes of each answer.
    pub fn ask(&self, command: u8, body: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        self.talk(command, REQUEST | ANSWERED, body)
    }

    /// Everything of one kind that there is.
    pub fn list(&self, command: u8, body: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        self.talk(command, REQUEST | ALL, body)
    }

    fn talk(&self, command: u8, flags: u16, body: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        let mut message = Vec::with_capacity(20 + body.len());
        message.extend((20 + body.len() as u32).to_ne_bytes());
        message.extend(self.family.to_ne_bytes());
        message.extend(flags.to_ne_bytes());
        message.extend([0; 8]);
        message.extend([command, 1, 0, 0]);
        message.extend(body);
        sendto(&self.socket, &message, SendFlags::empty(), &netlink::SocketAddrNetlink::new(0, 0))?;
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
                    // Its code is 0 when all is well.
                    ERROR | DONE => {
                        let code = body.get(..4).and_then(|code| code.try_into().ok()).map_or(0, i32::from_ne_bytes);
                        return if code == 0 { Ok(answers) } else { Err(io::Error::from_raw_os_error(-code)) };
                    }
                    _ => answers.extend(body.get(4..).map(<[u8]>::to_vec)),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The part that lists the others is in every kernel.
    #[test]
    fn a_part_of_the_kernel_is_found_by_its_name() {
        let part = match Generic::open("nlctrl") {
            // The program that runs the tests as MIPS code has no such sockets.
            Err(error) if error.raw_os_error() == Some(Errno::PROTONOSUPPORT.raw_os_error()) => return,
            part => part.unwrap(),
        };
        assert_eq!(part.family, CONTROL);
        assert!(!part.list(GET_FAMILY, &[]).unwrap().is_empty());
        assert_eq!(Generic::open("nobody").map(|_| ()).unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}

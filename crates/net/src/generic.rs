//! Asks a part of the kernel that has a name and no number of its own, such as the one
//! for radios (generic netlink).

use crate::talk::{ALL, ANSWERED, Talk, attribute, attributes};
use rustix::net::netlink;
use std::io;

/// The part that knows the numbers of the others.
const CONTROL: u16 = 16;
const GET_FAMILY: u8 = 3;

pub struct Generic {
    talk: Talk,
    family: u16,
}

impl Generic {
    /// The part of the kernel with this name. It is not there in a kernel without it.
    pub fn open(name: &str) -> io::Result<Generic> {
        let talk = Talk::open(Some(netlink::GENERIC))?;
        let mut asked = Vec::new();
        attribute(&mut asked, 2, &[name.as_bytes(), b"\0"].concat());
        let mut part = Generic { talk, family: CONTROL };
        let answers = part.ask(GET_FAMILY, &asked)?;
        let number = answers.iter().flat_map(|answer| attributes(answer)).find(|(kind, _)| *kind == 1);
        let number = number.and_then(|(_, value)| Some(u16::from_ne_bytes(value.try_into().ok()?)));
        part.family = number.ok_or(io::ErrorKind::InvalidData)?;
        Ok(part)
    }

    /// Has it do something, and returns the attributes of each answer.
    pub fn ask(&self, command: u8, body: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        self.talk(command, ANSWERED, body)
    }

    /// Everything of one kind that there is.
    pub fn list(&self, command: u8, body: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        self.talk(command, ALL, body)
    }

    fn talk(&self, command: u8, flags: u16, body: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        let answers = self.talk.ask(self.family, flags, &[&[command, 1, 0, 0], body].concat())?;
        // Each begins with the same four bytes.
        Ok(answers.iter().filter_map(|answer| answer.get(4..)).map(<[u8]>::to_vec).collect())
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
            Err(error) if error.raw_os_error() == Some(rustix::io::Errno::PROTONOSUPPORT.raw_os_error()) => return,
            part => part.unwrap(),
        };
        assert_eq!(part.family, CONTROL);
        assert!(!part.list(GET_FAMILY, &[]).unwrap().is_empty());
        assert_eq!(Generic::open("nobody").map(|_| ()).unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}

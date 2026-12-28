//! The kernel's side of PPPoE. A program finds a provider and makes the connection, and the
//! kernel carries the traffic. This holds the calls for that and nothing else: what is said to
//! a provider, and what comes of it, is in `ppp`, which has no unsafe code.

use rustix::ioctl::{Getter, Opcode, Setter, Updater, ioctl, opcode};
use rustix::net::addr::{SocketAddrArg, SocketAddrLen, SocketAddrOpaque};
use rustix::net::{AddressFamily, Protocol, RecvFlags, SendFlags, SocketType, bind, connect, recv, send, socket};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};

/// Frames that find a provider, and frames of a session.
pub const DISCOVERY: u16 = 0x8863;
pub const SESSION: u16 = 0x8864;

/// An address of the kernel, as the bytes that it is.
struct Address<const SIZE: usize>([u8; SIZE]);

// SAFETY: the pointer is to `SIZE` bytes that live as long as the call, and the length says so.
// The kernel copies them, and checks what they say. They need no alignment for that.
#[allow(unsafe_code)]
unsafe impl<const SIZE: usize> SocketAddrArg for Address<SIZE> {
    unsafe fn with_sockaddr<R>(&self, f: impl FnOnce(*const SocketAddrOpaque, SocketAddrLen) -> R) -> R {
        f(self.0.as_ptr().cast(), SIZE as SocketAddrLen)
    }
}

/// Whole Ethernet frames of one kind, on one port.
pub struct Wire(OwnedFd);

impl Wire {
    /// `port` is the number that the kernel has for it.
    pub fn open(port: u32, kind: u16) -> io::Result<Wire> {
        // Of no kind until it is on its port, so that it hears nothing from another one.
        let wire = socket(AddressFamily::PACKET, SocketType::RAW, None)?;
        // `struct sockaddr_ll` of `linux/if_packet.h`: the family, the kind, the port, and what
        // only the kernel fills in.
        let mut address = [0; 20];
        address[..2].copy_from_slice(&AddressFamily::PACKET.as_raw().to_ne_bytes());
        address[2..4].copy_from_slice(&kind.to_be_bytes());
        address[4..8].copy_from_slice(&port.to_ne_bytes());
        bind(&wire, &Address(address))?;
        Ok(Wire(wire))
    }

    pub fn send(&self, frame: &[u8]) -> io::Result<()> {
        send(&self.0, frame, SendFlags::empty())?;
        Ok(())
    }

    /// The next frame, if there is one.
    pub fn next(&self, into: &mut [u8]) -> io::Result<usize> {
        Ok(recv(&self.0, into, RecvFlags::DONTWAIT)?.0)
    }

    pub fn try_clone(&self) -> io::Result<Wire> {
        Ok(Wire(self.0.try_clone()?))
    }
}

impl AsFd for Wire {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Tells the kernel of a session with this provider on this port. It lasts until this is dropped.
pub struct Session(OwnedFd);

impl Session {
    pub fn open(port: &str, peer: [u8; 6], number: u16) -> io::Result<Session> {
        let session = socket(AddressFamily::PPPOX, SocketType::STREAM, None::<Protocol>)?;
        // `struct sockaddr_pppox` of `linux/if_pppox.h`, which is packed: the family, PPPoE among
        // others, the number of the session, who it is with, and the name of the port.
        let mut address = [0; 30];
        address[..2].copy_from_slice(&AddressFamily::PPPOX.as_raw().to_ne_bytes());
        address[6..8].copy_from_slice(&number.to_be_bytes());
        address[8..14].copy_from_slice(&peer);
        // The last byte stays zero, because it ends the name.
        let name = address[14..29].get_mut(..port.len()).ok_or(io::ErrorKind::InvalidInput)?;
        name.copy_from_slice(port.as_bytes());
        connect(&session, &Address(address))?;
        Ok(Session(session))
    }

    /// The number that the kernel has for it.
    #[allow(unsafe_code)]
    pub fn number(&self) -> io::Result<u32> {
        // `PPPIOCGCHAN` of `linux/ppp-ioctl.h`.
        const NUMBER: Opcode = opcode::read::<i32>(b't', 55);
        // SAFETY: it writes one `int`, and `Getter` has room for one.
        let number = unsafe { ioctl(&self.0, Getter::<NUMBER, i32>::new())? };
        number.try_into().map_err(|_| io::ErrorKind::InvalidData.into())
    }
}

/// Lets this file, which is `/dev/ppp`, read and write what is about a session itself, by the
/// number that the kernel has for it. Only who may change the network can.
#[allow(unsafe_code)]
pub fn attach(file: &File, number: u32) -> io::Result<()> {
    // `PPPIOCATTCHAN`.
    const ATTACH: Opcode = opcode::write::<i32>(b't', 56);
    let number = i32::try_from(number).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: it reads one `int`.
    unsafe { ioctl(file, Setter::<ATTACH, i32>::new(number))? };
    Ok(())
}

/// Makes the port `ppp<number>`, which lasts for as long as this file, which is `/dev/ppp`. Only who may
/// change the network can.
#[allow(unsafe_code)]
pub fn make_port(file: &File, number: u32) -> io::Result<()> {
    // `PPPIOCNEWUNIT`.
    const MAKE: Opcode = opcode::read_write::<i32>(b't', 62);
    let mut wanted = i32::try_from(number).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: it reads and writes one `int`, which is `wanted`.
    unsafe { ioctl(file, Updater::<MAKE, i32>::new(&mut wanted))? };
    Ok(())
}

/// Lets the traffic of that port go over the session that this file is attached to.
#[allow(unsafe_code)]
pub fn carry(file: &File, number: u32) -> io::Result<()> {
    // `PPPIOCCONNECT`.
    const CARRY: Opcode = opcode::write::<i32>(b't', 58);
    let number = i32::try_from(number).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: it reads one `int`.
    unsafe { ioctl(file, Setter::<CARRY, i32>::new(number))? };
    Ok(())
}

//! Gets files from the kernel's PPP, and does nothing else.
//!
//! The kernel makes a port for PPP, or lets anybody talk over a session, only for who may change the
//! network. What reads the messages of a provider should not be able to do that, so there are two
//! processes. This one has the right, hears nothing from the network, and hands over the files.
//! The other one gives up the right before it reads anything.

use dot1os_pppox::{attach, make_port};
use rustix::fs::{Mode, OFlags, open};
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage,
    SendFlags, SocketFlags, SocketType, recv, recvmsg, send, sendmsg, socketpair,
};
use rustix::thread::{
    CapabilitySet, CapabilitySets, capabilities, configure_capability_in_ambient_set, set_capabilities,
};
use std::fs::File;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};
use std::process::{Command, Stdio};

/// What the program is called with, to be this.
pub const DOOR: &str = "ppp-door";
const PACKETS: CapabilitySet = CapabilitySet::NET_RAW;
const NETWORK: CapabilitySet = CapabilitySet::NET_ADMIN;

/// Gives up a right for good.
fn without(right: CapabilitySet) -> io::Result<()> {
    let now = capabilities(None)?;
    if now.permitted.contains(right) {
        configure_capability_in_ambient_set(right, false)?;
        let less = CapabilitySets {
            effective: now.effective - right,
            permitted: now.permitted - right,
            inheritable: now.inheritable - right,
        };
        set_capabilities(None, less)?;
    }
    Ok(())
}

/// What can be asked for: a port, or the end of a session.
const PORT: u8 = 1;
const SESSION: u8 = 2;

fn get(what: u8, number: u32) -> io::Result<File> {
    let file = File::from(open("/dev/ppp", OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?);
    match what {
        PORT => make_port(&file, number)?,
        SESSION => attach(&file, number)?,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    }
    Ok(file)
}

/// The process behind the door. Whoever asks is on its standard input.
pub fn door() -> io::Result<()> {
    without(PACKETS)?;
    let asker = io::stdin();
    let asker = asker.as_fd();
    loop {
        let mut asked = [0; 5];
        // Nothing to read is that the other one has gone.
        if recv(asker, &mut asked[..], RecvFlags::empty())?.0 < asked.len() {
            return Ok(());
        }
        let [what, number @ ..] = asked;
        match get(what, u32::from_ne_bytes(number)) {
            Ok(file) => {
                let mut room = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
                let mut with = SendAncillaryBuffer::new(&mut room);
                let files = [file.as_fd()];
                with.push(SendAncillaryMessage::ScmRights(&files));
                sendmsg(asker, &[IoSlice::new(&[0; 4])], &mut with, SendFlags::empty())?;
            }
            Err(error) => drop(send(asker, &error.raw_os_error().unwrap_or(1).to_ne_bytes(), SendFlags::empty())?),
        }
    }
}

pub struct Door(OwnedFd);

impl Door {
    /// Starts the other process and gives up the right that it has. This has to come before
    /// any thread, because each one has its own rights.
    pub fn start() -> io::Result<Door> {
        let (ours, theirs) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        Command::new(std::env::current_exe()?).arg(DOOR).stdin(Stdio::from(theirs)).env_clear().spawn()?;
        without(NETWORK)?;
        Ok(Door(ours))
    }

    /// The file of a new port `ppp<number>`.
    pub fn port(&self, number: u32) -> io::Result<File> {
        self.ask(PORT, number)
    }

    /// The file for what is about a session itself.
    pub fn session(&self, number: u32) -> io::Result<File> {
        self.ask(SESSION, number)
    }

    fn ask(&self, what: u8, number: u32) -> io::Result<File> {
        let [a, b, c, d] = number.to_ne_bytes();
        send(&self.0, &[what, a, b, c, d], SendFlags::empty())?;
        let mut room = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut with = RecvAncillaryBuffer::new(&mut room);
        let mut wrong = [0; 4];
        let got = recvmsg(&self.0, &mut [IoSliceMut::new(&mut wrong)], &mut with, RecvFlags::CMSG_CLOEXEC)?;
        let files = with.drain().filter_map(|one| match one {
            RecvAncillaryMessage::ScmRights(files) => Some(files),
            _ => None,
        });
        match files.flatten().next() {
            Some(file) => Ok(file.into()),
            None if got.bytes == 0 => Err(io::ErrorKind::BrokenPipe.into()),
            None => Err(io::Error::from_raw_os_error(i32::from_ne_bytes(wrong))),
        }
    }
}

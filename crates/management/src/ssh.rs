//! The SSH manager. It runs the server that is in images made for finding
//! faults, and says whether it answers. Keys only: there is no password that
//! could be guessed.

use dot1os_sdk::{Bus, Def, Object, object};
use rustix::process::{Pid, Signal, kill_process};
use std::io;
use std::net::{Ipv4Addr, TcpStream};
use std::process::{Command, Stdio};
use std::time::Duration;

const SERVER: &str = "/bin/dropbear";
const PID: &str = "/run/ssh.pid";

object! {
    /// No controller can see this.
    pub status struct Server in "ssh." { Listening: bool }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    Server::defs()
}

/// A server outlives a manager that was killed, and would keep the port.
fn end_old() {
    let text = std::fs::read_to_string(PID).unwrap_or_default();
    if let Some(old) = text.trim().parse().ok().and_then(Pid::from_raw) {
        let _ = kill_process(old, Signal::KILL);
        let _ = std::fs::remove_file(PID);
    }
}

pub fn run() -> io::Result<()> {
    end_old();
    let mut bus = Bus::<()>::open(defs(), &[], || {})?;
    // In front, errors to our output, host keys made when needed, no
    // passwords, and no forwarding of ports.
    let mut server = Command::new(SERVER)
        .args(["-F", "-E", "-R", "-s", "-j", "-k", "-p", "22", "-P", PID])
        .stdin(Stdio::null())
        .spawn()?;
    loop {
        if let Some(status) = server.try_wait()? {
            return Err(io::Error::other(format!("the server stopped: {status}")));
        }
        let answers = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, 22).into(), Duration::from_secs(1)).is_ok();
        bus.say("ssh.", &Server { Listening: answers })?;
        bus.next(if answers { Duration::from_secs(30) } else { Duration::from_millis(100) })?;
    }
}

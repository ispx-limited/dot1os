//! The SSH manager. It runs the server that is in images made for finding
//! faults, and says whether it answers. Keys only: there is no password that
//! could be guessed.

use dot1os_bus::{Def, Kind, Say, connection, receive, send};
use rustix::process::{Pid, Signal, kill_process};
use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, TcpStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

const SERVER: &str = "/bin/dropbear";
const PID: &str = "/run/ssh.pid";
pub const LISTENING: &str = "ssh.Listening";

/// The parameters this manager answers for. No controller can see them.
pub fn defs() -> Vec<Def> {
    vec![Def::status(LISTENING, Kind::Bool)]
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
    let mut bus = connection()?;
    // If the core goes, so do we, and the server with us.
    let mut reader = bus.try_clone()?;
    end_old();
    // In front, errors to our output, host keys made when needed, no
    // passwords, and no forwarding of ports.
    let mut server = Command::new(SERVER)
        .args(["-F", "-E", "-R", "-s", "-j", "-k", "-p", "22", "-P", PID])
        .stdin(Stdio::null())
        .spawn()?;
    thread::spawn(move || {
        while receive::<dot1os_bus::Hear>(&mut reader).is_ok() {}
        std::process::exit(0);
    });
    send(&mut bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;
    let mut said = None;
    loop {
        if let Some(status) = server.try_wait()? {
            return Err(io::Error::other(format!("the server stopped: {status}")));
        }
        let answers = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, 22).into(), Duration::from_secs(1)).is_ok();
        if said != Some(answers) {
            let values = BTreeMap::from([(LISTENING.to_string(), answers.to_string())]);
            send(&mut bus, &Say::Publish { values })?;
            said = Some(answers);
        }
        thread::sleep(if answers { Duration::from_secs(30) } else { Duration::from_millis(100) });
    }
}

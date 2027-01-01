//! The SSH manager. It runs the server that is in images made for finding
//! faults, and says whether it answers. Keys only: there is no password that
//! could be guessed.
//!
//! Who may reach it is in the rows of `Device.SSH.Server.`, and nobody may without one. The server hears on every network,
//! and the firewall lets in what the rows say.

use dot1os_sdk::common::Networks;
use dot1os_sdk::{Bus, Def, Gather, Link, List, Number, Object, Picture, Text, choice, object};
use rustix::process::{Pid, Signal, kill_process};
use std::collections::BTreeSet;
use std::io;
use std::net::{Ipv4Addr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const SERVER: &str = "/bin/dropbear";
const PID: &str = "/run/ssh.pid";
/// More ports than anybody needs.
const MOST: usize = 8;

choice!(ServiceStatus { Disabled, Enabled, Error });
choice!(Status { Disabled, Enabled, Error, Misconfigured = "Error_Misconfigured" });
object! {
    pub config struct Service in "Device.SSH." { Enable: bool = "true" }
}
object! {
    /// Where the gateway can be logged in to, and from where. Without an address that may, nobody can.
    pub config struct Server in "Device.SSH.Server.{i}." by Alias {
        Enable: bool = "false",
        Alias: Text<64> = "",
        /// One network. Nothing is all of them.
        Interface: Link<Networks> = "",
        Port: Number<1, 65535> = "22",
        /// The only login there is belongs to root.
        AllowRootLogin: bool = "false",
        AllowAllIPv4: bool = "false",
        /// Such as `192.0.2.0/24`.
        IPv4AllowedSourcePrefix: List<Text<18>, 16> = "",
        AllowAllIPv6: bool = "false",
        IPv6AllowedSourcePrefix: List<Text<43>, 16> = "",
    }
}
object! {
    pub status struct ServiceState in "Device.SSH." { Status: ServiceStatus }
}
object! {
    pub status struct ServerState in "Device.SSH.Server.{i}." { Status: Status }
}
object! {
    /// Whether it is as it should be: it answers, or nobody is meant to log in. A start waits for this, and a gateway
    /// whose controller turned SSH off has to start as well. No controller can see it.
    pub status struct Listening in "ssh." { Listening: bool }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    [Service::defs(), Server::defs(), ServiceState::defs(), ServerState::defs(), Listening::defs()].concat()
}

impl Server {
    /// Whether anybody could log in with this.
    fn makes_sense(&self) -> bool {
        let good = |prefixes: Vec<&str>, is_4: bool| {
            prefixes
                .into_iter()
                .all(|text| dot1os_net::prefix(text).is_some_and(|(address, _)| address.is_ipv4() == is_4))
        };
        let (four, six) = (&self.IPv4AllowedSourcePrefix.0, &self.IPv6AllowedSourcePrefix.0);
        let somebody = self.AllowAllIPv4 || self.AllowAllIPv6 || !four.is_empty() || !six.is_empty();
        somebody
            && self.AllowRootLogin
            && good(four.iter().map(|one| &*one.0).gather(), true)
            && good(six.iter().map(|one| &*one.0).gather(), false)
    }
}

/// A server outlives a manager that was killed, and would keep the port.
fn end_old() {
    let text = std::fs::read_to_string(PID).unwrap_or_default();
    if let Some(old) = text.trim().parse().ok().and_then(Pid::from_raw) {
        let _ = kill_process(old, Signal::KILL);
        let _ = std::fs::remove_file(PID);
    }
}

fn start(ports: &BTreeSet<i64>) -> io::Result<Child> {
    // In front, errors to our output, host keys made when needed, no
    // passwords, and no forwarding of ports.
    let mut command = Command::new(SERVER);
    command.args(["-F", "-E", "-R", "-s", "-j", "-k", "-P", PID]);
    for port in ports {
        command.arg("-p").arg(port.to_string());
    }
    command.stdin(Stdio::null()).spawn()
}

pub fn run() -> io::Result<()> {
    end_old();
    let mut bus = Bus::<()>::open(defs(), &["Device.SSH."], || {})?;
    let mut server = None::<(BTreeSet<i64>, Child)>;
    loop {
        let is_on = Service::read(&bus.values, "Device.SSH.").Enable;
        let rows = Server::all(&bus.values);
        let wanted = rows.iter().filter(|(_, row)| is_on && row.Enable && row.makes_sense());
        let ports = wanted.map(|(_, row)| row.Port.0).take(MOST).gather::<BTreeSet<_>>();
        if server.as_ref().map(|(ports, _)| ports) != Some(&ports).filter(|ports| !ports.is_empty()) {
            // Whoever is logged in has a process of their own, and stays.
            if let Some((_, mut old)) = server.take() {
                let _ = old.kill();
                let _ = old.wait();
            }
            if !ports.is_empty() {
                server = Some((ports.clone(), start(&ports)?));
            }
        }
        let mut answers = false;
        if let Some((ports, child)) = &mut server {
            if let Some(status) = child.try_wait()? {
                return Err(io::Error::other(format!("the server stopped: {status}")));
            }
            let answers_on = |port: &i64| {
                let to = (Ipv4Addr::LOCALHOST, *port as u16).into();
                TcpStream::connect_timeout(&to, Duration::from_secs(1)).is_ok()
            };
            answers = ports.iter().all(answers_on);
        }
        let mut picture = Picture::default();
        picture.say("ssh.", &Listening { Listening: answers || ports.is_empty() });
        let service_status = match (!ports.is_empty(), answers) {
            (false, _) => ServiceStatus::Disabled,
            (true, true) => ServiceStatus::Enabled,
            (true, false) => ServiceStatus::Error,
        };
        let works = |is_on| match (is_on, answers) {
            (false, _) => Status::Disabled,
            (true, true) => Status::Enabled,
            (true, false) => Status::Error,
        };
        picture.say("Device.SSH.", &ServiceState { Status: service_status });
        for (row, one) in &rows {
            let is_wrong = is_on && one.Enable && !one.makes_sense();
            let status = if is_wrong { Status::Misconfigured } else { works(is_on && one.Enable) };
            picture.say(row, &ServerState { Status: status });
        }
        bus.show(picture)?;
        bus.next(if answers || ports.is_empty() { Duration::from_secs(30) } else { Duration::from_millis(100) })?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_has_to_say_who_may_come_in() {
        let row = |change: fn(&mut Server)| {
            let mut row = Server { Enable: true, AllowRootLogin: true, ..Server::first() };
            change(&mut row);
            row.makes_sense()
        };
        assert!(!row(|_| {}), "nobody may");
        assert!(row(|row| row.AllowAllIPv6 = true));
        assert!(row(|row| row.IPv4AllowedSourcePrefix = List(vec!["192.0.2.0/24".into()])));
        assert!(row(|row| row.IPv6AllowedSourcePrefix = List(vec!["2001:db8::/32".into(), "2001:db8:1::1".into()])));
        for wrong in ["192.0.2.0/33", "192.0.2.0/", "home", "2001:db8::/32"] {
            let mut row = Server { Enable: true, AllowRootLogin: true, AllowAllIPv6: true, ..Server::first() };
            row.IPv4AllowedSourcePrefix = List(vec![wrong.into()]);
            assert!(!row.makes_sense(), "{wrong}");
        }
        assert!(!row(|row| (row.AllowAllIPv4, row.AllowRootLogin) = (true, false)), "nobody else has a login");
    }
}

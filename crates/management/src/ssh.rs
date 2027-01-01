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

/// Socket inode numbers held open by `pid`, read from `/proc/<pid>/fd`.
fn socket_inodes(pid: u32) -> BTreeSet<u64> {
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return BTreeSet::new();
    };
    entries
        .flatten()
        .filter_map(|entry| std::fs::read_link(entry.path()).ok())
        .filter_map(|target| {
            let text = target.to_str()?;
            text.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok()
        })
        .collect()
}

/// Ports in `TCP_LISTEN` (`0A`) owned by one of `inodes`, parsed from a `/proc/net/tcp` or `tcp6` table.
fn listening_ports_from(table: &str, inodes: &BTreeSet<u64>) -> BTreeSet<u16> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut cols = line.split_ascii_whitespace();
            let local = cols.nth(1)?;
            let state = cols.nth(1)?;
            let inode: u64 = cols.nth(5)?.parse().ok()?;
            if state != "0A" || !inodes.contains(&inode) {
                return None;
            }
            let (_, port) = local.rsplit_once(':')?;
            u16::from_str_radix(port, 16).ok()
        })
        .collect()
}

/// Ports `pid` is actively listening on, checked passively through procfs without connecting.
fn listening_ports(pid: u32) -> BTreeSet<u16> {
    let inodes = socket_inodes(pid);
    if inodes.is_empty() {
        return BTreeSet::new();
    }
    let mut ports = BTreeSet::new();
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(table) = std::fs::read_to_string(path) {
            ports.extend(listening_ports_from(&table, &inodes));
        }
    }
    ports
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
            let listening = listening_ports(child.id());
            answers = ports.iter().all(|port| u16::try_from(*port).is_ok_and(|p| listening.contains(&p)));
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

    #[test]
    fn listening_ports_matches_listening_sockets_owned_by_process() {
        let inodes = BTreeSet::from([101, 202, 303, 404]);
        let tcp4 = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 101 1 0000000000000000 100 0 0 10 0
   1: 0100007F:08AE 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 999 1 0000000000000000 100 0 0 10 0
   2: 0100007F:08AF 0100007F:C000 01 00000000:00000000 00:00000000 00000000     0        0 303 1 0000000000000000 100 0 0 10 0
   3: 0100007F:08B0 0100007F:C001 06 00000000:00000000 00:00000000 00000000     0        0 404 1 0000000000000000 100 0 0 10 0
   4: malformed line
";
        let tcp6 = "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000000000000:08AE 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 202 1 0000000000000000 100 0 0 10 0
   1: 00000000000000000000000000000000:08B1 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 888 1 0000000000000000 100 0 0 10 0
";
        assert_eq!(listening_ports_from(tcp4, &inodes), BTreeSet::from([22]));
        assert_eq!(listening_ports_from(tcp6, &inodes), BTreeSet::from([2222]));
    }

    #[test]
    fn listening_ports_detects_bound_listener_without_connecting() {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let pid = std::process::id();

        assert!(listening_ports(pid).contains(&port));
        assert_eq!(listener.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);

        drop(listener);
        assert!(!listening_ports(pid).contains(&port));
    }
}

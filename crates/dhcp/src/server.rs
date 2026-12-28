//! The server for the home. It hears of its port and address from the LAN
//! manager, and answers on that port only.
//!
//! While there is no way to the provider, it does not call itself a router, so a
//! computer keeps the internet it has on another port. Leases are short then, so
//! that computers soon hear when there is one.

use crate::packet::{self, ACK, Answer, DECLINE, DISCOVER, NAK, OFFER, RELEASE, REQUEST, Request};
use dot1os_bus::{Def, Hear, Kind, Say, connection, receive, send};
use std::collections::BTreeMap;
use std::io;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const PORT: &str = "Device.Ethernet.Interface.2.";
const ADDRESS: &str = "Device.IP.Interface.2.";
/// The part of the network that is given out, counted from its start.
const FIRST: u32 = 100;
const COUNT: u32 = 150;
const UPLINK: &str = "Device.DHCPv4.Client.1.";
const NAT: &str = "Device.NAT.InterfaceSetting.1.Status";
const LEASE: Duration = Duration::from_secs(3600);
const LEASE_OFFLINE: Duration = Duration::from_secs(60);
/// How long an offer is kept for whoever asked.
const OFFERED: Duration = Duration::from_secs(30);

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let text = |name, max| Def::status(&format!("Device.DHCPv4.Server.Pool.{{i}}.{name}"), Kind::Text { max });
    vec![text("Status", 16), text("MinAddress", 15), text("MaxAddress", 15)]
}

pub fn run() -> io::Result<()> {
    let mut bus = connection()?;
    send(&mut bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;
    send(&mut bus, &Say::Watch { prefixes: vec![PORT.into(), ADDRESS.into(), UPLINK.into(), NAT.into()] })?;
    let mut known = BTreeMap::new();
    let (name, address) = loop {
        if let Hear::Changed { values } = receive(&mut bus)? {
            known.extend(values);
        }
        let get = |path: String| known.get(&path).cloned().flatten();
        let address = get(format!("{ADDRESS}IPv4Address.1.IPAddress")).and_then(|address| address.parse().ok());
        if let (Some(name), Some(address)) = (get(format!("{PORT}Name")), address) {
            break (name, address);
        }
    };
    let socket = crate::socket(&name, 67)?;
    let mut pool = Pool::new(address);
    let state = [
        ("Status", "Enabled".to_string()),
        ("MinAddress", pool.address(0).to_string()),
        ("MaxAddress", pool.address(COUNT - 1).to_string()),
    ];
    let values = state.map(|(name, value)| (format!("Device.DHCPv4.Server.Pool.1.{name}"), value)).into();
    send(&mut bus, &Say::Publish { values })?;
    // The port and its address are fixed, and the way out is not. If the core goes, so do we.
    let way_out = Arc::new(Mutex::new(online(&known)));
    let shared = way_out.clone();
    thread::spawn(move || {
        while let Ok(hear) = receive(&mut bus) {
            if let Hear::Changed { values } = hear {
                known.extend(values);
                *shared.lock().unwrap() = online(&known);
            }
        }
        std::process::exit(0);
    });

    let mut buffer = [0; 1500];
    loop {
        let (length, _) = socket.recv_from(&mut buffer)?;
        let Some(request) = packet::read_request(&buffer[..length]) else { continue };
        pool.online = way_out.lock().unwrap().clone();
        let Some(answer) = pool.answer(&request, Instant::now()) else { continue };
        // One without an address can only hear a broadcast.
        let to =
            if answer.kind == NAK || request.holding.is_unspecified() { Ipv4Addr::BROADCAST } else { request.holding };
        if let Err(error) = socket.send_to(&packet::write_answer(&request, &answer), (to, 68)) {
            eprintln!("dhcp-server: cannot send: {error}");
        }
    }
}

/// The provider's DNS servers, if there is a way to the provider.
fn online(known: &BTreeMap<String, Option<String>>) -> Option<Vec<Ipv4Addr>> {
    let get = |path: &str| known.get(path).cloned().flatten().unwrap_or_default();
    let up = get(NAT) == "Enabled" && get(&format!("{UPLINK}DHCPStatus")) == "Bound";
    up.then(|| get(&format!("{UPLINK}DNSServers")).split(',').filter_map(|server| server.parse().ok()).collect())
}

struct Lease {
    /// Who has it. Empty when somebody else was found to be using the address.
    client: Vec<u8>,
    until: Instant,
}

/// The addresses, and who has them. They are not saved: after a restart a client
/// that asks for the address it had is given it.
struct Pool {
    server: Ipv4Addr,
    leases: BTreeMap<Ipv4Addr, Lease>,
    /// The DNS servers to name, while there is a way to the provider.
    online: Option<Vec<Ipv4Addr>>,
}

impl Pool {
    fn new(server: Ipv4Addr) -> Pool {
        Pool { server, leases: BTreeMap::new(), online: None }
    }

    fn address(&self, index: u32) -> Ipv4Addr {
        (u32::from(self.server) & 0xffff_ff00 | (FIRST + index)).into()
    }

    /// Whether this client may have this address.
    fn free(&self, address: Ipv4Addr, client: &[u8], now: Instant) -> bool {
        (self.address(0)..=self.address(COUNT - 1)).contains(&address)
            && self.leases.get(&address).is_none_or(|lease| lease.client == client || lease.until <= now)
    }

    fn answer(&mut self, request: &Request, now: Instant) -> Option<Answer> {
        let client = request.client.as_slice();
        let lease = if self.online.is_some() { LEASE } else { LEASE_OFFLINE };
        let (server, online) = (self.server, self.online.clone());
        let answer = |kind, address| Some(Answer { kind, address, server, seconds: lease.as_secs() as u32, online });
        let ours = request.server == Some(self.server);
        match request.kind {
            DISCOVER => {
                let address = self.choose(request, now)?;
                let held = self.leases.get(&address).filter(|lease| lease.client == client).map(|lease| lease.until);
                let until = held.unwrap_or(now).max(now + OFFERED);
                let answer = answer(OFFER, address);
                self.leases.insert(address, Lease { client: client.into(), until });
                answer
            }
            // It took the offer of another server.
            REQUEST if request.server.is_some() && !ours => {
                self.leases.retain(|_, lease| lease.client != client);
                None
            }
            REQUEST => {
                let holding = Some(request.holding).filter(|address| !address.is_unspecified());
                let address = holding.or(request.wanted)?;
                if !self.free(address, client, now) {
                    return answer(NAK, Ipv4Addr::UNSPECIFIED);
                }
                let answer = answer(ACK, address);
                self.leases.retain(|_, lease| lease.client != client);
                self.leases.insert(address, Lease { client: client.into(), until: now + lease });
                answer
            }
            DECLINE if ours => {
                let lease = self.leases.get_mut(&request.wanted?).filter(|lease| lease.client == client)?;
                *lease = Lease { client: Vec::new(), until: now + LEASE };
                None
            }
            RELEASE if ours => {
                self.leases.retain(|_, lease| lease.client != client);
                None
            }
            _ => None,
        }
    }

    /// The address it has, or the one it asks for, or one that follows from who
    /// it is, so that it is likely to get the same one after a restart.
    fn choose(&self, request: &Request, now: Instant) -> Option<Ipv4Addr> {
        let client = request.client.as_slice();
        let had = self.leases.iter().find(|(_, lease)| lease.client == client).map(|(address, _)| *address);
        let start =
            client.iter().fold(0x811c_9dc5u32, |hash, byte| (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193));
        let any = (0..COUNT).map(|step| self.address((start % COUNT + step) % COUNT));
        had.into_iter().chain(request.wanted).chain(any).find(|address| self.free(*address, client, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);

    fn request(kind: u8, client: u8) -> Request {
        Request {
            kind,
            id: 7,
            broadcast: false,
            holding: Ipv4Addr::UNSPECIFIED,
            mac: [client; 6],
            client: vec![client; 6],
            named: false,
            wanted: None,
            server: None,
        }
    }

    fn at(last: u8) -> Ipv4Addr {
        Ipv4Addr::new(192, 168, 1, last)
    }

    fn take(pool: &mut Pool, client: u8, now: Instant) -> Ipv4Addr {
        let offer = pool.answer(&request(DISCOVER, client), now).unwrap();
        assert_eq!(offer.kind, OFFER);
        let take = Request { wanted: Some(offer.address), server: Some(SERVER), ..request(REQUEST, client) };
        assert_eq!(pool.answer(&take, now).unwrap(), Answer { kind: ACK, ..offer.clone() });
        offer.address
    }

    #[test]
    fn each_client_gets_an_address_of_its_own_until_there_are_none() {
        let (mut pool, now) = (Pool::new(SERVER), Instant::now());
        let given =
            (0..COUNT).map(|client| take(&mut pool, client as u8, now)).collect::<std::collections::BTreeSet<_>>();
        assert_eq!((given.len(), given.first(), given.last()), (COUNT as usize, Some(&at(100)), Some(&at(249))));
        assert_eq!(pool.answer(&request(DISCOVER, 200), now), None);
        assert!(pool.answer(&request(DISCOVER, 200), now + LEASE).is_some(), "a lease ends");
    }

    #[test]
    fn it_is_a_router_only_with_a_way_out() {
        let mut known = BTreeMap::new();
        let mut put = |path: String, value: &str| {
            known.insert(path, Some(value.to_string()));
            online(&known)
        };
        assert_eq!(put(format!("{UPLINK}DNSServers"), "192.0.2.2,192.0.2.3"), None);
        assert_eq!(put(format!("{UPLINK}DHCPStatus"), "Bound"), None, "it does not forward yet");
        let dns = put(NAT.into(), "Enabled");
        assert_eq!(dns, Some(vec![Ipv4Addr::new(192, 0, 2, 2), Ipv4Addr::new(192, 0, 2, 3)]));
        let (mut pool, now) = (Pool::new(SERVER), Instant::now());
        assert_eq!(pool.answer(&request(DISCOVER, 5), now).unwrap().seconds, 60, "ask again soon");
        pool.online = dns.clone();
        let offer = pool.answer(&request(DISCOVER, 5), now).unwrap();
        assert_eq!((offer.seconds, offer.online), (3600, dns));
        assert_eq!(put(format!("{UPLINK}DHCPStatus"), "Selecting"), None);
    }

    #[test]
    fn a_client_keeps_its_address_when_the_server_forgets() {
        let now = Instant::now();
        let address = take(&mut Pool::new(SERVER), 5, now);
        let mut pool = Pool::new(SERVER);
        let renew = Request { holding: address, ..request(REQUEST, 5) };
        assert_eq!(pool.answer(&renew, now).map(|answer| (answer.kind, answer.address)), Some((ACK, address)));
        let other = Request { wanted: Some(address), ..request(DISCOVER, 6) };
        assert_ne!(pool.answer(&other, now).unwrap().address, address, "and nobody else gets it");
    }

    #[test]
    fn an_address_that_is_not_ours_to_give_is_refused() {
        let (mut pool, now) = (Pool::new(SERVER), Instant::now());
        let taken = take(&mut pool, 5, now);
        for address in [SERVER, at(99), at(250), Ipv4Addr::new(10, 0, 0, 100), taken] {
            let ask = Request { wanted: Some(address), ..request(REQUEST, 6) };
            assert_eq!(pool.answer(&ask, now).unwrap().kind, NAK, "{address}");
        }
    }

    #[test]
    fn a_client_that_goes_elsewhere_frees_its_address() {
        let (mut pool, now) = (Pool::new(SERVER), Instant::now());
        pool.answer(&request(DISCOVER, 5), now);
        let other = Request { wanted: Some(at(9)), server: Some(at(2)), ..request(REQUEST, 5) };
        assert_eq!(pool.answer(&other, now), None);
        assert!(pool.leases.is_empty());
        take(&mut pool, 5, now);
        pool.answer(&Request { server: Some(SERVER), ..request(RELEASE, 5) }, now);
        assert!(pool.leases.is_empty());
    }

    #[test]
    fn an_address_that_somebody_uses_is_left_alone() {
        let (mut pool, now) = (Pool::new(SERVER), Instant::now());
        let used = take(&mut pool, 5, now);
        let decline = Request { wanted: Some(used), server: Some(SERVER), ..request(DECLINE, 6) };
        pool.answer(&decline, now);
        assert_eq!(pool.leases[&used].client, [5; 6], "only its own client may say so");
        pool.answer(&Request { client: vec![5; 6], ..decline }, now);
        assert_ne!(take(&mut pool, 5, now), used);
    }
}

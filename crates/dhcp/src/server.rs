//! The servers for the networks at home. Each row of the table is a range of addresses on a
//! network, and a network can have several. It hears of all that on the bus, answers on the
//! ports of those networks only, and says who has which address.
//!
//! While there is no way to a provider, it does not call the gateway a router, so a
//! computer keeps the internet it has on another port. Leases are short then, so
//! that computers soon hear when there is one.

use crate::client::Got;
use crate::home6::{self, Home};
use crate::packet::{self, ACK, Answer, DECLINE, DISCOVER, NAK, OFFER, RELEASE, REQUEST, Request};
use crate::{Ear, Heard};
use dot1os_sdk::common::{Enabled, Networks};
use dot1os_sdk::{Bus, Def, Gather, Link, List, Mac, Next, Number, Object, Picture, Text, Values, object};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::io;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

/// How long an address is left alone that somebody else was found to be using.
const USED: Duration = Duration::from_secs(3600);
/// Without a way to a provider.
const LEASE_OFFLINE: Duration = Duration::from_secs(60);
/// How long an offer is kept for whoever asked.
const OFFERED: Duration = Duration::from_secs(30);

object! {
    /// A range of addresses on a network.
    pub config struct Range in "Device.DHCPv4.Server.Pool.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Interface: Link<Networks> = "",
        MinAddress: Option<Ipv4Addr> = "",
        MaxAddress: Option<Ipv4Addr> = "",
        LeaseTime: Number<60, 31_536_000> = "86400",
        /// Empty is the gateway itself, and the servers that the provider named.
        IPRouters: List<Ipv4Addr, 4> = "",
        DNSServers: List<Ipv4Addr, 4> = "",
        /// Domain name advertised via DHCP option 15 and served locally by DNS.
        DomainName: Text<64> = "lan",
    }
}
object! {
    pub status struct RangeState in "Device.DHCPv4.Server.Pool.{i}." { Status: Enabled }
}
object! {
    /// Somebody who has an address.
    pub status struct Holder in "Device.DHCPv4.Server.Pool.{i}.Client.{i}." by Chaddr { Chaddr: Mac }
}
object! {
    pub status struct Held in "Device.DHCPv4.Server.Pool.{i}.Client.{i}.IPv4Address.{i}." by IPAddress { IPAddress: Option<Ipv4Addr> }
}
object! {
    /// DHCPv4 options supplied by a client (Tag 12 = hostname encoded as hexBinary).
    pub status struct HeldOption in "Device.DHCPv4.Server.Pool.{i}.Client.{i}.Option.{i}." by Tag {
        Tag: Number<0, 255>,
        Value: Text<256>,
    }
}
object! {
    /// An address of the gateway on a network.
    pub view struct Own in "Device.IP.Interface.{i}.IPv4Address.{i}." {
        Enable: bool,
        IPAddress: Option<Ipv4Addr>,
        SubnetMask: Option<Ipv4Addr>,
    }
}
object! {
    pub view struct IpIface in "Device.IP.Interface.{i}." {
        Enable: bool,
        LowerLayers: Text<128>,
        Name: Text<16>,
    }
}
object! {
    pub view struct Firewall in "Device.Firewall." { Enable: bool }
}
object! {
    /// What a provider gave over PPP.
    pub view struct OverPpp in "Device.PPP.Interface.{i}.IPCP." {
        LocalIPAddress: Option<Ipv4Addr>,
        DNSServers: List<Ipv4Addr, 4>,
    }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    [
        Range::defs(),
        RangeState::defs(),
        Holder::defs(),
        Held::defs(),
        HeldOption::defs(),
        home6::defs(),
        dot1os_dns::defs(),
    ]
    .concat()
}

/// What came from home, for one of the two halves.
#[derive(PartialEq)]
enum From {
    Four(Heard),
    Six(home6::Heard),
    Dns,
}

pub fn run() -> io::Result<()> {
    let watched = [
        "Device.DHCPv4.",
        "Device.DHCPv6.",
        "Device.RouterAdvertisement.",
        "Device.DNS.",
        "Device.IP.",
        "Device.Routing.",
        "network.",
        "Device.Ethernet.",
        "Device.PPP.",
        "Device.Firewall.Enable",
    ];
    let mut bus = Bus::<From>::open(defs(), &watched, || {})?;
    let tell = bus.teller();
    let (four, six, dns_tell) = (tell.clone(), tell.clone(), tell);
    let (four, six) = (move |heard| four(From::Four(heard)), move |heard| six(From::Six(heard)));
    let mut servers = Servers::default();
    let mut home = Home::new();
    let dns = dot1os_dns::DnsServer::new(move || {
        dns_tell(From::Dns);
    });
    let mut dns = dns;
    let mut last_hosts = dot1os_dns::LocalHosts::default();
    loop {
        // Leases end without anybody saying so.
        let wait = home.due().map_or(Duration::MAX, |due| due.saturating_duration_since(Instant::now()));
        match bus.next(wait.min(Duration::from_secs(30)))? {
            Next::Changed => {
                let dns_on = dot1os_dns::relay_enabled(&bus.values);
                servers.follow(&bus.values, dns_on, &four);
                home.follow(&bus.values, dns_on, &six);
                let mut learned = servers.learned_dns.clone();
                learned.extend(
                    home.learned_dns()
                        .iter()
                        .copied()
                        .map(|ip| (std::net::IpAddr::V6(ip), dot1os_dns::ServerType::DHCPv6)),
                );
                let home_v4 = servers.home_v4();
                let mut v4_homes = servers.v4_homes();
                v4_homes.extend(app_v4_homes(&bus.values));
                dns.follow(&bus.values, &learned, &home_v4, home.home_prefixes(), &v4_homes, &home.v6_ports());
            }
            Next::Own(From::Four((port, bytes))) => servers.heard(&port, &bytes),
            Next::Own(From::Six(heard)) => home.heard(heard, &bus.values),
            Next::Own(From::Dns) | Next::Log { .. } | Next::Event { .. } => {}
            _ => {}
        }
        let now = Instant::now();
        home.time(now);
        let hosts = servers.local_hosts(now);
        if hosts != last_hosts {
            dns.set_hosts(hosts.clone());
            last_hosts = hosts;
        }
        let mut said = servers.state(now);
        home.say(&mut said);
        dns.say(&mut said);
        bus.show(said)?;
        for evt in dns.take_events() {
            bus.event("Device.DNS.Relay.X_ISPX-CO_Fault!", &evt)?;
        }
    }
}

/// What a row of the table asks for.
#[derive(Debug, Clone, PartialEq)]
struct Wanted {
    port: String,
    server: Ipv4Addr,
    mask: Ipv4Addr,
    first: Ipv4Addr,
    last: Ipv4Addr,
    lease: Duration,
}

/// Reads a row. `Err` says what is missing or wrong.
fn read(values: &Values, range: &Range) -> Result<Wanted, &'static str> {
    let network = range.Interface.0.as_deref().ok_or("it has no network")?;
    let port = range.Interface.port(values).ok_or("its network does not work")?;
    let (first, last) = range.MinAddress.zip(range.MaxAddress).ok_or("it has no range")?;
    // A network can have several addresses. The range is in one of them.
    let own = Own::inside(values, network).into_iter().filter(|(_, own)| own.Enable);
    let (server, mask) = own
        .filter_map(|(_, own)| own.IPAddress.zip(own.SubnetMask))
        .find(|(server, mask)| server & mask == first & mask)
        .ok_or("its range is not in its network")?;
    let lease = Duration::from_secs(range.LeaseTime.0.unsigned_abs());
    Ok(Wanted { port, server, mask, first, last, lease })
}

#[derive(Default)]
struct Servers {
    ears: BTreeMap<String, Ear>,
    /// By the number of the row, so that they are asked in that order.
    pools: BTreeMap<(usize, String), Pool>,
    state: BTreeMap<String, Enabled>,
    learned_dns: Vec<(std::net::IpAddr, dot1os_dns::ServerType)>,
}

impl Servers {
    /// Makes the servers as the rows say. A range that did not change keeps its leases.
    fn follow(&mut self, values: &Values, dns_relay: bool, tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static)) {
        let leases = Got::all(values)
            .into_iter()
            .map(|(_, got)| (got.IPAddress, got.DNSServers.0, dot1os_dns::ServerType::DHCPv4));
        let lines = OverPpp::all(values)
            .into_iter()
            .map(|(_, got)| (got.LocalIPAddress, got.DNSServers.0, dot1os_dns::ServerType::IPCP));
        let bound = leases.chain(lines).filter(|(address, ..)| address.is_some()).collect::<Vec<_>>();
        let online = !bound.is_empty() && Firewall::read(values, "Device.Firewall.").Enable;
        self.learned_dns = bound
            .iter()
            .flat_map(|(_, dns, kind)| dns.iter().copied().map(move |ip| (std::net::IpAddr::V4(ip), *kind)))
            .collect();
        let mut theirs = bound.into_iter().flat_map(|(_, dns, _)| dns).collect::<Vec<_>>();
        theirs.dedup();
        theirs.truncate(4);

        let mut old = std::mem::take(&mut self.pools);
        self.state.clear();
        for (row, range) in Range::all(values) {
            let wanted = range.Enable.then(|| read(values, &range));
            let kept = old.remove(&(row.len(), row.clone()));
            let pool = match wanted {
                None => Ok(None),
                Some(Err(why)) => Err(why),
                Some(Ok(wanted)) => match kept.filter(|pool| pool.wanted == wanted) {
                    Some(pool) => Ok(Some(pool)),
                    None => Pool::new(wanted).map(Some),
                },
            };
            if let Err(why) = &pool {
                eprintln!("dhcp-server: {}: {why}", row.trim_end_matches('.'));
            }
            self.state.insert(row.clone(), Enabled::of(range.Enable, pool.is_ok()));
            if let Ok(Some(mut pool)) = pool {
                let (routers, dns) = (range.IPRouters.0, range.DNSServers.0);
                let domain = dot1os_dns::clean_domain(&range.DomainName.0);
                pool.domain = domain.clone();
                pool.online = online.then(|| Way {
                    routers: if routers.is_empty() { vec![pool.wanted.server] } else { routers },
                    dns: if !dns.is_empty() {
                        dns
                    } else if dns_relay {
                        vec![pool.wanted.server]
                    } else {
                        theirs.clone()
                    },
                    domain: (!domain.is_empty()).then_some(domain),
                });
                self.pools.insert((row.len(), row), pool);
            }
        }
        let ports = self.pools.values().map(|pool| pool.wanted.port.clone()).gather::<std::collections::BTreeSet<_>>();
        self.ears.retain(|port, _| ports.contains(port));
        for port in ports {
            let (of, tell) = (port.clone(), tell.clone());
            let Entry::Vacant(place) = self.ears.entry(port) else { continue };
            match Ear::open(&of.clone(), 67, move |bytes, _| tell((of.clone(), bytes))) {
                Ok(ear) => drop(place.insert(ear)),
                Err(error) => eprintln!("dhcp-server: {}: {error}", place.key()),
            }
        }
    }

    fn heard(&mut self, port: &str, bytes: &[u8]) {
        let Some(request) = packet::read_request(bytes) else { return };
        let now = Instant::now();
        let mut pools = self.pools.values_mut().filter(|pool| pool.wanted.port == port).collect::<Vec<_>>();
        // The range that holds the address in question answers, and otherwise the first one
        // that has something to give.
        let about = Some(request.holding).filter(|address| !address.is_unspecified()).or(request.wanted);
        pools.sort_by_key(|pool| !about.is_some_and(|address| pool.holds(address)));
        let answer = pools.into_iter().find_map(|pool| pool.answer(&request, now));
        let (Some(answer), Some(ear)) = (answer, self.ears.get(port)) else { return };
        // One without an address can only hear a broadcast.
        let to =
            if answer.kind == NAK || request.holding.is_unspecified() { Ipv4Addr::BROADCAST } else { request.holding };
        if let Err(error) = ear.socket.send_to(&packet::write_answer(&request, &answer), (to, 68)) {
            eprintln!("dhcp-server: {port}: cannot send: {error}");
        }
    }

    fn v4_homes(&self) -> Vec<(String, Ipv4Addr)> {
        self.pools.values().map(|pool| (pool.wanted.port.clone(), pool.wanted.server)).collect()
    }

    fn home_v4(&self) -> Vec<(Ipv4Addr, u8)> {
        self.pools.values().map(|pool| (pool.wanted.server, u32::from(pool.wanted.mask).leading_ones() as u8)).collect()
    }

    fn local_hosts(&self, now: Instant) -> dot1os_dns::LocalHosts {
        let mut hosts = dot1os_dns::LocalHosts::default();
        for pool in self.pools.values() {
            if pool.domain.is_empty() {
                continue;
            }
            hosts.add_domain(&pool.domain);
            for (address, lease) in pool.leases.iter().filter(|(_, lease)| lease.taken && lease.until > now) {
                if let Some(name) = &lease.hostname {
                    hosts.insert(&pool.domain, name, std::net::IpAddr::V4(*address));
                }
            }
        }
        hosts
    }

    /// The state of each row, and who has an address of it.
    fn state(&self, now: Instant) -> Picture {
        let mut picture = Picture::default();
        self.state.iter().for_each(|(row, state)| picture.say(row, &RangeState { Status: *state }));
        for ((_, row), pool) in &self.pools {
            for (address, lease) in pool.leases.iter().filter(|(_, lease)| lease.taken && lease.until > now) {
                // The row of a client is the place of its address in the range, which does not change.
                let place = u32::from(*address) - u32::from(pool.wanted.first) + 1;
                picture.say(&format!("{row}Client.{place}."), &Holder { Chaddr: Mac(lease.mac) });
                let held = Held { IPAddress: Some(*address) };
                picture.say(&format!("{row}Client.{place}.IPv4Address.1."), &held);
                if let Some(name) = &lease.hostname
                    && !name.is_empty()
                {
                    let hex: String = name.bytes().map(|b| format!("{b:02x}")).collect();
                    let opt = HeldOption { Tag: Number(12), Value: hex.as_str().into() };
                    picture.say(&format!("{row}Client.{place}.Option.1."), &opt);
                }
            }
        }
        picture
    }
}

fn app_v4_homes(values: &Values) -> Vec<(String, Ipv4Addr)> {
    let mut out = Vec::new();
    for (row, iface) in IpIface::all(values) {
        if !iface.Enable
            || iface.Name.is_empty()
            || !iface.LowerLayers.0.starts_with("Device.SoftwareModules.ExecutionUnit.")
        {
            continue;
        }
        for (_, own) in Own::inside(values, &row).into_iter().filter(|(_, o)| o.Enable) {
            if let Some(ip) = own.IPAddress {
                out.push((iface.Name.0.clone(), ip));
            }
        }
    }
    out
}

/// What a computer is told about the way to the rest of the world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Way {
    pub routers: Vec<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
    pub domain: Option<String>,
}

struct Lease {
    /// Who has it. Empty when somebody else was found to be using the address.
    client: Vec<u8>,
    mac: [u8; 6],
    until: Instant,
    /// It was taken, and not only offered.
    taken: bool,
    hostname: Option<String>,
}

/// A range of addresses, and who has them. They are not saved: after a restart a client
/// that asks for the address it had is given it.
struct Pool {
    wanted: Wanted,
    domain: String,
    leases: BTreeMap<Ipv4Addr, Lease>,
    /// While there is a way to a provider.
    online: Option<Way>,
}

impl Pool {
    fn new(wanted: Wanted) -> Result<Pool, &'static str> {
        let Wanted { server, mask, first, last, .. } = wanted;
        // Neither the first address of a network nor its last is anybody's.
        let inside = |address: Ipv4Addr| {
            let host = u32::from(address) & !u32::from(mask);
            address & mask == server & mask && host != 0 && host != !u32::from(mask)
        };
        if first > last || !inside(first) || !inside(last) || (first..=last).contains(&server) {
            return Err("its range does not fit in its network, or holds the gateway");
        }
        Ok(Pool { wanted, domain: "lan".into(), leases: BTreeMap::new(), online: None })
    }

    fn holds(&self, address: Ipv4Addr) -> bool {
        (self.wanted.first..=self.wanted.last).contains(&address)
    }

    /// Whether this client may have this address.
    fn free(&self, address: Ipv4Addr, client: &[u8], now: Instant) -> bool {
        self.holds(address)
            && self.leases.get(&address).is_none_or(|lease| lease.client == client || lease.until <= now)
    }

    fn answer(&mut self, request: &Request, now: Instant) -> Option<Answer> {
        let client = request.client.as_slice();
        let lease = if self.online.is_some() { self.wanted.lease } else { LEASE_OFFLINE };
        let (server, mask, online) = (self.wanted.server, self.wanted.mask, self.online.clone());
        let answer =
            |kind, address| Some(Answer { kind, address, server, mask, seconds: lease.as_secs() as u32, online });
        let ours = request.server == Some(self.wanted.server);
        match request.kind {
            DISCOVER => {
                let address = self.choose(request, now)?;
                let held = self.leases.get(&address).filter(|lease| lease.client == client).map(|lease| lease.until);
                let until = held.unwrap_or(now).max(now + OFFERED);
                let taken = self.leases.get(&address).is_some_and(|lease| lease.client == client && lease.taken);
                let answer = answer(OFFER, address);
                let hostname = request.hostname.clone().or_else(|| {
                    self.leases.get(&address).filter(|l| l.client == client).and_then(|l| l.hostname.clone())
                });
                self.leases.insert(address, Lease { client: client.into(), mac: request.mac, until, taken, hostname });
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
                let hostname = request
                    .hostname
                    .clone()
                    .or_else(|| self.leases.values().find(|l| l.client == client).and_then(|l| l.hostname.clone()));
                self.leases.retain(|_, lease| lease.client != client);
                self.leases.insert(
                    address,
                    Lease { client: client.into(), mac: request.mac, until: now + lease, taken: true, hostname },
                );
                answer
            }
            DECLINE if ours => {
                let lease = self.leases.get_mut(&request.wanted?).filter(|lease| lease.client == client)?;
                *lease = Lease { client: Vec::new(), mac: [0; 6], until: now + USED, taken: false, hostname: None };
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
        let (first, count) =
            (u32::from(self.wanted.first), u32::from(self.wanted.last) - u32::from(self.wanted.first) + 1);
        let any = (0..count).map(|step| Ipv4Addr::from(first + (start % count + step) % count));
        had.into_iter().chain(request.wanted).chain(any).find(|address| self.free(*address, client, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POOLS: &str = "Device.DHCPv4.Server.Pool.";
    const SERVER: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);
    const LEASE: Duration = Duration::from_secs(3600);

    fn pool() -> Pool {
        let mask = Ipv4Addr::new(255, 255, 255, 0);
        Pool::new(Wanted { port: "br1".into(), server: SERVER, mask, first: at(100), last: at(249), lease: LEASE })
            .unwrap()
    }

    /// Two networks. The first one has two ranges, and the second one is a guest network.
    fn values() -> Values {
        let mut values = Values::new();
        let mut put = |path: &str, value: &str| values.insert(format!("Device.{path}"), value.into());
        for (row, name, address, mask) in
            [(1, "br1", "192.168.1.1", "255.255.255.0"), (2, "vlan2", "10.20.0.1", "255.255.252.0")]
        {
            put(&format!("IP.Interface.{row}.Name"), name);
            put(&format!("IP.Interface.{row}.IPv4Address.1.Enable"), "true");
            put(&format!("IP.Interface.{row}.IPv4Address.1.IPAddress"), address);
            put(&format!("IP.Interface.{row}.IPv4Address.1.SubnetMask"), mask);
        }
        for (row, of, first, last, lease) in [
            (1, 1, "192.168.1.100", "192.168.1.101", "3600"),
            (2, 1, "192.168.1.200", "192.168.1.200", "600"),
            (3, 2, "10.20.1.0", "10.20.3.254", "120"),
        ] {
            put(&format!("DHCPv4.Server.Pool.{row}.Enable"), "true");
            put(&format!("DHCPv4.Server.Pool.{row}.Interface"), &format!("Device.IP.Interface.{of}"));
            put(&format!("DHCPv4.Server.Pool.{row}.MinAddress"), first);
            put(&format!("DHCPv4.Server.Pool.{row}.MaxAddress"), last);
            put(&format!("DHCPv4.Server.Pool.{row}.LeaseTime"), lease);
        }
        put("DHCPv4.Server.Pool.3.DNSServers", "198.51.100.7");
        put("DHCPv4.Client.1.IPAddress", "192.0.2.9");
        put("DHCPv4.Client.1.DNSServers", "192.0.2.2,192.0.2.3");
        put("Firewall.Enable", "true");
        values
    }

    #[test]
    fn each_network_has_its_own_ranges() {
        let mut servers = Servers::default();
        let events = |_: Heard| true;
        let mut values = values();
        servers.follow(&values, true, &events);
        let pools = servers.pools.values().collect::<Vec<_>>();
        assert_eq!(pools.iter().map(|pool| pool.wanted.port.as_str()).collect::<Vec<_>>(), ["br1", "br1", "vlan2"]);
        assert_eq!(pools[2].online.as_ref().unwrap().dns, [Ipv4Addr::new(198, 51, 100, 7)], "its own");
        assert_eq!(
            pools[0].online.as_ref().unwrap().dns,
            [Ipv4Addr::new(192, 168, 1, 1)],
            "the gateway when relay is on"
        );
        assert_eq!(pools[2].online.as_ref().unwrap().routers, [Ipv4Addr::new(10, 20, 0, 1)]);

        servers.follow(&values, false, &events);
        let pools = servers.pools.values().collect::<Vec<_>>();
        assert_eq!(pools[0].online.as_ref().unwrap().dns.len(), 2, "those of the provider when relay is off");
        servers.follow(&values, true, &events);

        // Four computers in two ranges of one network that hold three.
        for client in 1..=4 {
            for kind in [DISCOVER, REQUEST] {
                let offered = servers.pools.values().find_map(|pool| {
                    pool.leases.iter().find(|(_, lease)| lease.client == [client; 6]).map(|(address, _)| *address)
                });
                let request = Request { wanted: offered, server: offered.map(|_| SERVER), ..request(kind, client) };
                servers.heard("br1", &packet::write_request(&request));
            }
        }
        let state = servers.state(Instant::now());
        let has = |path: &str| state.get(&format!("{POOLS}{path}"));
        assert_eq!(has("2.Client.1.IPv4Address.1.IPAddress"), Some("192.168.1.200"));
        assert_eq!(
            state.len(),
            3 + 3 * 2,
            "three ranges, and three who have an address. Nobody is on the other network"
        );
        assert_eq!(servers.state(Instant::now() + LEASE).len(), 3, "leases end, and the ranges stay");

        // A change to one of them leaves the leases of the others.
        values.insert("Device.DHCPv4.Server.Pool.2.MaxAddress".into(), "192.168.1.201".into());
        values.insert("Device.DHCPv4.Server.Pool.3.MinAddress".into(), "10.30.0.1".into());
        servers.follow(&values, true, &events);
        assert_eq!(servers.pools.values().map(|pool| pool.leases.len()).collect::<Vec<_>>(), [2, 0]);
        assert_eq!(servers.state[&format!("{POOLS}3.")], Enabled::Error);
    }

    #[test]
    fn a_range_must_fit_in_the_network() {
        let (server, mask) = (Ipv4Addr::new(10, 20, 0, 1), Ipv4Addr::new(255, 255, 252, 0));
        let new = |first: &str, last: &str| {
            let (first, last) = (first.parse().unwrap(), last.parse().unwrap());
            Pool::new(Wanted { port: String::new(), server, mask, first, last, lease: LEASE })
        };
        let mut pool = new("10.20.1.0", "10.20.3.254").unwrap();
        assert_eq!(pool.answer(&request(DISCOVER, 5), Instant::now()).unwrap().mask, mask);
        for (first, last) in [
            ("10.20.1.9", "10.20.1.8"),
            ("10.20.0.0", "10.20.0.9"),
            ("10.20.0.1", "10.20.0.9"),
            ("10.20.3.9", "10.20.4.9"),
            ("10.20.3.9", "10.20.3.255"),
        ] {
            assert!(new(first, last).is_err(), "{first} to {last}");
        }
    }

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
            hostname: None,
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
        let (mut pool, now) = (pool(), Instant::now());
        let given =
            (0..150).map(|client| take(&mut pool, client as u8, now)).collect::<std::collections::BTreeSet<_>>();
        assert_eq!((given.len(), given.first(), given.last()), (150, Some(&at(100)), Some(&at(249))));
        assert_eq!(pool.answer(&request(DISCOVER, 200), now), None);
        assert!(pool.answer(&request(DISCOVER, 200), now + LEASE).is_some(), "a lease ends");
    }

    #[test]
    fn it_is_a_router_only_with_a_way_out() {
        let mut values = values();
        let mut servers = Servers::default();
        let events = |_: Heard| true;
        for (path, without) in [("Device.DHCPv4.Client.1.IPAddress", ""), ("Device.Firewall.Enable", "false")] {
            let with = values.insert(path.into(), without.into()).unwrap();
            servers.follow(&values, true, &events);
            let offer =
                servers.pools.values_mut().next().unwrap().answer(&request(DISCOVER, 5), Instant::now()).unwrap();
            assert_eq!((offer.seconds, offer.online), (60, None), "ask again soon");
            values.insert(path.into(), with);
        }
        servers.follow(&values, true, &events);
        let offer = servers.pools.values_mut().next().unwrap().answer(&request(DISCOVER, 5), Instant::now()).unwrap();
        assert_eq!((offer.seconds, offer.online.unwrap().routers), (3600, vec![SERVER]));
    }

    #[test]
    fn a_client_keeps_its_address_when_the_server_forgets() {
        let now = Instant::now();
        let address = take(&mut pool(), 5, now);
        let mut pool = pool();
        let renew = Request { holding: address, ..request(REQUEST, 5) };
        assert_eq!(pool.answer(&renew, now).map(|answer| (answer.kind, answer.address)), Some((ACK, address)));
        let other = Request { wanted: Some(address), ..request(DISCOVER, 6) };
        assert_ne!(pool.answer(&other, now).unwrap().address, address, "and nobody else gets it");
    }

    #[test]
    fn an_address_that_is_not_ours_to_give_is_refused() {
        let (mut pool, now) = (pool(), Instant::now());
        let taken = take(&mut pool, 5, now);
        for address in [SERVER, at(99), at(250), Ipv4Addr::new(10, 0, 0, 100), taken] {
            let ask = Request { wanted: Some(address), ..request(REQUEST, 6) };
            assert_eq!(pool.answer(&ask, now).unwrap().kind, NAK, "{address}");
        }
    }

    #[test]
    fn a_client_that_goes_elsewhere_frees_its_address() {
        let (mut pool, now) = (pool(), Instant::now());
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
        let (mut pool, now) = (pool(), Instant::now());
        let used = take(&mut pool, 5, now);
        let decline = Request { wanted: Some(used), server: Some(SERVER), ..request(DECLINE, 6) };
        pool.answer(&decline, now);
        assert_eq!(pool.leases[&used].client, [5; 6], "only its own client may say so");
        pool.answer(&Request { client: vec![5; 6], ..decline }, now);
        assert_ne!(take(&mut pool, 5, now), used);
    }

    #[test]
    fn publishes_dhcp_option_12_hostname_as_hex() {
        let now = Instant::now();
        let mut pool = pool();
        let req = Request { hostname: Some("phone-btm".into()), ..request(DISCOVER, 7) };
        let offer = pool.answer(&req, now).unwrap();
        let accept = Request { kind: REQUEST, wanted: Some(offer.address), server: Some(SERVER), ..req };
        assert_eq!(pool.answer(&accept, now).unwrap().kind, ACK);
        let mut servers = Servers::default();
        servers.pools.insert((1, "Device.DHCPv4.Server.Pool.1.".into()), pool);
        let pic = servers.state(now);
        let place = u32::from(offer.address) - u32::from(at(100)) + 1;
        assert_eq!(pic.get(&format!("Device.DHCPv4.Server.Pool.1.Client.{place}.Option.1.Tag")), Some("12"));
        assert_eq!(
            pic.get(&format!("Device.DHCPv4.Server.Pool.1.Client.{place}.Option.1.Value")),
            Some("70686f6e652d62746d")
        );
    }
}

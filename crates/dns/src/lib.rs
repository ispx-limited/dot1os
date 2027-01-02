//! DNS relay for the networks at home.
//!
//! It runs inside `dhcp-server` with no right to change the network. It answers
//! local DHCP option 12 hostnames under each pool's domain (default `.lan`),
//! caches upstream answers in memory within fixed bounds, filters DNS rebinding
//! responses, fails over across multiple upstream servers, and speaks both UDP
//! and TCP over IPv4 and IPv6 on home interfaces only.

mod cache;
mod objects;
mod rebind;
mod upstream;
mod wire;

use cache::{CacheKey, DnsCache};
pub use objects::{
    Client, ClientServer, ClientState, Forwarding, ForwardingState, RebindProtection, Relay, RelayState, ServerType,
    defs,
};
use rebind::RebindPolicy;
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use upstream::{Upstream, UpstreamEvent};
#[cfg(fuzzing)]
pub use wire::fuzz;

const DNS_PORT: u16 = 53;
const MAX_INFLIGHT_UDP: usize = 32;
const MAX_INFLIGHT_TCP: usize = 32;
const TCP_CLIENT_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_POLL: Duration = Duration::from_millis(250);

/// Local DNS records populated from active DHCP leases.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalHosts {
    domains: Vec<String>,
    /// `(domain_lower, host_lower, ip)`.
    records: Vec<(String, String, IpAddr)>,
}

impl LocalHosts {
    pub fn add_domain(&mut self, domain: &str) {
        let domain = clean_domain(domain);
        if !domain.is_empty() && !self.domains.contains(&domain) {
            self.domains.push(domain);
        }
    }

    pub fn insert(&mut self, domain: &str, host: &str, ip: IpAddr) {
        let domain = clean_domain(domain);
        let host = host.trim().to_ascii_lowercase();
        if domain.is_empty() || host.is_empty() {
            return;
        }
        if !self.domains.contains(&domain) {
            self.domains.push(domain.clone());
        }
        let rec = (domain, host, ip);
        if !self.records.contains(&rec) {
            self.records.push(rec);
        }
    }

    fn match_domain<'a>(&'a self, qname_lower: &'a str) -> Option<(&'a str, &'a str)> {
        let name = qname_lower.trim_end_matches('.');
        for domain in &self.domains {
            if name == domain {
                return Some((domain.as_str(), ""));
            }
            if let Some(prefix) = name.strip_suffix(domain.as_str())
                && let Some(host) = prefix.strip_suffix('.')
            {
                return Some((domain.as_str(), host));
            }
        }
        None
    }

    fn lookup(&self, domain: &str, host: &str) -> Vec<IpAddr> {
        self.records.iter().filter(|(d, h, _)| d == domain && h == host).map(|(_, _, ip)| *ip).collect()
    }

    fn lookup_reverse(&self, ip: IpAddr) -> Option<String> {
        self.records.iter().find(|(_, _, rec_ip)| *rec_ip == ip).map(|(d, h, _)| format!("{h}.{d}"))
    }
}

/// Normalizes a domain name to lowercase without leading or trailing dots.
pub fn clean_domain(domain: &str) -> String {
    domain
        .trim()
        .trim_matches('.')
        .to_ascii_lowercase()
        .split('.')
        .filter(|label| {
            !label.is_empty() && label.len() <= 63 && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// Returns whether `Device.DNS.Relay.Enable` is on (defaults to true when unset).
pub fn relay_enabled(values: &dot1os_sdk::Values) -> bool {
    use dot1os_sdk::Object;
    Relay::read(values, "Device.DNS.Relay.").Enable
}

/// Shared state read by listener and worker threads.
struct Shared {
    hosts: Mutex<LocalHosts>,
    cache: Mutex<DnsCache>,
    rebind: Mutex<RebindPolicy>,
    upstreams: Arc<Mutex<Vec<Upstream>>>,
    faults: Mutex<dot1os_sdk::FaultLog>,
    query_count: AtomicU32,
    cache_hits: AtomicU32,
    cache_misses: AtomicU32,
    timeout_count: AtomicU32,
    upstream_failure_count: AtomicU32,
    rebind_blocked_count: AtomicU32,
    dropped_count: AtomicU32,
    inflight_udp: AtomicUsize,
    inflight_tcp: AtomicUsize,
    notify: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn record_fault(&self, severity: dot1os_sdk::Severity, code: &str, detail: &str) {
        self.faults.lock().unwrap_or_else(|e| e.into_inner()).record(severity, code, detail);
        (self.notify)();
    }

    fn record_upstream_event(&self, event: UpstreamEvent) {
        match event {
            UpstreamEvent::Timeout(ip) => {
                self.timeout_count.fetch_add(1, Ordering::Relaxed);
                self.upstream_failure_count.fetch_add(1, Ordering::Relaxed);
                self.record_fault(dot1os_sdk::Severity::Warning, "UpstreamTimeout", &ip.to_string());
            }
            UpstreamEvent::Error(ip, kind) => {
                self.upstream_failure_count.fetch_add(1, Ordering::Relaxed);
                self.record_fault(dot1os_sdk::Severity::Warning, "UpstreamError", &format!("{ip} {kind}"));
            }
            UpstreamEvent::Recovered(ip) => {
                self.record_fault(dot1os_sdk::Severity::Info, "UpstreamRecovered", &ip.to_string());
            }
            UpstreamEvent::AllFailed => {
                self.record_fault(dot1os_sdk::Severity::Error, "AllUpstreamsFailed", "all upstream DNS servers failed");
            }
        }
    }
}

struct InflightGuard<'a>(&'a AtomicUsize);
impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Shared {
    fn handle_query(&self, query: &[u8], via_tcp: bool) -> Option<Vec<u8>> {
        if let Ok(done) = self.try_answer_fast(query, via_tcp) {
            return done;
        }
        let header = wire::parse_header(query)?;
        let opt = wire::parse_opt(query, &header);
        let has_opt = opt.is_some();
        let max_udp = opt.map_or(wire::MIN_UDP_PAYLOAD, |o| o.udp_size);
        let cache_info = if header.opcode() == 0 && header.qdcount == 1 {
            wire::parse_question(query, &header).map(|q| {
                let key = CacheKey {
                    qname_lower: q.name_lower.clone(),
                    qtype: q.qtype,
                    qclass: q.qclass,
                    cd: header.cd(),
                    do_bit: opt.is_some_and(|o| o.do_bit),
                };
                (key, q.name_lower)
            })
        } else {
            None
        };
        let cache_ref = cache_info.as_ref().map(|(k, n)| (k.clone(), n.as_str()));
        Some(self.forward_and_finish(query, via_tcp, header.id, header.rd(), max_udp, has_opt, cache_ref))
    }

    fn answer_local(&self, query: &[u8], question: &wire::Question, has_opt: bool) -> Option<Vec<u8>> {
        let hosts = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let (domain, host) = hosts.match_domain(&question.name_lower)?;
        if question.qclass != wire::CLASS_IN || host.is_empty() {
            return Some(wire::build_response(query, wire::RCODE_NXDOMAIN, true, has_opt, &[]));
        }
        let ips = hosts.lookup(domain, host);
        if ips.is_empty() {
            return Some(wire::build_response(query, wire::RCODE_NXDOMAIN, true, has_opt, &[]));
        }
        if matches!(question.qtype, wire::TYPE_A | wire::TYPE_AAAA) {
            Some(wire::build_ip_response(query, question.qtype, &ips, has_opt))
        } else {
            Some(wire::build_response(query, wire::RCODE_NOERROR, true, has_opt, &[]))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn forward_and_finish(
        &self,
        query: &[u8],
        via_tcp: bool,
        client_id: u16,
        client_rd: bool,
        max_udp: usize,
        has_opt: bool,
        cache_info: Option<(CacheKey, &str)>,
    ) -> Vec<u8> {
        let Some(raw) = upstream::forward(&self.upstreams, query, via_tcp, &|ev| self.record_upstream_event(ev)) else {
            return wire::build_response(query, wire::RCODE_SERVFAIL, false, has_opt, &[]);
        };
        let filtered = if let Some((key, qname)) = cache_info {
            let policy = self.rebind.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let filtered = rebind::filter_response(&raw, qname, &policy);
            if filtered != raw {
                self.rebind_blocked_count.fetch_add(1, Ordering::Relaxed);
                self.record_fault(dot1os_sdk::Severity::Warning, "RebindBlocked", "private address stripped");
            }
            if let Some(hdr) = wire::parse_header(&filtered) {
                let ttl = wire::extract_ttl(&filtered, &hdr);
                if ttl > 0 {
                    self.cache.lock().unwrap_or_else(|e| e.into_inner()).insert(
                        key,
                        filtered.clone(),
                        ttl,
                        Instant::now(),
                    );
                }
            }
            filtered
        } else {
            raw
        };
        let rewritten = wire::rewrite_for_client(&filtered, client_id, client_rd, 0);
        if via_tcp { rewritten } else { wire::truncate_for_udp(&rewritten, max_udp, has_opt) }
    }

    /// Fast inline path for local answers, cache hits, and drops. Returns `Err(())` on cache miss.
    fn try_answer_fast(&self, query: &[u8], via_tcp: bool) -> Result<Option<Vec<u8>>, ()> {
        let Some(header) = wire::parse_header(query) else {
            self.dropped_count.fetch_add(1, Ordering::Relaxed);
            self.record_fault(dot1os_sdk::Severity::Warning, "PacketDropped", "malformed DNS header");
            return Ok(None);
        };
        // Silently drop unsolicited responses so we never amplify or answer spoofed replies.
        if header.qr() {
            self.dropped_count.fetch_add(1, Ordering::Relaxed);
            self.record_fault(dot1os_sdk::Severity::Warning, "PacketDropped", "unsolicited DNS response");
            return Ok(None);
        }
        self.query_count.fetch_add(1, Ordering::Relaxed);
        if header.opcode() == 0 && header.qdcount == 1 {
            let opt = wire::parse_opt(query, &header);
            let has_opt = opt.is_some();
            let max_udp = opt.map_or(wire::MIN_UDP_PAYLOAD, |o| o.udp_size);
            let finish = |resp: Vec<u8>| {
                if via_tcp { resp } else { wire::truncate_for_udp(&resp, max_udp, has_opt) }
            };
            let Some(question) = wire::parse_question(query, &header) else {
                return Ok(Some(wire::build_response(query, wire::RCODE_FORMERR, false, has_opt, &[])));
            };
            // Local DHCP domains never leak upstream.
            if let Some(local) = self.answer_local(query, &question, has_opt) {
                return Ok(Some(finish(local)));
            }
            if question.qtype == wire::TYPE_PTR
                && question.qclass == wire::CLASS_IN
                && let Some(ip) = wire::parse_reverse_name(&question.name_lower)
                && let Some(fqdn) = self.hosts.lock().unwrap_or_else(|e| e.into_inner()).lookup_reverse(ip)
            {
                return Ok(Some(finish(wire::build_ptr_response(query, &fqdn, has_opt))));
            }
            let key = CacheKey {
                qname_lower: question.name_lower,
                qtype: question.qtype,
                qclass: question.qclass,
                cd: header.cd(),
                do_bit: opt.is_some_and(|o| o.do_bit),
            };
            if let Some((cached, elapsed)) =
                self.cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key, Instant::now())
            {
                self.cache_hits.fetch_add(1, Ordering::Relaxed);
                return Ok(Some(finish(wire::rewrite_for_client(&cached, header.id, header.rd(), elapsed))));
            }
            self.cache_misses.fetch_add(1, Ordering::Relaxed);
        }
        Err(())
    }
}

struct ListenerPair {
    stop: Arc<AtomicBool>,
    #[cfg(test)]
    udp_addr: SocketAddr,
    #[cfg(test)]
    tcp_addr: SocketAddr,
}

impl Drop for ListenerPair {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn spawn_listener_pair(
    udp: UdpSocket,
    tcp: TcpListener,
    shared: Arc<Shared>,
    label: String,
) -> io::Result<ListenerPair> {
    #[cfg(test)]
    let udp_addr = udp.local_addr()?;
    #[cfg(test)]
    let tcp_addr = tcp.local_addr()?;
    udp.set_read_timeout(Some(ACCEPT_POLL))?;
    tcp.set_nonblocking(true)?;
    let stop = Arc::new(AtomicBool::new(false));

    let (udp_stop, udp_shared, udp_label) = (stop.clone(), shared.clone(), label.clone());
    thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while !udp_stop.load(Ordering::Relaxed) {
            match udp.recv_from(&mut buf) {
                Ok((n, peer)) => {
                    let pkt = &buf[..n];
                    match udp_shared.try_answer_fast(pkt, false) {
                        Ok(Some(resp)) => {
                            let _ = udp.send_to(&resp, peer);
                        }
                        Ok(None) => {}
                        Err(()) => {
                            let query = pkt.to_vec();
                            let cur = udp_shared.inflight_udp.fetch_add(1, Ordering::Relaxed);
                            if cur >= MAX_INFLIGHT_UDP {
                                udp_shared.inflight_udp.fetch_sub(1, Ordering::Relaxed);
                                udp_shared.dropped_count.fetch_add(1, Ordering::Relaxed);
                                udp_shared.record_fault(
                                    dot1os_sdk::Severity::Warning,
                                    "PacketDropped",
                                    "UDP inflight limit exceeded",
                                );
                                continue;
                            }
                            let worker_shared = udp_shared.clone();
                            let Ok(sock) = udp.try_clone() else {
                                udp_shared.inflight_udp.fetch_sub(1, Ordering::Relaxed);
                                continue;
                            };
                            thread::spawn(move || {
                                let _guard = InflightGuard(&worker_shared.inflight_udp);
                                if let Some(resp) = worker_shared.handle_query(&query, false) {
                                    let _ = sock.send_to(&resp, peer);
                                }
                            });
                        }
                    }
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                Err(e) => {
                    eprintln!("dns: {udp_label} udp: {e}");
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    });

    let tcp_stop = stop.clone();
    thread::spawn(move || {
        while !tcp_stop.load(Ordering::Relaxed) {
            match tcp.accept() {
                Ok((stream, _peer)) => {
                    let cur = shared.inflight_tcp.fetch_add(1, Ordering::Relaxed);
                    if cur >= MAX_INFLIGHT_TCP {
                        shared.inflight_tcp.fetch_sub(1, Ordering::Relaxed);
                        shared.dropped_count.fetch_add(1, Ordering::Relaxed);
                        shared.record_fault(
                            dot1os_sdk::Severity::Warning,
                            "PacketDropped",
                            "TCP inflight limit exceeded",
                        );
                        continue;
                    }
                    let worker_shared = shared.clone();
                    thread::spawn(move || {
                        let _guard = InflightGuard(&worker_shared.inflight_tcp);
                        handle_tcp_client(stream, &worker_shared);
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    eprintln!("dns: {label} tcp: {e}");
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    });

    Ok(ListenerPair {
        stop,
        #[cfg(test)]
        udp_addr,
        #[cfg(test)]
        tcp_addr,
    })
}

fn handle_tcp_client(mut stream: TcpStream, shared: &Shared) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(TCP_CLIENT_TIMEOUT));
    let _ = stream.set_write_timeout(Some(TCP_CLIENT_TIMEOUT));
    // RFC 7766: serve multiple sequential queries on one TCP connection.
    loop {
        let mut len_buf = [0u8; 2];
        if stream.read_exact(&mut len_buf).is_err() {
            return;
        }
        let msg_len = usize::from(u16::from_be_bytes(len_buf));
        if msg_len < wire::HEADER_LEN {
            return;
        }
        let mut query = vec![0u8; msg_len];
        if stream.read_exact(&mut query).is_err() {
            return;
        }
        let Some(resp) = shared.handle_query(&query, true) else {
            continue;
        };
        if resp.len() > u16::MAX as usize {
            return;
        }
        let out_len = (resp.len() as u16).to_be_bytes();
        if stream.write_all(&out_len).is_err() || stream.write_all(&resp).is_err() {
            return;
        }
    }
}

fn bind_home_v4(port: &str, ip: Ipv4Addr) -> io::Result<(UdpSocket, TcpListener)> {
    let addr: SocketAddr = SocketAddrV4::new(ip, DNS_PORT).into();
    let udp = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    udp.set_reuse_address(true)?;
    udp.bind_device(Some(port.as_bytes()))?;
    udp.bind(&addr.into())?;

    let tcp = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    tcp.set_reuse_address(true)?;
    tcp.bind_device(Some(port.as_bytes()))?;
    tcp.bind(&addr.into())?;
    tcp.listen(32)?;
    Ok((udp.into(), tcp.into()))
}

fn bind_home_v6(port: &str) -> io::Result<(UdpSocket, TcpListener)> {
    let addr: SocketAddr = SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, DNS_PORT, 0, 0).into();
    let udp = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    udp.set_only_v6(true)?;
    udp.set_reuse_address(true)?;
    udp.bind_device(Some(port.as_bytes()))?;
    udp.bind(&addr.into())?;

    let tcp = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    tcp.set_only_v6(true)?;
    tcp.set_reuse_address(true)?;
    tcp.bind_device(Some(port.as_bytes()))?;
    tcp.bind(&addr.into())?;
    tcp.listen(32)?;
    Ok((udp.into(), tcp.into()))
}

/// Manages TR-181 `Device.DNS.` state, home DNS listeners, cache, and upstream failover.
pub struct DnsServer {
    shared: Arc<Shared>,
    v4_listeners: Vec<((String, Ipv4Addr), ListenerPair)>,
    v6_listeners: Vec<(String, ListenerPair)>,
    relay_enabled: bool,
    client_enabled: bool,
    forwarding_state: Vec<(String, dot1os_sdk::common::Enabled, ServerType)>,
}

impl DnsServer {
    pub fn new(notify: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            shared: Arc::new(Shared {
                hosts: Mutex::new(LocalHosts::default()),
                cache: Mutex::new(DnsCache::default()),
                rebind: Mutex::new(RebindPolicy::default()),
                upstreams: Arc::new(Mutex::new(Vec::new())),
                faults: Mutex::new(dot1os_sdk::FaultLog::default()),
                query_count: AtomicU32::new(0),
                cache_hits: AtomicU32::new(0),
                cache_misses: AtomicU32::new(0),
                timeout_count: AtomicU32::new(0),
                upstream_failure_count: AtomicU32::new(0),
                rebind_blocked_count: AtomicU32::new(0),
                dropped_count: AtomicU32::new(0),
                inflight_udp: AtomicUsize::new(0),
                inflight_tcp: AtomicUsize::new(0),
                notify: Box::new(notify),
            }),
            v4_listeners: Vec::new(),
            v6_listeners: Vec::new(),
            relay_enabled: false,
            client_enabled: false,
            forwarding_state: Vec::new(),
        }
    }

    /// Reconciles `Device.DNS.` configuration, upstream list, rebind policy, and home listeners.
    pub fn follow(
        &mut self,
        values: &dot1os_sdk::Values,
        learned_upstreams: &[(IpAddr, ServerType)],
        home_v4: &[(Ipv4Addr, u8)],
        home_v6: &[(Ipv6Addr, u8)],
        v4_homes: &[(String, Ipv4Addr)],
        v6_ports: &BTreeSet<String>,
    ) {
        use dot1os_sdk::Object;
        use dot1os_sdk::common::Enabled;

        self.relay_enabled = relay_enabled(values);
        self.client_enabled = Client::read(values, "Device.DNS.Client.").Enable;

        // Gather static forwarders and learned WAN DNS servers.
        let mut new_upstreams = Vec::new();
        self.forwarding_state.clear();
        for (row, fwd) in Forwarding::all(values) {
            if !fwd.Enable {
                self.forwarding_state.push((row, Enabled::Disabled, ServerType::Static));
                continue;
            }
            let Ok(ip) = fwd.DNSServer.0.parse::<IpAddr>() else {
                self.forwarding_state.push((row, Enabled::Error, ServerType::Static));
                continue;
            };
            let port = fwd.Interface.port(values);
            if fwd.Interface.0.is_some() && port.is_none() {
                self.forwarding_state.push((row, Enabled::Error, ServerType::Static));
                continue;
            }
            push_unique(&mut new_upstreams, SocketAddr::new(ip, DNS_PORT), port, ServerType::Static);
            self.forwarding_state.push((row, Enabled::Enabled, ServerType::Static));
        }

        if self.client_enabled {
            for (ip, kind) in learned_upstreams {
                push_unique(&mut new_upstreams, SocketAddr::new(*ip, DNS_PORT), None, *kind);
            }
        }

        let mut rebind_policy = read_rebind_policy(values);
        rebind_policy.home_v4 = home_v4.to_vec();
        rebind_policy.home_v6 = home_v6.to_vec();

        let mut clear_cache = false;
        {
            let mut up = self.shared.upstreams.lock().unwrap_or_else(|e| e.into_inner());
            let old_keys = up.iter().map(|u| (u.addr, u.port.clone())).collect::<Vec<_>>();
            let new_keys = new_upstreams.iter().map(|u| (u.addr, u.port.clone())).collect::<Vec<_>>();
            if old_keys != new_keys {
                // Preserve health cooldown and counters for servers that stayed in the list.
                for u in &mut new_upstreams {
                    if let Some(prev) = up.iter().find(|p| p.addr == u.addr && p.port == u.port) {
                        u.failed_until = prev.failed_until;
                        u.timeout_count = prev.timeout_count;
                        u.failure_count = prev.failure_count;
                        u.last_error = prev.last_error.clone();
                    }
                }
                *up = new_upstreams;
                clear_cache = true;
            }
        }
        {
            let mut rp = self.shared.rebind.lock().unwrap_or_else(|e| e.into_inner());
            if *rp != rebind_policy {
                *rp = rebind_policy;
                clear_cache = true;
            }
        }
        if clear_cache {
            self.shared.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }

        if !self.relay_enabled {
            self.v4_listeners.clear();
            self.v6_listeners.clear();
            return;
        }

        let want_v4 = v4_homes.to_vec();
        self.v4_listeners.retain(|(k, _)| want_v4.contains(k));
        for (port, ip) in want_v4 {
            let key = (port.clone(), ip);
            if self.v4_listeners.iter().any(|(k, _)| k == &key) {
                continue;
            }
            match bind_home_v4(&port, ip)
                .and_then(|(u, t)| spawn_listener_pair(u, t, self.shared.clone(), format!("{port} {ip}")))
            {
                Ok(pair) => self.v4_listeners.push((key, pair)),
                Err(e) => eprintln!("dns: {port} {ip}: {e}"),
            }
        }

        self.v6_listeners.retain(|(k, _)| v6_ports.contains(k));
        for port in v6_ports {
            if self.v6_listeners.iter().any(|(k, _)| k == port) {
                continue;
            }
            match bind_home_v6(port)
                .and_then(|(u, t)| spawn_listener_pair(u, t, self.shared.clone(), format!("{port} v6")))
            {
                Ok(pair) => self.v6_listeners.push((port.clone(), pair)),
                Err(e) => eprintln!("dns: {port} v6: {e}"),
            }
        }
    }

    /// Replaces the local host table from active DHCP leases.
    pub fn set_hosts(&self, hosts: LocalHosts) {
        let mut guard = self.shared.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let domains_changed = guard.domains != hosts.domains;
        *guard = hosts;
        drop(guard);
        if domains_changed {
            self.shared.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
    }

    /// Drains newly recorded fault events to emit over the bus.
    pub fn take_events(&self) -> Vec<dot1os_sdk::FaultRecord> {
        self.shared.faults.lock().unwrap_or_else(|e| e.into_inner()).drain_events()
    }

    /// Publishes `Device.DNS.` status rows onto the bus picture.
    pub fn say(&self, picture: &mut dot1os_sdk::Picture) {
        use dot1os_sdk::common::Enabled;
        let has_listener = !self.v4_listeners.is_empty() || !self.v6_listeners.is_empty();
        picture.say(
            "Device.DNS.Relay.",
            &RelayState {
                Status: Enabled::of(self.relay_enabled, has_listener),
                TimeoutCount: self.shared.timeout_count.load(Ordering::Relaxed),
                RebindBlockedCount: self.shared.rebind_blocked_count.load(Ordering::Relaxed),
            },
        );
        picture.say(
            "Device.DNS.Relay.Stats.",
            &objects::RelayStats {
                TotalQueries: u64::from(self.shared.query_count.load(Ordering::Relaxed)),
                CacheHits: u64::from(self.shared.cache_hits.load(Ordering::Relaxed)),
                CacheMisses: u64::from(self.shared.cache_misses.load(Ordering::Relaxed)),
                AnswerRCodeSERVFAIL: u64::from(self.shared.upstream_failure_count.load(Ordering::Relaxed)),
                UnwantedQueries: u64::from(self.shared.dropped_count.load(Ordering::Relaxed)),
            },
        );
        for (row, status, kind) in &self.forwarding_state {
            picture.say(row, &ForwardingState { Status: *status, Type: *kind });
        }
        let now = Instant::now();
        let upstreams = self.shared.upstreams.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let any_healthy = upstreams.iter().any(|u| u.is_healthy(now));
        picture.say("Device.DNS.Client.", &ClientState { Status: Enabled::of(self.client_enabled, any_healthy) });
        for (idx, u) in upstreams.iter().enumerate() {
            let status = if u.is_healthy(now) { Enabled::Enabled } else { Enabled::Error };
            picture.say(
                &format!("Device.DNS.Client.Server.{}.", idx + 1),
                &ClientServer {
                    Enable: true,
                    Status: status,
                    DNSServer: u.addr.ip().to_string().into(),
                    Type: u.kind,
                    TimeoutCount: u.timeout_count,
                    FailureCount: u.failure_count,
                    LastError: u.last_error.as_str().into(),
                },
            );
        }
        self.shared.faults.lock().unwrap_or_else(|e| e.into_inner()).show("Device.DNS.Relay.X_ISPX-CO_Fault.", picture);
    }
}

fn push_unique(list: &mut Vec<Upstream>, addr: SocketAddr, port: Option<String>, kind: ServerType) {
    if !list.iter().any(|u| u.addr == addr && u.port == port) {
        list.push(Upstream::new(addr, port, kind));
    }
}

fn read_rebind_policy(values: &dot1os_sdk::Values) -> RebindPolicy {
    use dot1os_sdk::Object;
    let cfg = RebindProtection::read(values, "Device.DNS.RebindProtection.");
    let ip_exceptions = cfg.IPExceptions.0.iter().filter_map(|t| dot1os_net::prefix(&t.0)).collect();
    let domain_exceptions =
        cfg.DomainExceptions.0.iter().map(|t| clean_domain(&t.0)).filter(|s| !s.is_empty()).collect();
    RebindPolicy { enable: cfg.Enable, ip_exceptions, domain_exceptions, home_v4: Vec::new(), home_v6: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire::tests::make_query;
    use wire::{RCODE_NOERROR, RCODE_NXDOMAIN, TYPE_A, TYPE_AAAA, TYPE_PTR, build_response, parse_header, walk_rrs};

    fn bind_udp_and_tcp(bind: SocketAddr) -> (UdpSocket, TcpListener, SocketAddr) {
        bind_udp_and_tcp_with(bind, UdpSocket::bind)
    }

    fn bind_udp_and_tcp_with(
        bind: SocketAddr,
        mut bind_udp: impl FnMut(SocketAddr) -> io::Result<UdpSocket>,
    ) -> (UdpSocket, TcpListener, SocketAddr) {
        let attempts = if bind.port() == 0 { 64 } else { 1 };
        // Keep colliding UDP sockets bound so the kernel does not hand back the same port.
        let mut skipped = Vec::new();
        let mut last_err = None;
        for _ in 0..attempts {
            let udp = bind_udp(bind).unwrap();
            let actual = udp.local_addr().unwrap();
            match TcpListener::bind(actual) {
                Ok(tcp) => return (udp, tcp, actual),
                Err(err) if bind.port() == 0 && err.kind() == io::ErrorKind::AddrInUse => {
                    skipped.push(udp);
                    last_err = Some(err);
                }
                Err(err) => panic!("failed to bind TCP listener on {actual}: {err}"),
            }
        }
        panic!("failed to bind matching UDP and TCP ports for {bind} after {attempts} attempts: {last_err:?}");
    }

    struct TestServer {
        shared: Arc<Shared>,
        pair: ListenerPair,
    }

    impl TestServer {
        fn start(bind: SocketAddr, upstreams: Vec<SocketAddr>) -> Self {
            let (udp, tcp, _) = bind_udp_and_tcp(bind);
            let shared = Arc::new(Shared {
                hosts: Mutex::new(LocalHosts::default()),
                cache: Mutex::new(DnsCache::default()),
                rebind: Mutex::new(RebindPolicy::default()),
                upstreams: Arc::new(Mutex::new(
                    upstreams.into_iter().map(|addr| Upstream::new(addr, None, ServerType::Static)).collect(),
                )),
                faults: Mutex::new(dot1os_sdk::FaultLog::default()),
                query_count: AtomicU32::new(0),
                cache_hits: AtomicU32::new(0),
                cache_misses: AtomicU32::new(0),
                timeout_count: AtomicU32::new(0),
                upstream_failure_count: AtomicU32::new(0),
                rebind_blocked_count: AtomicU32::new(0),
                dropped_count: AtomicU32::new(0),
                inflight_udp: AtomicUsize::new(0),
                inflight_tcp: AtomicUsize::new(0),
                notify: Box::new(|| {}),
            });
            let pair = spawn_listener_pair(udp, tcp, shared.clone(), "test".into()).unwrap();
            Self { shared, pair }
        }

        fn set_hosts(&self, hosts: LocalHosts) {
            *self.shared.hosts.lock().unwrap() = hosts;
        }
    }

    struct MockUpstream {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        hits: Arc<AtomicUsize>,
    }

    impl Drop for MockUpstream {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    impl MockUpstream {
        fn start(bind: SocketAddr, respond: impl Fn(&[u8], bool) -> Option<Vec<u8>> + Send + Sync + 'static) -> Self {
            let (udp, tcp, addr) = bind_udp_and_tcp(bind);
            udp.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
            tcp.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let hits = Arc::new(AtomicUsize::new(0));
            let respond = Arc::new(respond);

            let (u_stop, u_hits, u_resp) = (stop.clone(), hits.clone(), respond.clone());
            thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while !u_stop.load(Ordering::Relaxed) {
                    if let Ok((n, peer)) = udp.recv_from(&mut buf) {
                        u_hits.fetch_add(1, Ordering::Relaxed);
                        if let Some(reply) = u_resp(&buf[..n], false) {
                            let _ = udp.send_to(&reply, peer);
                        }
                    }
                }
            });
            let (t_stop, t_hits, t_resp) = (stop.clone(), hits.clone(), respond);
            thread::spawn(move || {
                while !t_stop.load(Ordering::Relaxed) {
                    match tcp.accept() {
                        Ok((mut s, _)) => {
                            let _ = s.set_nonblocking(false);
                            let mut lb = [0u8; 2];
                            if s.read_exact(&mut lb).is_ok() {
                                let len = usize::from(u16::from_be_bytes(lb));
                                let mut q = vec![0u8; len];
                                if s.read_exact(&mut q).is_ok() {
                                    t_hits.fetch_add(1, Ordering::Relaxed);
                                    if let Some(reply) = t_resp(&q, true) {
                                        let _ = s.write_all(&(reply.len() as u16).to_be_bytes());
                                        let _ = s.write_all(&reply);
                                    }
                                }
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(10)),
                        Err(_) => return,
                    }
                }
            });
            Self { addr, stop, hits }
        }
    }

    fn udp_ask(server: SocketAddr, query: &[u8]) -> Vec<u8> {
        let bind = if server.is_ipv4() { "127.0.0.1:0" } else { "[::1]:0" };
        let sock = UdpSocket::bind(bind).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        sock.send_to(query, server).unwrap();
        let mut buf = [0u8; 4096];
        let (n, _) = sock.recv_from(&mut buf).unwrap();
        buf[..n].to_vec()
    }

    fn tcp_ask(stream: &mut TcpStream, query: &[u8]) -> Vec<u8> {
        stream.write_all(&(query.len() as u16).to_be_bytes()).unwrap();
        stream.write_all(query).unwrap();
        let mut lb = [0u8; 2];
        stream.read_exact(&mut lb).unwrap();
        let mut buf = vec![0u8; usize::from(u16::from_be_bytes(lb))];
        stream.read_exact(&mut buf).unwrap();
        buf
    }

    #[test]
    fn answers_multiple_local_domains_without_leaking_upstream() {
        let up = MockUpstream::start("127.0.0.1:0".parse().unwrap(), |q, _| {
            Some(build_response(q, RCODE_NOERROR, false, false, &[("", TYPE_A, &[198, 51, 100, 1])]))
        });
        let srv = TestServer::start("127.0.0.1:0".parse().unwrap(), vec![up.addr]);
        let mut hosts = LocalHosts::default();
        hosts.insert("lan", "laptop", "192.168.1.50".parse().unwrap());
        hosts.insert("guest", "phone", "192.168.2.20".parse().unwrap());
        srv.set_hosts(hosts);

        let r1 = udp_ask(srv.pair.udp_addr, &make_query(1, "laptop.lan", TYPE_A, true, None, false));
        assert_eq!(parse_header(&r1).unwrap().ancount, 1);
        let r2 = udp_ask(srv.pair.udp_addr, &make_query(2, "phone.guest", TYPE_A, true, None, false));
        assert_eq!(parse_header(&r2).unwrap().ancount, 1);
        let r3 = udp_ask(srv.pair.udp_addr, &make_query(3, "missing.lan", TYPE_A, true, None, false));
        assert_eq!(parse_header(&r3).unwrap().rcode(), RCODE_NXDOMAIN);
        let r4 = udp_ask(srv.pair.udp_addr, &make_query(4, "laptop.lan", TYPE_AAAA, true, None, false));
        assert_eq!((parse_header(&r4).unwrap().rcode(), parse_header(&r4).unwrap().ancount), (RCODE_NOERROR, 0));
        let ptr = udp_ask(srv.pair.udp_addr, &make_query(5, "50.1.168.192.in-addr.arpa", TYPE_PTR, true, None, false));
        assert_eq!(parse_header(&ptr).unwrap().ancount, 1);
        assert_eq!(up.hits.load(Ordering::Relaxed), 0, "local domains must never leak upstream");
    }

    #[test]
    fn fails_over_without_waiting_twice_and_caches_and_handles_tcp() {
        // First upstream drops all packets (simulating dead server).
        let dead = MockUpstream::start("127.0.0.1:0".parse().unwrap(), |_, _| None);
        let good = MockUpstream::start("127.0.0.1:0".parse().unwrap(), |q, via_tcp| {
            let h = parse_header(q).unwrap();
            let qq = wire::parse_question(q, &h).unwrap();
            if qq.name_lower == "huge.test" && !via_tcp {
                // Force TC=1 retry over TCP.
                let mut resp = build_response(q, RCODE_NOERROR, false, false, &[]);
                resp[2] |= 0x02;
                return Some(resp);
            }
            if qq.name_lower == "huge.test" {
                let big = vec![b'A'; 1800];
                return Some(build_response(q, RCODE_NOERROR, false, false, &[("", 16, &big)]));
            }
            if qq.qtype == 65534 {
                return Some(build_response(q, RCODE_NOERROR, false, false, &[("", 65534, &[1, 2, 3, 4])]));
            }
            Some(build_response(q, RCODE_NOERROR, false, false, &[("", TYPE_A, &[198, 51, 100, 80])]))
        });
        let srv = TestServer::start("127.0.0.1:0".parse().unwrap(), vec![dead.addr, good.addr]);

        let t1 = Instant::now();
        let r1 = udp_ask(srv.pair.udp_addr, &make_query(10, "one.test", TYPE_A, true, Some(1232), false));
        assert_eq!(parse_header(&r1).unwrap().ancount, 1);
        assert!(t1.elapsed() >= Duration::from_millis(1400));

        // Second fresh name skips dead upstream immediately.
        let t2 = Instant::now();
        let r2 = udp_ask(srv.pair.udp_addr, &make_query(11, "two.test", TYPE_A, true, Some(1232), false));
        assert_eq!(parse_header(&r2).unwrap().ancount, 1);
        assert!(t2.elapsed() < Duration::from_millis(500), "must not wait twice: {:?}", t2.elapsed());

        // Cache hit does not touch upstream again.
        let before = good.hits.load(Ordering::Relaxed);
        let r3 = udp_ask(srv.pair.udp_addr, &make_query(12, "one.test", TYPE_A, true, Some(1232), false));
        assert_eq!(parse_header(&r3).unwrap().ancount, 1);
        assert_eq!(good.hits.load(Ordering::Relaxed), before);

        // UDP TC=1 automatically retries over TCP and returns truncated marker to 512-byte client,
        // while persistent TCP client gets the full >1500-byte answer + unknown RR type 65534.
        let mut conn = TcpStream::connect(srv.pair.tcp_addr).unwrap();
        let huge = tcp_ask(&mut conn, &make_query(13, "huge.test", 16, true, None, false));
        assert!(huge.len() > 1800);
        let unk = tcp_ask(&mut conn, &make_query(14, "unk.test", 65534, true, None, false));
        let uh = parse_header(&unk).unwrap();
        let mut found = Vec::new();
        walk_rrs(&unk, &uh, |_, rr| found.push(rr.rtype)).unwrap();
        assert_eq!(found, vec![65534]);

        // Unsolicited QR=1 packets get silently dropped.
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(150))).unwrap();
        let unsolicited =
            build_response(&make_query(99, "x.test", TYPE_A, true, None, false), RCODE_NOERROR, false, false, &[]);
        sock.send_to(&unsolicited, srv.pair.udp_addr).unwrap();
        let mut buf = [0u8; 64];
        assert!(sock.recv_from(&mut buf).is_err());
    }

    #[test]
    fn works_over_ipv6_loopback() {
        let Ok(up_udp) = UdpSocket::bind("[::1]:0") else {
            return;
        };
        drop(up_udp);
        let up = MockUpstream::start("[::1]:0".parse().unwrap(), |q, _| {
            Some(build_response(
                q,
                RCODE_NOERROR,
                false,
                false,
                &[("", TYPE_AAAA, &[0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1])],
            ))
        });
        let srv = TestServer::start("[::1]:0".parse().unwrap(), vec![up.addr]);
        let r = udp_ask(srv.pair.udp_addr, &make_query(7, "v6.test", TYPE_AAAA, true, None, false));
        assert_eq!(parse_header(&r).unwrap().ancount, 1);
    }

    #[test]
    fn records_typed_upstream_and_rebind_faults_without_query_names() {
        // Dead upstream triggers UpstreamTimeout and AllUpstreamsFailed, then recovery clears error.
        let dead = MockUpstream::start("127.0.0.1:0".parse().unwrap(), |_, _| None);
        let srv = TestServer::start("127.0.0.1:0".parse().unwrap(), vec![dead.addr]);
        let r = udp_ask(srv.pair.udp_addr, &make_query(1, "private-name.example", TYPE_A, true, None, false));
        assert_eq!(parse_header(&r).unwrap().rcode(), wire::RCODE_SERVFAIL);
        assert_eq!(srv.shared.timeout_count.load(Ordering::Relaxed), 1);
        assert_eq!(srv.shared.upstream_failure_count.load(Ordering::Relaxed), 1);
        {
            let guard = srv.shared.upstreams.lock().unwrap();
            assert_eq!(guard[0].timeout_count, 1);
            assert_eq!(guard[0].last_error, "Timeout");
        }
        srv.shared.record_upstream_event(UpstreamEvent::Timeout(dead.addr.ip()));
        srv.shared.record_upstream_event(UpstreamEvent::Recovered(dead.addr.ip()));

        // Rebind filter blocks private IP without recording subscriber domain name.
        let rebind_up = MockUpstream::start("127.0.0.1:0".parse().unwrap(), |q, _| {
            Some(build_response(q, RCODE_NOERROR, false, false, &[("", TYPE_A, &[192, 168, 1, 5])]))
        });
        let rsrv = TestServer::start("127.0.0.1:0".parse().unwrap(), vec![rebind_up.addr]);
        let _ =
            udp_ask(rsrv.pair.udp_addr, &make_query(2, "secret-subscriber-bank.example", TYPE_A, true, None, false));
        assert_eq!(rsrv.shared.rebind_blocked_count.load(Ordering::Relaxed), 1);
        for shared in [&srv.shared, &rsrv.shared] {
            let log = shared.faults.lock().unwrap();
            for entry in log.entries() {
                assert!(!entry.Detail.0.contains("private-name"));
                assert!(!entry.Detail.0.contains("secret-subscriber-bank"));
                assert!(!entry.Code.0.contains("secret-subscriber-bank"));
            }
        }
        assert!(srv.shared.faults.lock().unwrap().entries().any(|f| f.Code.0 == "AllUpstreamsFailed"));
        assert!(srv.shared.faults.lock().unwrap().entries().any(|f| f.Code.0 == "UpstreamRecovered"));
        assert!(rsrv.shared.faults.lock().unwrap().entries().any(|f| f.Code.0 == "RebindBlocked"));
    }

    #[test]
    fn bind_udp_and_tcp_retries_when_tcp_port_is_in_use() {
        let (udp_probe, occupied_tcp, busy_addr) = bind_udp_and_tcp("127.0.0.1:0".parse().unwrap());
        drop(udp_probe);
        let mut calls = 0;
        let (udp, tcp, actual) = bind_udp_and_tcp_with("127.0.0.1:0".parse().unwrap(), |bind| {
            calls += 1;
            if calls == 1 { UdpSocket::bind(busy_addr) } else { UdpSocket::bind(bind) }
        });
        assert_eq!(calls, 2);
        assert_ne!(actual.port(), busy_addr.port());
        assert_eq!(udp.local_addr().unwrap(), actual);
        assert_eq!(tcp.local_addr().unwrap(), actual);
        drop(occupied_tcp);
    }
}

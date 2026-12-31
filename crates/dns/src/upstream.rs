//! Upstream DNS forwarder with RFC 5452 source port and TXID randomization,
//! UDP TC=1 TCP fallback, and health-based failover.

use crate::objects::ServerType;
use crate::wire;
use dot1os_sdk::random;
use socket2::{Domain, Protocol, Socket, Type};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const FAIL_COOLDOWN: Duration = Duration::from_secs(30);
const UDP_TIMEOUT: Duration = Duration::from_millis(1500);
const TCP_TIMEOUT: Duration = Duration::from_millis(2500);
const MAX_TCP_MSG: usize = 65535;
const MAX_UDP_BUF: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamEvent {
    Timeout(IpAddr),
    Error(IpAddr, &'static str),
    Recovered(IpAddr),
    AllFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    pub addr: SocketAddr,
    pub port: Option<String>,
    pub kind: ServerType,
    pub failed_until: Option<Instant>,
    pub timeout_count: u32,
    pub failure_count: u32,
    pub last_error: String,
}

impl Upstream {
    pub fn new(addr: SocketAddr, port: Option<String>, kind: ServerType) -> Self {
        Self { addr, port, kind, failed_until: None, timeout_count: 0, failure_count: 0, last_error: String::new() }
    }

    pub fn is_healthy(&self, now: Instant) -> bool {
        self.failed_until.is_none_or(|until| now >= until)
    }
}

fn random_u16() -> u16 {
    if let Ok(value) = random() {
        return value as u16;
    }
    let nanos = Instant::now().elapsed().subsec_nanos();
    (nanos ^ (nanos >> 16)) as u16
}

fn random_ephemeral_port() -> u16 {
    1024 + (random_u16() % (65535 - 1024 + 1))
}

/// Forwards a DNS query across configured upstreams, healthy ones first.
/// Marks failing servers on timeout or I/O error so the next query skips them.
pub fn forward(
    upstreams: &Arc<Mutex<Vec<Upstream>>>,
    query: &[u8],
    via_tcp: bool,
    on_event: &dyn Fn(UpstreamEvent),
) -> Option<Vec<u8>> {
    let now = Instant::now();
    let candidates = {
        let guard = upstreams.lock().unwrap_or_else(|e| e.into_inner());
        let mut healthy = Vec::new();
        let mut failed = Vec::new();
        for (idx, u) in guard.iter().enumerate() {
            if u.is_healthy(now) {
                healthy.push((idx, u.clone()));
            } else {
                failed.push((idx, u.clone()));
            }
        }
        healthy.extend(failed);
        healthy
    };

    for (_, upstream) in candidates {
        let result = if via_tcp { forward_tcp(&upstream, query) } else { forward_udp(&upstream, query) };
        match result {
            Ok(resp) => {
                if mark_health(upstreams, &upstream.addr, upstream.port.as_deref(), None, None) {
                    on_event(UpstreamEvent::Recovered(upstream.addr.ip()));
                }
                return Some(resp);
            }
            Err(err) => {
                let kind = match err.kind() {
                    io::ErrorKind::TimedOut => "Timeout",
                    io::ErrorKind::InvalidData => "BadResponse",
                    _ => "IoError",
                };
                let until = Instant::now() + FAIL_COOLDOWN;
                mark_health(upstreams, &upstream.addr, upstream.port.as_deref(), Some(until), Some(kind));
                if kind == "Timeout" {
                    on_event(UpstreamEvent::Timeout(upstream.addr.ip()));
                } else {
                    on_event(UpstreamEvent::Error(upstream.addr.ip(), kind));
                }
            }
        }
    }
    on_event(UpstreamEvent::AllFailed);
    None
}

fn mark_health(
    upstreams: &Arc<Mutex<Vec<Upstream>>>,
    addr: &SocketAddr,
    port: Option<&str>,
    failed_until: Option<Instant>,
    error: Option<&'static str>,
) -> bool {
    let mut changed = false;
    let mut guard = upstreams.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    for u in guard.iter_mut() {
        if &u.addr == addr && u.port.as_deref() == port {
            let was_healthy = u.is_healthy(now);
            u.failed_until = failed_until;
            match error {
                Some(kind) => {
                    u.failure_count = u.failure_count.saturating_add(1);
                    if kind == "Timeout" {
                        u.timeout_count = u.timeout_count.saturating_add(1);
                    }
                    u.last_error = kind.into();
                }
                None => {
                    u.last_error.clear();
                }
            }
            let now_healthy = u.is_healthy(now);
            if was_healthy != now_healthy {
                changed = true;
            }
        }
    }
    changed
}

fn open_udp_socket(upstream: &Upstream) -> io::Result<UdpSocket> {
    let (domain, any_ip) = match upstream.addr.ip() {
        IpAddr::V4(_) => (Domain::IPV4, IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
        IpAddr::V6(_) => (Domain::IPV6, IpAddr::V6(Ipv6Addr::UNSPECIFIED)),
    };
    let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    if let Some(port) = &upstream.port {
        sock.bind_device(Some(port.as_bytes()))?;
    }
    let mut bound = false;
    for _ in 0..8 {
        let local = SocketAddr::new(any_ip, random_ephemeral_port());
        match sock.bind(&local.into()) {
            Ok(()) => {
                bound = true;
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => continue,
            Err(e) => return Err(e),
        }
    }
    if !bound {
        sock.bind(&SocketAddr::new(any_ip, 0).into())?;
    }
    Ok(sock.into())
}

fn forward_udp(upstream: &Upstream, query: &[u8]) -> io::Result<Vec<u8>> {
    let txid = random_u16();
    let outgoing = wire::replace_txid(query, txid);
    let sock = open_udp_socket(upstream)?;
    sock.send_to(&outgoing, upstream.addr)?;
    let deadline = Instant::now() + UDP_TIMEOUT;
    let mut buf = [0u8; MAX_UDP_BUF];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "upstream dns timed out"));
        }
        sock.set_read_timeout(Some(remaining))?;
        match sock.recv_from(&mut buf) {
            Ok((n, from)) if from == upstream.addr => {
                let slice = &buf[..n];
                if !wire::matches_query(query, slice, txid) {
                    continue;
                }
                if wire::parse_header(slice).is_some_and(|h| h.tc()) {
                    return forward_tcp(upstream, query);
                }
                return Ok(slice.to_vec());
            }
            Ok(_) => continue,
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "upstream dns timed out"));
            }
            Err(e) => return Err(e),
        }
    }
}

pub fn forward_tcp(upstream: &Upstream, query: &[u8]) -> io::Result<Vec<u8>> {
    let txid = random_u16();
    let outgoing = wire::replace_txid(query, txid);
    if outgoing.len() > MAX_TCP_MSG {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "query too large"));
    }
    let domain = match upstream.addr.ip() {
        IpAddr::V4(_) => Domain::IPV4,
        IpAddr::V6(_) => Domain::IPV6,
    };
    let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
    if let Some(port) = &upstream.port {
        sock.bind_device(Some(port.as_bytes()))?;
    }
    sock.connect_timeout(&upstream.addr.into(), TCP_TIMEOUT)?;
    let mut stream: TcpStream = sock.into();
    stream.set_read_timeout(Some(TCP_TIMEOUT))?;
    stream.set_write_timeout(Some(TCP_TIMEOUT))?;
    let len = (outgoing.len() as u16).to_be_bytes();
    stream.write_all(&len)?;
    stream.write_all(&outgoing)?;
    let mut len_buf = [0u8; 2];
    stream.read_exact(&mut len_buf)?;
    let resp_len = usize::from(u16::from_be_bytes(len_buf));
    if resp_len < wire::HEADER_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short tcp dns response"));
    }
    let mut resp = vec![0u8; resp_len];
    stream.read_exact(&mut resp)?;
    if !wire::matches_query(query, &resp, txid) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "mismatched tcp dns response"));
    }
    Ok(resp)
}

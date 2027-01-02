//! Non-blocking SIP transport workers (UDP, TCP, and TLS via `dot1os-tls`)
//! with RFC 2782 DNS SRV / FQDNServer failover and optional RFC 5389 STUN.

use crate::objects::{ClientStatus, NetworkStatus, Transport};
use crate::sip::dns::{lookup_addrs, lookup_srv, resolv_conf_servers, srv_qname};
use crate::sip::fsm::{Action, ClientConfig, ClientFsm, FsmSnapshot};
use crate::sip::message::{SipMessage, frame_len, parse_message};
use crate::sip::stun::discover_mapped_addr;
use dot1os_tls::{Authorities, Caller, Link, Papers};
use socket2::{Domain, Protocol, Socket, Type};
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// One configured registrar/proxy candidate in priority order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetCandidate {
    pub fqdn_row: Option<String>,
    pub host: String,
    /// `0` requests RFC 2782 DNS SRV lookup before falling back to port 5060 (5061 for TLS).
    pub port: u16,
}

/// Resolved target settings for one `SIP.Client.{i}.` worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSpec {
    pub client_row: String,
    pub network_row: String,
    pub candidates: Vec<TargetCandidate>,
    pub outbound_proxy_host: Option<String>,
    pub resolvers: Vec<SocketAddr>,
    pub stun_server: Option<(String, u16)>,
    pub dscp: u8,
    pub cfg: ClientConfig,
    pub authority_file: Option<PathBuf>,
}

/// Event sent from a worker thread back to the manager loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerUpdate {
    pub client_row: String,
    pub network_row: String,
    pub network_status: NetworkStatus,
    pub chosen_domain: String,
    pub chosen_ip: String,
    pub chosen_port: u16,
    pub outbound_proxy_ip: String,
    pub fqdn_ips: Vec<(String, Vec<String>)>,
    pub snapshot: FsmSnapshot,
}

enum Control {
    Update(Box<WorkerSpec>),
    WanChanged,
    Stop,
}

/// Handle to one running client worker thread.
pub struct Worker {
    pub spec: WorkerSpec,
    tx: Sender<Control>,
    join: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn spawn(spec: WorkerSpec, updates: Sender<WorkerUpdate>, wake: impl Fn() + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let worker_spec = spec.clone();
        let join = thread::spawn(move || run_worker(worker_spec, rx, updates, wake));
        Self { spec, tx, join: Some(join) }
    }

    pub fn update(&mut self, spec: WorkerSpec) {
        self.spec = spec.clone();
        let _ = self.tx.send(Control::Update(Box::new(spec)));
    }

    pub fn wan_changed(&self) {
        let _ = self.tx.send(Control::WanChanged);
    }

    pub fn stop(mut self) {
        let _ = self.tx.send(Control::Stop);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

enum TransportConn {
    Udp(UdpSocket),
    Tcp(TcpStream),
    Tls(Link, SocketAddr),
}

impl TransportConn {
    fn open(
        target: SocketAddr,
        host: &str,
        cfg: &ClientConfig,
        dscp: u8,
        authority: Option<&PathBuf>,
        stun_server: Option<&(String, u16)>,
        resolvers: &[SocketAddr],
    ) -> io::Result<(Self, Option<SocketAddr>)> {
        let domain = if target.is_ipv6() { Domain::IPV6 } else { Domain::IPV4 };
        match cfg.transport {
            Transport::UDP => {
                let bind_ip: IpAddr = if target.is_ipv6() { "::".parse().unwrap() } else { "0.0.0.0".parse().unwrap() };
                let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
                set_dscp(&sock, target.is_ipv6(), dscp);
                sock.bind(&SocketAddr::new(bind_ip, cfg.contact_port).into())?;
                let udp: UdpSocket = sock.into();
                let mapped = if let Some((stun_host, stun_port)) = stun_server {
                    resolve_addrs(stun_host, *stun_port, resolvers)
                        .into_iter()
                        .next()
                        .and_then(|addr| discover_mapped_addr(&udp, addr, Duration::from_secs(2)))
                } else {
                    None
                };
                udp.connect(target)?;
                udp.set_read_timeout(Some(Duration::from_millis(200)))?;
                Ok((TransportConn::Udp(udp), mapped))
            }
            Transport::TCP => {
                let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
                set_dscp(&sock, target.is_ipv6(), dscp);
                sock.connect_timeout(&target.into(), Duration::from_secs(3))?;
                let tcp: TcpStream = sock.into();
                tcp.set_read_timeout(Some(Duration::from_millis(200)))?;
                tcp.set_write_timeout(Some(Duration::from_secs(5)))?;
                Ok((TransportConn::Tcp(tcp), None))
            }
            Transport::TLS => {
                let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
                set_dscp(&sock, target.is_ipv6(), dscp);
                sock.connect_timeout(&target.into(), Duration::from_secs(3))?;
                let tcp: TcpStream = sock.into();
                let local = tcp.local_addr()?;
                let papers = Papers {
                    authorities: authority.cloned().map_or(Authorities::Public, Authorities::File),
                    own: None,
                };
                let caller = Caller::new(&papers)?;
                let mut link = Link::open(tcp, host, &caller)?;
                link.read_within = Duration::from_millis(200);
                link.write_within = Duration::from_secs(5);
                Ok((TransportConn::Tls(link, local), None))
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        match self {
            TransportConn::Udp(s) => s.local_addr(),
            TransportConn::Tcp(s) => s.local_addr(),
            TransportConn::Tls(_, local) => Ok(*local),
        }
    }

    fn send(&mut self, msg: &SipMessage) -> io::Result<()> {
        let bytes = msg.encode().map_err(io::Error::other)?;
        match self {
            TransportConn::Udp(s) => {
                let _ = s.send(&bytes)?;
                Ok(())
            }
            TransportConn::Tcp(s) => s.write_all(&bytes),
            TransportConn::Tls(l, _) => l.write_all(&bytes),
        }
    }

    fn recv_into(&mut self, buf: &mut Vec<u8>) -> io::Result<Option<SipMessage>> {
        match self {
            TransportConn::Udp(s) => {
                let mut pkt = [0u8; 4096];
                match s.recv(&mut pkt) {
                    Ok(n) => Ok(parse_message(&pkt[..n]).ok()),
                    Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(None),
                    Err(e) => Err(e),
                }
            }
            TransportConn::Tcp(s) => read_stream_msg(s, buf),
            TransportConn::Tls(l, _) => read_stream_msg(l, buf),
        }
    }
}

fn read_stream_msg(reader: &mut impl Read, buf: &mut Vec<u8>) -> io::Result<Option<SipMessage>> {
    let mut chunk = [0u8; 2048];
    match reader.read(&mut chunk) {
        Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "SIP stream closed")),
        Ok(n) => buf.extend_from_slice(&chunk[..n]),
        Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
        Err(e) => return Err(e),
    }
    match frame_len(buf) {
        Ok(Some(len)) => {
            let msg_bytes = buf.drain(..len).collect::<Vec<_>>();
            Ok(parse_message(&msg_bytes).ok())
        }
        Ok(None) => Ok(None),
        Err(err) => Err(io::Error::new(io::ErrorKind::InvalidData, err)),
    }
}

fn set_dscp(sock: &Socket, is_v6: bool, dscp: u8) {
    let tos = u32::from(dscp & 0x3f) << 2;
    if is_v6 {
        let _ = sock.set_tclass_v6(tos);
    } else {
        let _ = sock.set_tos_v4(tos);
    }
}

fn resolve_addrs(host: &str, port: u16, resolvers: &[SocketAddr]) -> Vec<SocketAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    if !resolvers.is_empty() {
        let ips = lookup_addrs(host, resolvers, Duration::from_secs(1));
        if !ips.is_empty() {
            return ips.into_iter().map(|ip| SocketAddr::new(ip, port)).collect();
        }
    }
    (host, port).to_socket_addrs().map(|it| it.collect()).unwrap_or_default()
}

struct ResolvedEndpoint {
    domain: String,
    host: String,
    addr: SocketAddr,
}

struct ResolvedPlan {
    endpoints: Vec<ResolvedEndpoint>,
    fqdn_ips: Vec<(String, Vec<String>)>,
    outbound_proxy_ip: String,
}

fn resolve_all_candidates(spec: &WorkerSpec) -> ResolvedPlan {
    let default_port = if spec.cfg.transport == Transport::TLS { 5061 } else { 5060 };
    let mut resolvers = spec.resolvers.clone();
    if resolvers.is_empty() {
        resolvers = resolv_conf_servers();
    }

    let mut endpoints = Vec::new();
    let mut fqdn_ips = Vec::new();

    for cand in &spec.candidates {
        let mut row_ips = Vec::new();
        let is_ip = cand.host.parse::<IpAddr>().is_ok();
        let mut srv_hits = Vec::new();
        if !is_ip && cand.port == 0 && !resolvers.is_empty() {
            let q = srv_qname(&cand.host, spec.cfg.transport);
            srv_hits = lookup_srv(&q, &resolvers, Duration::from_secs(1));
        }

        if !srv_hits.is_empty() {
            for rec in srv_hits {
                for addr in resolve_addrs(&rec.target, rec.port, &resolvers) {
                    let ip_s = addr.ip().to_string();
                    if !row_ips.contains(&ip_s) && row_ips.len() < 8 {
                        row_ips.push(ip_s);
                    }
                    endpoints.push(ResolvedEndpoint { domain: cand.host.clone(), host: rec.target.clone(), addr });
                }
            }
        } else {
            let port = if cand.port > 0 { cand.port } else { default_port };
            for addr in resolve_addrs(&cand.host, port, &resolvers) {
                let ip_s = addr.ip().to_string();
                if !row_ips.contains(&ip_s) && row_ips.len() < 8 {
                    row_ips.push(ip_s);
                }
                endpoints.push(ResolvedEndpoint { domain: cand.host.clone(), host: cand.host.clone(), addr });
            }
        }

        if let Some(row) = &cand.fqdn_row {
            fqdn_ips.push((row.clone(), row_ips));
        }
    }

    let outbound_proxy_ip = spec
        .outbound_proxy_host
        .as_deref()
        .and_then(|h| resolve_addrs(h, default_port, &resolvers).into_iter().next())
        .map(|a| a.ip().to_string())
        .unwrap_or_default();

    ResolvedPlan { endpoints, fqdn_ips, outbound_proxy_ip }
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn seed(row: &str, epoch: u64) -> String {
    let pid = std::process::id();
    let tag: u32 = row.bytes().fold(0x811c_9dc5u32, |h, b| h.wrapping_mul(0x0100_0193) ^ u32::from(b));
    format!("{pid:x}-{tag:x}-{epoch:x}")
}

fn deregister_and_drain(conn: &mut TransportConn, fsm: &mut ClientFsm, stream_buf: &mut Vec<u8>) {
    let actions = fsm.deregister(Instant::now());
    if actions.is_empty() {
        return;
    }
    for Action::Send(msg) in actions {
        if conn.send(&msg).is_err() {
            return;
        }
    }
    let deadline = Instant::now() + Duration::from_millis(600);
    while fsm.status() == ClientStatus::Deregistering && Instant::now() < deadline {
        match conn.recv_into(stream_buf) {
            Ok(Some(msg)) => {
                for Action::Send(out) in fsm.on_message(msg, Instant::now(), now_unix()) {
                    if conn.send(&out).is_err() {
                        return;
                    }
                }
            }
            Ok(None) => {}
            Err(_) => return,
        }
    }
}

struct ConnectState {
    conn: Option<TransportConn>,
    net_status: NetworkStatus,
    chosen_domain: String,
    chosen_ip: String,
    chosen_port: u16,
}

fn connect_from(
    spec: &WorkerSpec,
    endpoints: &[ResolvedEndpoint],
    start_idx: usize,
    fsm: &mut ClientFsm,
    epoch: u64,
) -> (ConnectState, usize) {
    if endpoints.is_empty() {
        return (
            ConnectState {
                conn: None,
                net_status: NetworkStatus::ErrorDns,
                chosen_domain: spec.candidates.first().map(|c| c.host.clone()).unwrap_or_default(),
                chosen_ip: String::new(),
                chosen_port: 0,
            },
            0,
        );
    }

    let resolvers = if spec.resolvers.is_empty() { resolv_conf_servers() } else { spec.resolvers.clone() };
    let len = endpoints.len();
    for offset in 0..len {
        let idx = (start_idx + offset) % len;
        let ep = &endpoints[idx];
        let mut cfg = spec.cfg.clone();
        if let Ok((mut c, mapped)) = TransportConn::open(
            ep.addr,
            &ep.host,
            &cfg,
            spec.dscp,
            spec.authority_file.as_ref(),
            spec.stun_server.as_ref(),
            &resolvers,
        ) {
            if let Some(ext) = mapped {
                cfg.contact_ip = ext.ip().to_string();
                cfg.contact_port = ext.port();
            } else if let Ok(local) = c.local_addr() {
                if cfg.contact_ip.is_empty() || cfg.contact_ip == "0.0.0.0" || cfg.contact_ip == "::" {
                    cfg.contact_ip = local.ip().to_string();
                }
                if cfg.contact_port == 0 {
                    cfg.contact_port = local.port();
                }
            }
            *fsm = ClientFsm::new(cfg, &seed(&spec.client_row, epoch), Instant::now());
            for Action::Send(msg) in fsm.start(Instant::now()) {
                let _ = c.send(&msg);
            }
            return (
                ConnectState {
                    conn: Some(c),
                    net_status: NetworkStatus::Up,
                    chosen_domain: ep.domain.clone(),
                    chosen_ip: ep.addr.ip().to_string(),
                    chosen_port: ep.addr.port(),
                },
                idx,
            );
        }
    }

    let ep = &endpoints[start_idx % len];
    (
        ConnectState {
            conn: None,
            net_status: NetworkStatus::ErrorOther,
            chosen_domain: ep.domain.clone(),
            chosen_ip: ep.addr.ip().to_string(),
            chosen_port: ep.addr.port(),
        },
        (start_idx + 1) % len,
    )
}

fn run_worker(mut spec: WorkerSpec, rx: Receiver<Control>, updates: Sender<WorkerUpdate>, wake: impl Fn()) {
    let mut epoch: u64 = 1;
    let mut stream_buf = Vec::new();
    let mut fsm = ClientFsm::new(spec.cfg.clone(), &seed(&spec.client_row, epoch), Instant::now());

    let mut plan = resolve_all_candidates(&spec);
    let (mut cs, mut idx) = connect_from(&spec, &plan.endpoints, 0, &mut fsm, epoch);

    let emit = |spec: &WorkerSpec,
                cs: &ConnectState,
                outbound_proxy_ip: &str,
                fqdn_ips: &[(String, Vec<String>)],
                snapshot: &FsmSnapshot| {
        let _ = updates.send(WorkerUpdate {
            client_row: spec.client_row.clone(),
            network_row: spec.network_row.clone(),
            network_status: cs.net_status,
            chosen_domain: cs.chosen_domain.clone(),
            chosen_ip: cs.chosen_ip.clone(),
            chosen_port: cs.chosen_port,
            outbound_proxy_ip: outbound_proxy_ip.to_string(),
            fqdn_ips: fqdn_ips.to_vec(),
            snapshot: snapshot.clone(),
        });
        wake();
    };

    let snap = fsm.snapshot();
    let mut last_snapshot = snap.clone();
    emit(&spec, &cs, &plan.outbound_proxy_ip, &plan.fqdn_ips, &snap);

    loop {
        while let Ok(ctrl) = rx.try_recv() {
            match ctrl {
                Control::Stop => {
                    if let Some(ref mut c) = cs.conn {
                        deregister_and_drain(c, &mut fsm, &mut stream_buf);
                    }
                    return;
                }
                Control::WanChanged => {
                    epoch += 1;
                    if let Some(ref mut c) = cs.conn {
                        deregister_and_drain(c, &mut fsm, &mut stream_buf);
                    }
                    stream_buf.clear();
                    plan = resolve_all_candidates(&spec);
                    (cs, idx) = connect_from(&spec, &plan.endpoints, 0, &mut fsm, epoch);
                    let snap = fsm.snapshot();
                    last_snapshot = snap.clone();
                    emit(&spec, &cs, &plan.outbound_proxy_ip, &plan.fqdn_ips, &snap);
                }
                Control::Update(next_spec) => {
                    let next = *next_spec;
                    if next != spec {
                        epoch += 1;
                        if let Some(ref mut c) = cs.conn {
                            deregister_and_drain(c, &mut fsm, &mut stream_buf);
                        }
                        spec = next;
                        stream_buf.clear();
                        plan = resolve_all_candidates(&spec);
                        (cs, idx) = connect_from(&spec, &plan.endpoints, 0, &mut fsm, epoch);
                        let snap = fsm.snapshot();
                        last_snapshot = snap.clone();
                        emit(&spec, &cs, &plan.outbound_proxy_ip, &plan.fqdn_ips, &snap);
                    }
                }
            }
        }

        let now = Instant::now();
        let mut failover = false;
        if let Some(ref mut c) = cs.conn {
            match c.recv_into(&mut stream_buf) {
                Ok(Some(msg)) => {
                    for Action::Send(out) in fsm.on_message(msg, now, now_unix()) {
                        if c.send(&out).is_err() {
                            failover = true;
                            break;
                        }
                    }
                }
                Ok(None) => {}
                Err(_) => failover = true,
            }
            if !failover {
                for Action::Send(out) in fsm.on_tick(now) {
                    if c.send(&out).is_err() {
                        failover = true;
                        break;
                    }
                }
            }
            // Fail over to the next SRV/FQDN candidate when UDP registration times out.
            if !failover && fsm.status() == ClientStatus::ErrorNetwork && plan.endpoints.len() > 1 {
                failover = true;
            }
        } else {
            thread::sleep(Duration::from_millis(500));
            failover = true;
        }

        if failover {
            epoch += 1;
            stream_buf.clear();
            if plan.endpoints.is_empty() {
                plan = resolve_all_candidates(&spec);
            }
            let next_idx = if plan.endpoints.is_empty() { 0 } else { (idx + 1) % plan.endpoints.len() };
            (cs, idx) = connect_from(&spec, &plan.endpoints, next_idx, &mut fsm, epoch);
            let snap = fsm.snapshot();
            last_snapshot = snap.clone();
            emit(&spec, &cs, &plan.outbound_proxy_ip, &plan.fqdn_ips, &snap);
            continue;
        }

        let snap = fsm.snapshot();
        if snap != last_snapshot {
            last_snapshot = snap.clone();
            emit(&spec, &cs, &plan.outbound_proxy_ip, &plan.fqdn_ips, &snap);
        }
    }
}

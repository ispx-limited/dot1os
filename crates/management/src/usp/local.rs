//! Root-only local TR-369 Unix Domain Socket manager (decision 0045).
//!
//! Off by default. Opens `/run/dot1os/local.sock` (mode `0600`) when
//! `DOT1OS_LOCAL_USP=yes` or `Device.LocalAgent.X_ISPX-CO_LocalCLIEnable=true`.
//! Reuses the TR-369 UDS framing (`uds`) and `Agent` state machine, verifies peer
//! UID with `SO_PEERCRED`, and submits commits with `no_trial` so engineers can
//! repair broken WAN or controller settings when no ACS is reachable.

use super::LocalAgent;
use super::agent::{Agent, Output};
use super::model::Model;
use super::roles::Permit;
use super::uds;
use dot1os_bus::{Hear, Refusal, ReplayedEvent};
use dot1os_sdk::{Bus, Object, Word};
use rustix::net::sockopt::socket_peercred;
use rustix::process::geteuid;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub const DEFAULT_SOCKET: &str = "/run/dot1os/local.sock";
pub const LOCAL_CLI_PARAM: &str = "Device.LocalAgent.X_ISPX-CO_LocalCLIEnable";
const MAX_CONNS: usize = 4;
const INBOX_CAP: usize = 8;

enum LocalEvent {
    Connect { conn_id: u64, peer_endpoint: String, writer: Arc<Mutex<UnixStream>> },
    Disconnect { conn_id: u64 },
    Record { conn_id: u64, bytes: Vec<u8> },
}

struct Conn {
    writer: Arc<Mutex<UnixStream>>,
    agent: Agent,
}

struct Pending {
    commit: BTreeMap<u64, (u64, u64)>,
    run: BTreeMap<u64, (u64, u64)>,
    validate: BTreeMap<u64, (u64, u64)>,
    replay: BTreeMap<u64, (u64, u64)>,
    proxy: BTreeMap<u64, (u64, u64)>,
    next_id: u64,
}

impl Pending {
    fn new() -> Self {
        Pending {
            commit: BTreeMap::new(),
            run: BTreeMap::new(),
            validate: BTreeMap::new(),
            replay: BTreeMap::new(),
            proxy: BTreeMap::new(),
            next_id: 1,
        }
    }

    fn alloc(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn drop_conn(&mut self, conn_id: u64) {
        self.commit.retain(|_, (cid, _)| *cid != conn_id);
        self.run.retain(|_, (cid, _)| *cid != conn_id);
        self.validate.retain(|_, (cid, _)| *cid != conn_id);
        self.replay.retain(|_, (cid, _)| *cid != conn_id);
        self.proxy.retain(|_, (cid, _)| *cid != conn_id);
    }
}

struct ListenerHandle {
    path: PathBuf,
    stop: Arc<AtomicBool>,
}

impl Drop for ListenerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = fs::remove_file(&self.path);
    }
}

fn socket_path() -> PathBuf {
    std::env::var("DOT1OS_LOCAL_USP_SOCKET")
        .ok()
        .filter(|s| !s.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_SOCKET), PathBuf::from)
}

fn make_agent(endpoint: &str, peer_endpoint: &str, model: &Model) -> Agent {
    let mut agent = Agent::new(endpoint.to_string(), peer_endpoint.to_string(), String::new());
    agent.permit = Permit::full();
    agent.model = model.clone();
    agent.set_linked(true);
    agent.direct_notify = true;
    agent
}

fn send_records(writer: &Arc<Mutex<UnixStream>>, records: Vec<Vec<u8>>) {
    if let Ok(mut w) = writer.lock() {
        for rec in records {
            if uds::send(&mut w, &[(uds::RECORD, &rec)]).is_err() {
                break;
            }
        }
    }
}

fn start_listener(
    path: PathBuf,
    agent_endpoint: Arc<Mutex<String>>,
    tell: Arc<dyn Fn(LocalEvent) -> bool + Send + Sync>,
) -> io::Result<ListenerHandle> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let expected_uid = geteuid();
    let active = Arc::new(Mutex::new(0usize));
    let next_conn = Arc::new(Mutex::new(1u64));

    thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let cred_ok = socket_peercred(&stream).is_ok_and(|cred| cred.uid == expected_uid);
                    if !cred_ok {
                        continue;
                    }
                    let conn_id = {
                        let mut count = active.lock().unwrap_or_else(|e| e.into_inner());
                        if *count >= MAX_CONNS {
                            continue;
                        }
                        *count += 1;
                        let mut n = next_conn.lock().unwrap_or_else(|e| e.into_inner());
                        let id = *n;
                        *n += 1;
                        id
                    };
                    let active_c = Arc::clone(&active);
                    let ep_c = Arc::clone(&agent_endpoint);
                    let stop_conn = Arc::clone(&stop_c);
                    let tell_c = Arc::clone(&tell);
                    thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let peer_ep = match uds::recv(&mut stream) {
                            Ok(tlvs) => tlvs
                                .into_iter()
                                .find(|(t, _)| *t == uds::HANDSHAKE)
                                .map(|(_, v)| String::from_utf8_lossy(&v).into_owned())
                                .filter(|s| !s.is_empty()),
                            Err(_) => None,
                        };
                        let Some(peer_endpoint) = peer_ep else {
                            *active_c.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
                            return;
                        };
                        let agent_ep = {
                            let ep = ep_c.lock().unwrap_or_else(|e| e.into_inner());
                            if ep.is_empty() { "os::local".to_string() } else { ep.clone() }
                        };
                        let Ok(write_stream) = stream.try_clone() else {
                            *active_c.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
                            return;
                        };
                        let writer = Arc::new(Mutex::new(write_stream));
                        if let Ok(mut w) = writer.lock()
                            && uds::send(&mut w, &[(uds::HANDSHAKE, agent_ep.as_bytes())]).is_err()
                        {
                            *active_c.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
                            return;
                        }
                        if !tell_c(LocalEvent::Connect { conn_id, peer_endpoint, writer: Arc::clone(&writer) }) {
                            *active_c.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
                            return;
                        }
                        let (req_tx, req_rx) = sync_channel::<LocalEvent>(INBOX_CAP);
                        let tell_fwd = Arc::clone(&tell_c);
                        thread::spawn(move || {
                            while let Ok(ev) = req_rx.recv() {
                                if !tell_fwd(ev) {
                                    break;
                                }
                            }
                        });
                        while !stop_conn.load(Ordering::Relaxed) {
                            let tlvs = match uds::recv(&mut stream) {
                                Ok(t) => t,
                                Err(err)
                                    if err.kind() == io::ErrorKind::WouldBlock
                                        || err.kind() == io::ErrorKind::TimedOut =>
                                {
                                    continue;
                                }
                                Err(_) => break,
                            };
                            for (t, v) in tlvs {
                                if t != uds::RECORD {
                                    continue;
                                }
                                if req_tx.try_send(LocalEvent::Record { conn_id, bytes: v }).is_err()
                                    && let Ok(mut w) = writer.lock()
                                {
                                    let _ = uds::send(&mut w, &[(uds::ERROR, b"local usp busy")]);
                                }
                            }
                        }
                        let _ = tell_c(LocalEvent::Disconnect { conn_id });
                        *active_c.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
    });

    Ok(ListenerHandle { path, stop })
}

fn dispatch_output(
    conn_id: u64,
    writer: &Arc<Mutex<UnixStream>>,
    out: Output,
    pending: &mut Pending,
    bus: &mut Bus<LocalEvent>,
) -> io::Result<()> {
    send_records(writer, out.records);
    for (local_id, ops) in out.commits {
        let global_id = pending.alloc();
        pending.commit.insert(global_id, (conn_id, local_id));
        bus.commit_local(global_id, ops)?;
    }
    for (local_id, run) in out.runs {
        let global_id = pending.alloc();
        pending.run.insert(global_id, (conn_id, local_id));
        bus.run(global_id, run.command, run.values)?;
    }
    for (local_id, _run, ops) in out.validations {
        let global_id = pending.alloc();
        pending.validate.insert(global_id, (conn_id, local_id));
        bus.validate(global_id, ops)?;
    }
    for (local_id, _run, since, until) in out.replays {
        let global_id = pending.alloc();
        pending.replay.insert(global_id, (conn_id, local_id));
        bus.replay(global_id, since, until)?;
    }
    for (local_id, prefix, msg_type, body) in out.proxies {
        let global_id = pending.alloc();
        pending.proxy.insert(global_id, (conn_id, local_id));
        bus.proxy(global_id, prefix, msg_type, body)?;
    }
    Ok(())
}

fn remove_stale_socket(path: &Path) {
    let _ = fs::remove_file(path);
}

fn sync_listener(
    should_listen: bool,
    sock_path: &Path,
    listener: &mut Option<ListenerHandle>,
    conns: &mut BTreeMap<u64, Conn>,
    pending: &mut Pending,
    agent_endpoint: &Arc<Mutex<String>>,
    tell: &Arc<dyn Fn(LocalEvent) -> bool + Send + Sync>,
) {
    if should_listen && listener.is_none() {
        match start_listener(sock_path.to_path_buf(), Arc::clone(agent_endpoint), Arc::clone(tell)) {
            Ok(handle) => *listener = Some(handle),
            Err(err) => eprintln!("local: cannot bind {}: {err}", sock_path.display()),
        }
    } else if !should_listen && listener.is_some() {
        *listener = None;
        conns.clear();
        *pending = Pending::new();
        remove_stale_socket(sock_path);
    }
}

pub fn run() -> io::Result<()> {
    let env_enabled = std::env::var("DOT1OS_LOCAL_USP").is_ok_and(|v| v == "yes");
    let sock_path = socket_path();
    let mut bus = Bus::<LocalEvent>::relay(Vec::new(), Vec::new(), &["Device.", "usp."])?;
    let tell: Arc<dyn Fn(LocalEvent) -> bool + Send + Sync> = Arc::new(bus.teller());
    let mut model = Model::default();
    let agent_endpoint = Arc::new(Mutex::new("os::local".to_string()));
    let mut conns: BTreeMap<u64, Conn> = BTreeMap::new();
    let mut pending = Pending::new();
    let mut listener: Option<ListenerHandle> = None;

    if env_enabled {
        sync_listener(true, &sock_path, &mut listener, &mut conns, &mut pending, &agent_endpoint, &tell);
    }

    loop {
        match bus.hear()? {
            Word::Own(LocalEvent::Connect { conn_id, peer_endpoint, writer }) => {
                let ep = agent_endpoint.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let agent = make_agent(&ep, &peer_endpoint, &model);
                conns.insert(conn_id, Conn { writer, agent });
            }
            Word::Own(LocalEvent::Disconnect { conn_id }) => {
                conns.remove(&conn_id);
                pending.drop_conn(conn_id);
            }
            Word::Own(LocalEvent::Record { conn_id, bytes }) => {
                let Some(conn) = conns.get_mut(&conn_id) else { continue };
                let out = conn.agent.broker_record(&bytes);
                let writer = Arc::clone(&conn.writer);
                dispatch_output(conn_id, &writer, out, &mut pending, &mut bus)?;
            }
            Word::Bus(hear) => handle_bus(
                hear,
                env_enabled,
                &sock_path,
                &mut model,
                &agent_endpoint,
                &mut listener,
                &mut conns,
                &mut pending,
                &tell,
            )?,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_bus(
    hear: Hear,
    env_enabled: bool,
    sock_path: &Path,
    model: &mut Model,
    agent_endpoint: &Arc<Mutex<String>>,
    listener: &mut Option<ListenerHandle>,
    conns: &mut BTreeMap<u64, Conn>,
    pending: &mut Pending,
    tell: &Arc<dyn Fn(LocalEvent) -> bool + Send + Sync>,
) -> io::Result<()> {
    match hear {
        Hear::Known { defs } => {
            model.learn(defs.clone());
            for conn in conns.values_mut() {
                conn.agent.model.learn(defs.clone());
            }
        }
        Hear::Service { prefix, defs, creatable } => {
            model.learn_service(prefix.clone(), defs.clone(), creatable.clone());
            for conn in conns.values_mut() {
                conn.agent.model.learn_service(prefix.clone(), defs.clone(), creatable.clone());
            }
        }
        Hear::ServiceGone { prefix } => {
            model.forget_service(&prefix);
            for conn in conns.values_mut() {
                conn.agent.model.forget_service(&prefix);
            }
        }
        Hear::Changed { values } => {
            model.update(&values);
            let ep = LocalAgent::read(&model.values, "Device.LocalAgent.").EndpointID.0;
            if !ep.is_empty() {
                *agent_endpoint.lock().unwrap_or_else(|e| e.into_inner()) = ep.clone();
                for conn in conns.values_mut() {
                    conn.agent.endpoint = ep.clone();
                }
            }
            for conn in conns.values_mut() {
                conn.agent.model.update(&values);
            }
            let model_enabled = model.values.get(LOCAL_CLI_PARAM).is_some_and(|v| v == "true");
            sync_listener(env_enabled || model_enabled, sock_path, listener, conns, pending, agent_endpoint, tell);
        }
        Hear::Committed { id, result } => {
            handle_committed(id, result, conns, pending);
        }
        Hear::Ran { id, values, wrong } => {
            if let Some((conn_id, local_id)) = pending.run.remove(&id)
                && let Some(conn) = conns.get_mut(&conn_id)
                && let Some(run) = conn.agent.take_run(local_id)
            {
                let out = conn.agent.ran(&run, &values, wrong.as_deref());
                send_records(&conn.writer, out.records);
            }
        }
        Hear::Validated { id, valid, managers, reachability_trial, refusals } => {
            if let Some((conn_id, local_id)) = pending.validate.remove(&id)
                && let Some(conn) = conns.get_mut(&conn_id)
                && let Some((run, op_map)) = conn.agent.take_validation(local_id)
            {
                let out = conn.agent.validated(&run, &op_map, valid, &managers, reachability_trial, &refusals);
                send_records(&conn.writer, out.records);
            }
        }
        Hear::Replayed { id, buffer_start, events } => {
            handle_replayed(id, buffer_start, &events, conns, pending);
        }
        Hear::Proxied { id, msg_type, code, body } => {
            if let Some((conn_id, local_id)) = pending.proxy.remove(&id)
                && let Some(conn) = conns.get_mut(&conn_id)
            {
                let out = conn.agent.heard(&Hear::Proxied { id: local_id, msg_type, code, body });
                send_records(&conn.writer, out.records);
            }
        }
        _ => {}
    }
    Ok(())
}

fn handle_committed(
    id: u64,
    result: Result<Vec<String>, Refusal>,
    conns: &mut BTreeMap<u64, Conn>,
    pending: &mut Pending,
) {
    if let Some((conn_id, local_id)) = pending.commit.remove(&id)
        && let Some(conn) = conns.get_mut(&conn_id)
    {
        let out = conn.agent.heard(&Hear::Committed { id: local_id, result });
        send_records(&conn.writer, out.records);
    }
}

fn handle_replayed(
    id: u64,
    buffer_start: u64,
    events: &[ReplayedEvent],
    conns: &mut BTreeMap<u64, Conn>,
    pending: &mut Pending,
) {
    if let Some((conn_id, local_id)) = pending.replay.remove(&id)
        && let Some(conn) = conns.get_mut(&conn_id)
        && let Some((run, refs)) = conn.agent.take_replay(local_id)
    {
        let out = conn.agent.replayed(&run, &refs, buffer_start, events);
        send_records(&conn.writer, out.records);
    }
}

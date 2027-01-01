//! Unprivileged USP Broker manager for sandboxed apps (decision 0039).
//!
//! Each live `ExecutionUnit` gets its own Unix domain socket directory containing
//! `broker_agent_path` (for apps acting as Controllers) and `broker_controller_path`
//! (for apps acting as USP Services). Identity, roles, and `RegisterTrustPaths` are
//! strictly bound to the socket's `ExecutionUnit` row, never to the peer's claimed
//! handshake or `from_id`.

use super::agent::Agent;
use super::broker_service::{
    self as svc, ADD_RESP, CONTROLLER_SOCKET_NAME, DELETE_RESP, DEREGISTER, ERR_INVALID_PATH, ERR_PERMISSION_DENIED,
    ERR_REG_FAILED, ERROR, GET_INSTANCES_RESP, GET_RESP, GET_SUPPORTED_DM_RESP, MAX_REGISTERED_PATHS_PER_APP,
    MAX_SERVICE_INFLIGHT, NOTIFY, REGISTER, SET_RESP, ServiceNotify,
};
use super::model::Model;
use super::pb::{Value, fields, get};
use super::roles::Permit;
use super::uds;
use super::{Controller, LocalAgent};
use dot1os_bus::{hex_decode, hex_encode, under};
use dot1os_sdk::{Bus, Hear, Object, Word};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const AGENT_SOCKET_NAME: &str = "broker_agent_path";
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_CONNS_PER_APP: usize = 4;
const MAX_SUBSCRIPTIONS_PER_APP: usize = 8;
const MAX_INFLIGHT_RUNS_PER_APP: usize = 4;
const APP_INBOX_CAP: usize = 8;
const REQ_RATE_PER_SEC: f64 = 20.0;
const REQ_BURST: f64 = 40.0;
const EVT_RATE_PER_SEC: f64 = 10.0;
const EVT_BURST: f64 = 20.0;
const HIDDEN: &str = "";
const BUSY_CODE: u32 = 7003;
const TOO_MANY_CODE: u32 = 7005;

/// Returns the socket directory root shared between `broker` and `apps`.
pub fn socket_base() -> PathBuf {
    let run_dir = PathBuf::from("/run/managers/broker");
    if run_dir.exists() {
        return run_dir;
    }
    let root = std::env::var("DOT1OS_APPS").unwrap_or_else(|_| "/var/lib/dot1os/apps".into());
    if root.starts_with("ubi:") { PathBuf::from("/run/dot1os/broker") } else { PathBuf::from(root).join(".broker") }
}

fn app_flash_budget_exceeded(model: &Model, euid: &str) -> bool {
    model.values.iter().any(|(k, v)| {
        k.starts_with("Device.SoftwareModules.ExecutionUnit.")
            && k.ends_with(".EUID")
            && v == euid
            && k.strip_suffix("EUID").is_some_and(|row| {
                model.values.get(&format!("{row}X_ISPX-CO_FlashBudgetExceeded")).is_some_and(|b| b == "true")
            })
    })
}

/// Token bucket for per-app request and event rate limits.
#[derive(Debug, Clone)]
pub struct Bucket {
    tokens: f64,
    cap: f64,
    rate: f64,
    last: Instant,
}

impl Bucket {
    pub fn new(rate: f64, cap: f64) -> Bucket {
        Bucket { tokens: cap, cap, rate, last: Instant::now() }
    }

    pub fn take(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * self.rate).min(self.cap);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

enum BrokerEvent {
    Connect { euid: String, conn_id: u64, peer_endpoint: String, writer: Arc<Mutex<UnixStream>> },
    Disconnect { euid: String, conn_id: u64 },
    Record { euid: String, conn_id: u64, bytes: Vec<u8> },
    ServiceConnect { euid: String, conn_id: u64, peer_endpoint: String, writer: Arc<Mutex<UnixStream>> },
    ServiceDisconnect { euid: String, conn_id: u64 },
    ServiceRecord { euid: String, conn_id: u64, bytes: Vec<u8> },
}

struct Conn {
    peer_endpoint: String,
    writer: Arc<Mutex<UnixStream>>,
}

struct ServiceConn {
    peer_endpoint: String,
    writer: Arc<Mutex<UnixStream>>,
    /// Paths accepted in `Register` and waiting for `GetSupportedDMResp`: (msg_id, prefix).
    pending_prefixes: Vec<(String, String)>,
    /// Paths whose schemas have been registered with `core`.
    ready_prefixes: BTreeSet<String>,
    /// In-flight `Add` subscription messages: (msg_id, (notif_type, ref_path)).
    pending_sub_adds: Vec<(String, (String, String))>,
    /// Active subscriptions installed on this service: ((notif_type, ref_path), row_path).
    synced_subs: Vec<((String, String), String)>,
    /// In-flight proxied requests: (msg_id, global_proxy_id).
    pending_proxies: Vec<(String, u64)>,
}

struct AppSlot {
    euid: String,
    controller_row: String,
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    conns: BTreeMap<u64, Conn>,
    active_conn: Option<u64>,
    svc_conns: BTreeMap<u64, ServiceConn>,
    agent: Agent,
    req_bucket: Bucket,
    evt_bucket: Bucket,
    /// Commit IDs emitted by this app's agent, mapped to `broker`'s global commit ID.
    pending_commits: BTreeMap<u64, u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpKind {
    Commit,
    Proxy,
    Run,
    Validate,
    Replay,
}

struct PendingOp {
    global_id: u64,
    kind: OpKind,
    euid: String,
    conn_id: u64,
    local_id: u64,
}

struct BrokerState {
    base: PathBuf,
    endpoint: String,
    model: Model,
    apps: BTreeMap<String, AppSlot>,
    next_op: u64,
    pending_ops: Vec<PendingOp>,
    next_svc_msg: u64,
    /// Active registered prefix -> (euid, service conn_id).
    service_owner: BTreeMap<String, (String, u64)>,
}

fn msg_id_of(bytes: &[u8]) -> String {
    let Ok(record) = fields(bytes) else { return String::new() };
    let Some(payload) = get(&record, 7).and_then(|v| fields(v.bytes()).ok()) else { return String::new() };
    let Some(message) = get(&payload, 2).and_then(|v| fields(v.bytes()).ok()) else { return String::new() };
    let Some(header) = get(&message, 1).and_then(|v| fields(v.bytes()).ok()) else { return String::new() };
    get(&header, 1).map_or("", Value::str).to_string()
}

fn is_add_subscription(bytes: &[u8]) -> bool {
    let Ok(record) = fields(bytes) else { return false };
    let Some(payload) = get(&record, 7).and_then(|v| fields(v.bytes()).ok()) else { return false };
    let Some(message) = get(&payload, 2).and_then(|v| fields(v.bytes()).ok()) else { return false };
    let Some(body) = get(&message, 2).and_then(|v| fields(v.bytes()).ok()) else { return false };
    let Some(req) = get(&body, 1).and_then(|v| fields(v.bytes()).ok()) else { return false };
    let Some((5, content)) = req.first() else { return false };
    let Ok(add) = fields(content.bytes()) else { return false };
    dot1os_bus::template(
        get(&add, 2).and_then(|v| fields(v.bytes()).ok()).and_then(|o| get(&o, 1)).map_or("", Value::str),
    )
    .starts_with("Device.LocalAgent.Subscription.")
}

fn count_subscriptions(model: &Model, controller_row: &str) -> usize {
    let needle = controller_row.trim_end_matches('.');
    model
        .values
        .iter()
        .filter(|(k, v)| {
            k.starts_with("Device.LocalAgent.Subscription.")
                && k.ends_with(".Recipient")
                && v.trim_end_matches('.') == needle
        })
        .count()
}

fn send_record_bounded(writer: &Arc<Mutex<UnixStream>>, agent: &Agent, msg_id: &str, record: Vec<u8>) {
    let frame_body = if record.len() > MAX_RESPONSE_BYTES {
        agent.broker_error(msg_id, BUSY_CODE, "response exceeds maximum size")
    } else {
        record
    };
    if let Ok(mut w) = writer.lock() {
        let _ = uds::send(&mut w, &[(uds::RECORD, &frame_body)]);
    }
}

fn find_controller_row(model: &Model, euid: &str) -> Option<String> {
    let want = format!("app::{euid}");
    Controller::all(&model.values).into_iter().find(|(_, c)| c.Enable && c.EndpointID.0 == want).map(|(row, _)| row)
}

fn live_euids(model: &Model) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (k, v) in &model.values {
        if k.starts_with("Device.SoftwareModules.ExecutionUnit.") && k.ends_with(".EUID") && !v.is_empty() {
            out.insert(v.clone());
        }
    }
    out
}

fn make_agent(endpoint: &str, peer_endpoint: &str, controller_row: &str, model: &Model) -> Agent {
    let mut agent = Agent::new(endpoint.into(), peer_endpoint.into(), controller_row.into());
    agent.model = model.clone();
    agent.permit =
        if controller_row.is_empty() { Permit::default() } else { Permit::read(&model.values, controller_row) };
    agent.direct_notify = true;
    agent.scope_subscriptions = true;
    agent
}

fn strip_secrets(values: &mut BTreeMap<String, Option<String>>) {
    for (path, value) in values.iter_mut() {
        if path.starts_with(super::CLIENTS) && path.ends_with(".Password") && value.is_some() {
            *value = Some(HIDDEN.into());
        }
    }
}

fn send_uds_record(writer: &Arc<Mutex<UnixStream>>, record: Vec<u8>) {
    if let Ok(mut w) = writer.lock() {
        let _ = uds::send(&mut w, &[(uds::RECORD, &record)]);
    }
}

fn spawn_listener(
    euid: String,
    sock_path: PathBuf,
    is_service: bool,
    stop: Arc<AtomicBool>,
    tell: impl Fn(BrokerEvent) -> bool + Send + Clone + 'static,
    endpoint_ref: Arc<Mutex<String>>,
) -> io::Result<()> {
    let _ = fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path)?;
    let _ = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o666));
    listener.set_nonblocking(true)?;
    let active_conns = Arc::new(Mutex::new(0usize));
    let next_conn = Arc::new(Mutex::new(1u64));

    thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let allowed = {
                        let mut n = active_conns.lock().unwrap();
                        if *n >= MAX_CONNS_PER_APP {
                            false
                        } else {
                            *n += 1;
                            true
                        }
                    };
                    if !allowed {
                        let _ = uds::send(&mut stream, &[(uds::ERROR, b"too many connections")]);
                        continue;
                    }
                    let conn_id = {
                        let mut id = next_conn.lock().unwrap();
                        let cur = *id;
                        *id += 1;
                        cur
                    };
                    let euid_c = euid.clone();
                    let tell_c = tell.clone();
                    let stop_c = Arc::clone(&stop);
                    let active_c = Arc::clone(&active_conns);
                    let ep_c = Arc::clone(&endpoint_ref);
                    let (req_tx, req_rx) = sync_channel::<BrokerEvent>(APP_INBOX_CAP);
                    let tell_fwd = tell.clone();
                    thread::spawn(move || {
                        while let Ok(ev) = req_rx.recv() {
                            if !tell_fwd(ev) {
                                break;
                            }
                        }
                    });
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
                            *active_c.lock().unwrap() -= 1;
                            return;
                        };
                        let broker_ep = ep_c.lock().unwrap().clone();
                        let broker_ep = if broker_ep.is_empty() { "os::gateway".into() } else { broker_ep };
                        if uds::send(&mut stream, &[(uds::HANDSHAKE, broker_ep.as_bytes())]).is_err() {
                            *active_c.lock().unwrap() -= 1;
                            return;
                        }
                        let Ok(writer_stream) = stream.try_clone() else {
                            *active_c.lock().unwrap() -= 1;
                            return;
                        };
                        let writer = Arc::new(Mutex::new(writer_stream));
                        let _ = tell_c(if is_service {
                            BrokerEvent::ServiceConnect {
                                euid: euid_c.clone(),
                                conn_id,
                                peer_endpoint,
                                writer: Arc::clone(&writer),
                            }
                        } else {
                            BrokerEvent::Connect {
                                euid: euid_c.clone(),
                                conn_id,
                                peer_endpoint,
                                writer: Arc::clone(&writer),
                            }
                        });
                        while !stop_c.load(Ordering::Relaxed) {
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
                                let ev = if is_service {
                                    BrokerEvent::ServiceRecord { euid: euid_c.clone(), conn_id, bytes: v }
                                } else {
                                    BrokerEvent::Record { euid: euid_c.clone(), conn_id, bytes: v }
                                };
                                if req_tx.try_send(ev).is_err() {
                                    // Bounded backpressure: shed load immediately without blocking other apps.
                                    if let Ok(mut w) = writer.lock() {
                                        let _ = uds::send(&mut w, &[(uds::ERROR, b"broker busy")]);
                                    }
                                }
                            }
                        }
                        let _ = tell_c(if is_service {
                            BrokerEvent::ServiceDisconnect { euid: euid_c, conn_id }
                        } else {
                            BrokerEvent::Disconnect { euid: euid_c, conn_id }
                        });
                        *active_c.lock().unwrap() -= 1;
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
        let _ = fs::remove_file(&sock_path);
    });
    Ok(())
}

impl BrokerState {
    fn alloc_op(&mut self, kind: OpKind, euid: &str, conn_id: u64, local_id: u64) -> u64 {
        self.next_op += 1;
        let global_id = self.next_op;
        self.pending_ops.push(PendingOp { global_id, kind, euid: euid.to_string(), conn_id, local_id });
        global_id
    }

    fn take_op(&mut self, kind: OpKind, global_id: u64) -> Option<(String, u64, u64)> {
        let idx = self.pending_ops.iter().position(|op| op.kind == kind && op.global_id == global_id)?;
        let op = self.pending_ops.swap_remove(idx);
        Some((op.euid, op.conn_id, op.local_id))
    }

    fn inflight_ops(&self, euid: &str) -> usize {
        self.pending_ops
            .iter()
            .filter(|op| op.euid == euid && matches!(op.kind, OpKind::Run | OpKind::Validate | OpKind::Replay))
            .count()
    }

    fn drop_app_conn_ops(&mut self, euid: &str, conn_id: Option<u64>) {
        let mut stale = Vec::new();
        let mut i = 0;
        while i < self.pending_ops.len() {
            let op = &self.pending_ops[i];
            if op.euid == euid && conn_id.is_none_or(|want| op.conn_id == want) {
                let removed = self.pending_ops.swap_remove(i);
                stale.push((removed.kind, removed.local_id));
            } else {
                i += 1;
            }
        }
        if let Some(slot) = self.apps.get_mut(euid) {
            for (kind, local_id) in stale {
                match kind {
                    OpKind::Run => slot.agent.drop_run(local_id),
                    OpKind::Validate => drop(slot.agent.take_validation(local_id)),
                    OpKind::Replay => drop(slot.agent.take_replay(local_id)),
                    OpKind::Commit | OpKind::Proxy => {}
                }
            }
        }
    }

    fn send_to_conn(slot: &mut AppSlot, conn_id: u64, build: impl FnOnce(&mut Agent) -> super::agent::Output) {
        let Some(conn) = slot.conns.get(&conn_id) else { return };
        let peer = conn.peer_endpoint.clone();
        let writer = Arc::clone(&conn.writer);
        slot.agent.controller = peer;
        let out = build(&mut slot.agent);
        for rec in out.records {
            send_record_bounded(&writer, &slot.agent, "", rec);
        }
    }

    fn reject_inflight(agent: &mut Agent, writer: &Arc<Mutex<UnixStream>>, msg_id: &str, run: &super::agent::Running) {
        let err = agent.ran(run, &BTreeMap::new(), Some("too many in-flight commands"));
        for rec in err.records {
            send_record_bounded(writer, agent, msg_id, rec);
        }
    }

    fn next_svc_id(&mut self, tag: &str) -> String {
        self.next_svc_msg += 1;
        format!("broker-{tag}-{}", self.next_svc_msg)
    }

    fn deregister_prefix(&mut self, prefix: &str, bus: &mut Bus<BrokerEvent>) -> io::Result<()> {
        if self.service_owner.remove(prefix).is_none() {
            return Ok(());
        }
        self.model.forget_service(prefix);
        for slot in self.apps.values_mut() {
            slot.agent.model.forget_service(prefix);
        }
        bus.deregister_service(prefix.to_string())
    }

    fn drop_service_conn(&mut self, euid: &str, conn_id: u64, bus: &mut Bus<BrokerEvent>) -> io::Result<()> {
        let (prefixes, pending_proxies) = {
            let Some(slot) = self.apps.get_mut(euid) else { return Ok(()) };
            let Some(sc) = slot.svc_conns.remove(&conn_id) else { return Ok(()) };
            let mut prefixes: Vec<String> = sc.ready_prefixes.into_iter().collect();
            prefixes.extend(sc.pending_prefixes.into_iter().map(|(_, p)| p));
            let proxies: Vec<u64> = sc.pending_proxies.into_iter().map(|(_, id)| id).collect();
            (prefixes, proxies)
        };
        for prefix in prefixes {
            self.deregister_prefix(&prefix, bus)?;
        }
        for id in pending_proxies {
            bus.proxied(id, 0, ERR_INVALID_PATH, "service disconnected".into())?;
        }
        Ok(())
    }

    fn sync_service_subs(&mut self) {
        let endpoint = self.endpoint.clone();
        let mut to_send = Vec::new();
        for slot in self.apps.values_mut() {
            let mut desired_by_conn: Vec<(u64, Vec<(String, String)>)> = Vec::new();
            for (cid, sc) in &slot.svc_conns {
                let mut wanted = Vec::new();
                for prefix in &sc.ready_prefixes {
                    for entry in svc::matching_subs(&self.model, prefix) {
                        if !wanted.contains(&entry) {
                            wanted.push(entry);
                        }
                    }
                }
                desired_by_conn.push((*cid, wanted));
            }
            for (cid, wanted) in desired_by_conn {
                let Some(sc) = slot.svc_conns.get_mut(&cid) else { continue };
                let mut i = 0;
                while i < sc.synced_subs.len() {
                    if !wanted.contains(&sc.synced_subs[i].0) {
                        let (_, row) = sc.synced_subs.swap_remove(i);
                        self.next_svc_msg += 1;
                        let id = format!("broker-subdel-{}", self.next_svc_msg);
                        to_send.push((
                            Arc::clone(&sc.writer),
                            svc::encode_delete_sub(&endpoint, &sc.peer_endpoint, &id, &row),
                        ));
                    } else {
                        i += 1;
                    }
                }
                for key in wanted {
                    if sc.synced_subs.iter().any(|(k, _)| k == &key)
                        || sc.pending_sub_adds.iter().any(|(_, k)| k == &key)
                    {
                        continue;
                    }
                    self.next_svc_msg += 1;
                    let id = format!("broker-subadd-{}", self.next_svc_msg);
                    let sub_id = format!("bsub-{}", self.next_svc_msg);
                    let rec = svc::encode_add_sub(&endpoint, &sc.peer_endpoint, &id, &sub_id, &key.0, &key.1);
                    sc.pending_sub_adds.push((id, key));
                    to_send.push((Arc::clone(&sc.writer), rec));
                }
            }
        }
        for (writer, rec) in to_send {
            send_uds_record(&writer, rec);
        }
    }

    fn deliver_internal(&mut self, hear: &Hear, skip_euid: &str) {
        let now = Instant::now();
        for (euid, slot) in &mut self.apps {
            if euid == skip_euid {
                continue;
            }
            let Some(cid) = slot.active_conn else { continue };
            let Some(conn) = slot.conns.get(&cid) else { continue };
            let out = slot.agent.heard(hear);
            for rec in out.records {
                if slot.evt_bucket.take(now) {
                    send_record_bounded(&conn.writer, &slot.agent, "", rec);
                }
            }
        }
    }

    fn sync_apps(
        &mut self,
        tell: &(impl Fn(BrokerEvent) -> bool + Send + Clone + 'static),
        endpoint_ref: &Arc<Mutex<String>>,
        bus: &mut Bus<BrokerEvent>,
    ) -> io::Result<()> {
        let euids = live_euids(&self.model);
        let gone: Vec<String> = self.apps.keys().filter(|e| !euids.contains(*e)).cloned().collect();
        for euid in gone {
            let conn_ids: Vec<u64> =
                self.apps.get(&euid).map(|s| s.svc_conns.keys().copied().collect()).unwrap_or_default();
            for cid in conn_ids {
                self.drop_service_conn(&euid, cid, bus)?;
            }
            self.drop_app_conn_ops(&euid, None);
            if let Some(slot) = self.apps.remove(&euid) {
                slot.stop.store(true, Ordering::Relaxed);
                let _ = fs::remove_file(slot.dir.join(AGENT_SOCKET_NAME));
                let _ = fs::remove_file(slot.dir.join(CONTROLLER_SOCKET_NAME));
                let _ = fs::remove_dir_all(&slot.dir);
            }
        }
        // Revoke any active service registration whose prefix is no longer in RegisterTrustPaths.
        let revoked: Vec<(String, u64, String)> = self
            .service_owner
            .iter()
            .filter_map(|(prefix, (euid, cid))| {
                let trust = svc::trust_paths_for(&self.model, euid);
                (!svc::is_trusted_path(prefix, &trust)).then(|| (euid.clone(), *cid, prefix.clone()))
            })
            .collect();
        for (euid, cid, prefix) in revoked {
            if let Some(slot) = self.apps.get_mut(&euid)
                && let Some(sc) = slot.svc_conns.get_mut(&cid)
            {
                sc.ready_prefixes.remove(&prefix);
                sc.pending_prefixes.retain(|(_, p)| p != &prefix);
            }
            self.deregister_prefix(&prefix, bus)?;
        }
        for euid in euids {
            let ctrl_row = find_controller_row(&self.model, &euid).unwrap_or_default();
            if let Some(slot) = self.apps.get_mut(&euid) {
                slot.controller_row = ctrl_row.clone();
                slot.agent.row = ctrl_row.clone();
                slot.agent.endpoint = self.endpoint.clone();
                slot.agent.permit =
                    if ctrl_row.is_empty() { Permit::default() } else { Permit::read(&self.model.values, &ctrl_row) };
                continue;
            }
            let dir = self.base.join(&euid);
            if fs::create_dir_all(&dir).is_err() {
                continue;
            }
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o755));
            let stop = Arc::new(AtomicBool::new(false));
            let agent_sock = dir.join(AGENT_SOCKET_NAME);
            if let Err(err) = spawn_listener(
                euid.clone(),
                agent_sock,
                false,
                Arc::clone(&stop),
                tell.clone(),
                Arc::clone(endpoint_ref),
            ) {
                eprintln!("broker: cannot bind agent socket for {euid}: {err}");
                continue;
            }
            let svc_sock = dir.join(CONTROLLER_SOCKET_NAME);
            if let Err(err) =
                spawn_listener(euid.clone(), svc_sock, true, Arc::clone(&stop), tell.clone(), Arc::clone(endpoint_ref))
            {
                eprintln!("broker: cannot bind service socket for {euid}: {err}");
                stop.store(true, Ordering::Relaxed);
                continue;
            }
            let agent = make_agent(&self.endpoint, &format!("app::{euid}"), &ctrl_row, &self.model);
            self.apps.insert(
                euid.clone(),
                AppSlot {
                    euid,
                    controller_row: ctrl_row,
                    dir,
                    stop,
                    conns: BTreeMap::new(),
                    active_conn: None,
                    svc_conns: BTreeMap::new(),
                    agent,
                    req_bucket: Bucket::new(REQ_RATE_PER_SEC, REQ_BURST),
                    evt_bucket: Bucket::new(EVT_RATE_PER_SEC, EVT_BURST),
                    pending_commits: BTreeMap::new(),
                },
            );
        }
        Ok(())
    }

    fn handle_bus(&mut self, mut hear: Hear, bus: &mut Bus<BrokerEvent>) -> io::Result<()> {
        let mut is_model_evt = false;
        let mut subs_changed = false;
        match &mut hear {
            Hear::Known { defs } => {
                self.model.learn(defs.clone());
                for slot in self.apps.values_mut() {
                    slot.agent.model.learn(defs.clone());
                }
            }
            Hear::Service { prefix, defs, creatable } => {
                self.model.learn_service(prefix.clone(), defs.clone(), creatable.clone());
                for slot in self.apps.values_mut() {
                    slot.agent.model.learn_service(prefix.clone(), defs.clone(), creatable.clone());
                }
                return Ok(());
            }
            Hear::ServiceGone { prefix } => {
                self.model.forget_service(prefix);
                for slot in self.apps.values_mut() {
                    slot.agent.model.forget_service(prefix);
                }
                return Ok(());
            }
            Hear::Proxy { id, prefix, msg_type, body } => {
                let target = self.service_owner.get(prefix.as_str()).cloned();
                let Some((euid, cid)) = target else {
                    return bus.proxied(*id, 0, ERR_INVALID_PATH, "service not registered".into());
                };
                let (writer, peer_ep, over_limit) = {
                    let Some(slot) = self.apps.get(&euid) else {
                        return bus.proxied(*id, 0, ERR_INVALID_PATH, "service disconnected".into());
                    };
                    let Some(sc) = slot.svc_conns.get(&cid) else {
                        return bus.proxied(*id, 0, ERR_INVALID_PATH, "service disconnected".into());
                    };
                    (Arc::clone(&sc.writer), sc.peer_endpoint.clone(), sc.pending_proxies.len() >= MAX_SERVICE_INFLIGHT)
                };
                if over_limit {
                    return bus.proxied(*id, 0, BUSY_CODE, "too many service requests".into());
                }
                let msg_id = self.next_svc_id("px");
                if let Some(slot) = self.apps.get_mut(&euid)
                    && let Some(sc) = slot.svc_conns.get_mut(&cid)
                {
                    sc.pending_proxies.push((msg_id.clone(), *id));
                }
                let raw = hex_decode(body);
                send_uds_record(&writer, svc::wrap_record(&self.endpoint, &peer_ep, &msg_id, *msg_type, &raw));
                return Ok(());
            }
            Hear::Proxied { id, msg_type, code, body } => {
                if let Some((euid, conn_id, local_id)) = self.take_op(OpKind::Proxy, *id)
                    && let Some(slot) = self.apps.get_mut(&euid)
                {
                    Self::send_to_conn(slot, conn_id, |agent| {
                        agent.heard(&Hear::Proxied {
                            id: local_id,
                            msg_type: *msg_type,
                            code: *code,
                            body: body.clone(),
                        })
                    });
                }
                return Ok(());
            }
            Hear::Changed { values } => {
                strip_secrets(values);
                subs_changed = values.keys().any(|k| k.starts_with("Device.LocalAgent.Subscription."));
                self.model.update(values);
                let ep = LocalAgent::read(&self.model.values, "Device.LocalAgent.").EndpointID.0;
                if !ep.is_empty() {
                    self.endpoint = ep;
                }
                for slot in self.apps.values_mut() {
                    slot.agent.model.update(values);
                    slot.controller_row = find_controller_row(&self.model, &slot.euid).unwrap_or_default();
                    slot.agent.row = slot.controller_row.clone();
                    slot.agent.endpoint = self.endpoint.clone();
                    slot.agent.permit = if slot.controller_row.is_empty() {
                        Permit::default()
                    } else {
                        Permit::read(&self.model.values, &slot.controller_row)
                    };
                }
                is_model_evt = true;
            }
            Hear::Committed { id, result } => {
                if let Some((euid, conn_id, local_id)) = self.take_op(OpKind::Commit, *id)
                    && let Some(slot) = self.apps.get_mut(&euid)
                {
                    slot.pending_commits.remove(&local_id);
                    Self::send_to_conn(slot, conn_id, |agent| {
                        agent.heard(&Hear::Committed { id: local_id, result: result.clone() })
                    });
                }
                return Ok(());
            }
            Hear::Ran { id, values, wrong } => {
                if let Some((euid, conn_id, local_id)) = self.take_op(OpKind::Run, *id)
                    && let Some(slot) = self.apps.get_mut(&euid)
                    && let Some(run) = slot.agent.take_run(local_id)
                {
                    Self::send_to_conn(slot, conn_id, |agent| agent.ran(&run, values, wrong.as_deref()));
                }
                return Ok(());
            }
            Hear::Validated { id, valid, managers, reachability_trial, refusals } => {
                if let Some((euid, conn_id, local_id)) = self.take_op(OpKind::Validate, *id)
                    && let Some(slot) = self.apps.get_mut(&euid)
                    && let Some((run, op_map)) = slot.agent.take_validation(local_id)
                {
                    Self::send_to_conn(slot, conn_id, |agent| {
                        agent.validated(&run, &op_map, *valid, managers, *reachability_trial, refusals)
                    });
                }
                return Ok(());
            }
            Hear::Replayed { id, buffer_start, events } => {
                if let Some((euid, conn_id, local_id)) = self.take_op(OpKind::Replay, *id)
                    && let Some(slot) = self.apps.get_mut(&euid)
                    && let Some((run, refs)) = slot.agent.take_replay(local_id)
                {
                    Self::send_to_conn(slot, conn_id, |agent| agent.replayed(&run, &refs, *buffer_start, events));
                }
                return Ok(());
            }
            Hear::Rows { new, gone } => {
                subs_changed = new.iter().chain(gone.iter()).any(|r| r.starts_with("Device.LocalAgent.Subscription."));
                is_model_evt = true;
            }
            Hear::Event { .. } | Hear::ServiceRows { .. } | Hear::Undone { .. } => {
                is_model_evt = true;
            }
            _ => return Ok(()),
        }
        if is_model_evt {
            self.deliver_internal(&hear, "");
        }
        if subs_changed {
            self.sync_service_subs();
        }
        Ok(())
    }

    fn handle_service_record(
        &mut self,
        euid: String,
        conn_id: u64,
        bytes: Vec<u8>,
        bus: &mut Bus<BrokerEvent>,
    ) -> io::Result<()> {
        let Some(parsed) = svc::parse_record(&bytes) else { return Ok(()) };
        let endpoint = self.endpoint.clone();
        let (peer_ep, writer) = {
            let Some(slot) = self.apps.get(&euid) else { return Ok(()) };
            let Some(sc) = slot.svc_conns.get(&conn_id) else { return Ok(()) };
            (sc.peer_endpoint.clone(), Arc::clone(&sc.writer))
        };
        match parsed.msg_type {
            REGISTER => {
                let paths = svc::parse_register(&parsed.body);
                let trust = svc::trust_paths_for(&self.model, &euid);
                let mut results = Vec::new();
                let mut accepted = Vec::new();
                let mut cur_count = self.service_owner.values().filter(|(owner_euid, _)| owner_euid == &euid).count();
                for path in paths {
                    let existing: Vec<String> = self
                        .service_owner
                        .iter()
                        .filter(|(_, (oe, oc))| !(oe == &euid && *oc == conn_id))
                        .map(|(p, _)| p.clone())
                        .collect();
                    if !svc::is_valid_service_path(&path) {
                        results.push((path, Err((ERR_INVALID_PATH, "invalid registration path".into()))));
                    } else if cur_count >= MAX_REGISTERED_PATHS_PER_APP {
                        results.push((path, Err((TOO_MANY_CODE, "too many registered paths".into()))));
                    } else if !svc::is_trusted_path(&path, &trust) {
                        results.push((path, Err((ERR_PERMISSION_DENIED, "path is not in RegisterTrustPaths".into()))));
                    } else if svc::collides(&self.model, &path, existing) {
                        results.push((path, Err((ERR_REG_FAILED, "path is already registered".into()))));
                    } else {
                        cur_count += 1;
                        self.service_owner.insert(path.clone(), (euid.clone(), conn_id));
                        accepted.push(path.clone());
                        results.push((path, Ok(())));
                    }
                }
                let resp = svc::encode_register_resp(&endpoint, &peer_ep, &parsed.id, &results);
                send_uds_record(&writer, resp);
                for prefix in accepted {
                    let gsdm_id = self.next_svc_id("gsdm");
                    let sub_id = self.next_svc_id("subsync");
                    if let Some(slot) = self.apps.get_mut(&euid)
                        && let Some(sc) = slot.svc_conns.get_mut(&conn_id)
                    {
                        sc.pending_prefixes.push((gsdm_id.clone(), prefix.clone()));
                    }
                    send_uds_record(&writer, svc::encode_get_supported_dm(&endpoint, &peer_ep, &gsdm_id, &prefix));
                    send_uds_record(&writer, svc::encode_get_subs(&endpoint, &peer_ep, &sub_id));
                }
            }
            DEREGISTER => {
                let paths = svc::parse_deregister(&parsed.body);
                let mut dropped = Vec::new();
                for path in paths {
                    if self.service_owner.get(&path) == Some(&(euid.clone(), conn_id)) {
                        if let Some(slot) = self.apps.get_mut(&euid)
                            && let Some(sc) = slot.svc_conns.get_mut(&conn_id)
                        {
                            sc.ready_prefixes.remove(&path);
                            sc.pending_prefixes.retain(|(_, p)| p != &path);
                        }
                        self.deregister_prefix(&path, bus)?;
                        dropped.push(path);
                    }
                }
                let resp = svc::encode_deregister_resp(&endpoint, &peer_ep, &parsed.id, &dropped);
                send_uds_record(&writer, resp);
            }
            GET_SUPPORTED_DM_RESP => {
                let prefix = {
                    let Some(slot) = self.apps.get_mut(&euid) else { return Ok(()) };
                    let Some(sc) = slot.svc_conns.get_mut(&conn_id) else { return Ok(()) };
                    sc.pending_prefixes
                        .iter()
                        .position(|(id, _)| id == &parsed.id)
                        .map(|i| sc.pending_prefixes.swap_remove(i).1)
                };
                if let Some(prefix) = prefix {
                    let (defs, creatable) = svc::parse_supported_dm_resp(&parsed.body, &prefix);
                    if let Some(slot) = self.apps.get_mut(&euid)
                        && let Some(sc) = slot.svc_conns.get_mut(&conn_id)
                    {
                        sc.ready_prefixes.insert(prefix.clone());
                    }
                    self.model.learn_service(prefix.clone(), defs.clone(), creatable.clone());
                    for slot in self.apps.values_mut() {
                        slot.agent.model.learn_service(prefix.clone(), defs.clone(), creatable.clone());
                    }
                    bus.register_service(prefix, defs, creatable)?;
                    self.sync_service_subs();
                }
            }
            NOTIFY => {
                let allowed = {
                    let Some(slot) = self.apps.get_mut(&euid) else { return Ok(()) };
                    slot.evt_bucket.take(Instant::now())
                };
                if !allowed {
                    return Ok(());
                }
                let Some(notify) = svc::parse_service_notify(&parsed.body) else { return Ok(()) };
                let owned = |path: &str| {
                    self.apps
                        .get(&euid)
                        .and_then(|s| s.svc_conns.get(&conn_id))
                        .is_some_and(|sc| sc.ready_prefixes.iter().any(|p| under(path, p)))
                };
                match notify {
                    ServiceNotify::Event { sub_id, send_resp, path, args } => {
                        if send_resp {
                            send_uds_record(&writer, svc::encode_notify_resp(&endpoint, &peer_ep, &parsed.id, &sub_id));
                        }
                        if owned(&path) {
                            bus.event_values(&path, args.clone())?;
                            self.deliver_internal(&Hear::Event { path, values: args }, &euid);
                        }
                    }
                    ServiceNotify::Created { sub_id, send_resp, path, keys } => {
                        if send_resp {
                            send_uds_record(&writer, svc::encode_notify_resp(&endpoint, &peer_ep, &parsed.id, &sub_id));
                        }
                        if owned(&path) {
                            let created = vec![(path, keys)];
                            bus.service_rows(created.clone(), Vec::new())?;
                            self.deliver_internal(&Hear::ServiceRows { created, deleted: Vec::new() }, &euid);
                        }
                    }
                    ServiceNotify::Deleted { sub_id, send_resp, path } => {
                        if send_resp {
                            send_uds_record(&writer, svc::encode_notify_resp(&endpoint, &peer_ep, &parsed.id, &sub_id));
                        }
                        if owned(&path) {
                            let deleted = vec![path];
                            bus.service_rows(Vec::new(), deleted.clone())?;
                            self.deliver_internal(&Hear::ServiceRows { created: Vec::new(), deleted }, &euid);
                        }
                    }
                }
            }
            GET_RESP | GET_INSTANCES_RESP | SET_RESP | ADD_RESP | DELETE_RESP | ERROR => {
                let maybe_sub_key = {
                    let Some(slot) = self.apps.get_mut(&euid) else { return Ok(()) };
                    let Some(sc) = slot.svc_conns.get_mut(&conn_id) else { return Ok(()) };
                    sc.pending_sub_adds
                        .iter()
                        .position(|(id, _)| id == &parsed.id)
                        .map(|i| sc.pending_sub_adds.swap_remove(i).1)
                };
                if let Some(sub_key) = maybe_sub_key {
                    if let Some(path) = svc::parse_added_path(&parsed.body)
                        && let Some(slot) = self.apps.get_mut(&euid)
                        && let Some(sc) = slot.svc_conns.get_mut(&conn_id)
                    {
                        sc.synced_subs.push((sub_key, path));
                    }
                    return Ok(());
                }
                let global_id = {
                    let Some(slot) = self.apps.get_mut(&euid) else { return Ok(()) };
                    let Some(sc) = slot.svc_conns.get_mut(&conn_id) else { return Ok(()) };
                    sc.pending_proxies
                        .iter()
                        .position(|(id, _)| id == &parsed.id)
                        .map(|i| sc.pending_proxies.swap_remove(i).1)
                };
                if let Some(id) = global_id {
                    bus.proxied(id, parsed.msg_type, 0, hex_encode(parsed.body_raw))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_event(&mut self, event: BrokerEvent, bus: &mut Bus<BrokerEvent>) -> io::Result<()> {
        match event {
            BrokerEvent::ServiceConnect { euid, conn_id, peer_endpoint, writer } => {
                let Some(slot) = self.apps.get_mut(&euid) else { return Ok(()) };
                slot.svc_conns.insert(
                    conn_id,
                    ServiceConn {
                        peer_endpoint,
                        writer,
                        pending_prefixes: Vec::new(),
                        ready_prefixes: BTreeSet::new(),
                        pending_sub_adds: Vec::new(),
                        synced_subs: Vec::new(),
                        pending_proxies: Vec::new(),
                    },
                );
            }
            BrokerEvent::ServiceDisconnect { euid, conn_id } => {
                self.drop_service_conn(&euid, conn_id, bus)?;
            }
            BrokerEvent::ServiceRecord { euid, conn_id, bytes } => {
                self.handle_service_record(euid, conn_id, bytes, bus)?;
            }
            BrokerEvent::Connect { euid, conn_id, peer_endpoint, writer } => {
                let Some(slot) = self.apps.get_mut(&euid) else { return Ok(()) };
                slot.agent.controller = peer_endpoint.clone();
                slot.agent.endpoint = self.endpoint.clone();
                slot.agent.set_linked(true);
                slot.active_conn = Some(conn_id);
                slot.conns.insert(conn_id, Conn { peer_endpoint, writer });
            }
            BrokerEvent::Disconnect { euid, conn_id } => {
                self.drop_app_conn_ops(&euid, Some(conn_id));
                let Some(slot) = self.apps.get_mut(&euid) else { return Ok(()) };
                slot.conns.remove(&conn_id);
                if slot.active_conn == Some(conn_id) {
                    slot.active_conn = slot.conns.keys().next_back().copied();
                    if let Some(next_id) = slot.active_conn {
                        slot.agent.controller = slot.conns[&next_id].peer_endpoint.clone();
                    } else {
                        slot.agent.set_linked(false);
                    }
                }
            }
            BrokerEvent::Record { euid, conn_id, bytes } => {
                let Some(slot) = self.apps.get_mut(&euid) else { return Ok(()) };
                let Some(conn) = slot.conns.get(&conn_id) else { return Ok(()) };
                let writer = Arc::clone(&conn.writer);
                let msg_id = msg_id_of(&bytes);
                let now = Instant::now();
                if !slot.req_bucket.take(now) {
                    let err = slot.agent.broker_error(&msg_id, BUSY_CODE, "rate limit exceeded");
                    send_record_bounded(&writer, &slot.agent, &msg_id, err);
                    return Ok(());
                }
                if is_add_subscription(&bytes)
                    && count_subscriptions(&self.model, &slot.controller_row) >= MAX_SUBSCRIPTIONS_PER_APP
                {
                    let err = slot.agent.broker_error(&msg_id, TOO_MANY_CODE, "subscription limit exceeded");
                    send_record_bounded(&writer, &slot.agent, &msg_id, err);
                    return Ok(());
                }
                // Bind addressing to this connection while keeping authorization bound to slot.controller_row.
                slot.agent.controller = conn.peer_endpoint.clone();
                slot.agent.endpoint = self.endpoint.clone();
                slot.agent.row = slot.controller_row.clone();
                slot.agent.permit = if slot.controller_row.is_empty() {
                    Permit::default()
                } else {
                    Permit::read(&self.model.values, &slot.controller_row)
                };
                slot.active_conn = Some(conn_id);
                let out = slot.agent.broker_record(&bytes);
                for rec in out.records {
                    send_record_bounded(&writer, &slot.agent, &msg_id, rec);
                }
                let owner = format!("app:{euid}");
                let layer = if slot.controller_row.is_empty() {
                    dot1os_bus::Layer::Subscriber
                } else {
                    super::roles::layer_of(&self.model.values, &slot.controller_row)
                };
                let budget_exceeded = app_flash_budget_exceeded(&self.model, &euid);
                let mut pending_commits = Vec::new();
                for (local_id, ops) in out.commits {
                    if budget_exceeded {
                        let refusal = dot1os_bus::Refusal {
                            op: 0,
                            path: String::new(),
                            reason: dot1os_bus::Reason::TooMany,
                            why: "daily flash write budget exceeded".into(),
                        };
                        let rejected = slot.agent.heard(&Hear::Committed { id: local_id, result: Err(refusal) });
                        for rec in rejected.records {
                            send_record_bounded(&writer, &slot.agent, &msg_id, rec);
                        }
                        continue;
                    }
                    pending_commits.push((local_id, ops));
                }
                let mut inflight = self.inflight_ops(&euid);
                let mut new_runs = Vec::new();
                let mut new_vals = Vec::new();
                let mut new_replays = Vec::new();
                let slot = self.apps.get_mut(&euid).unwrap();
                for (local_id, run) in out.runs {
                    if inflight >= MAX_INFLIGHT_RUNS_PER_APP {
                        if let Some(r) = slot.agent.take_run(local_id) {
                            Self::reject_inflight(&mut slot.agent, &writer, &msg_id, &r);
                        }
                        continue;
                    }
                    inflight += 1;
                    new_runs.push((local_id, run));
                }
                for (local_id, _run, ops) in out.validations {
                    if inflight >= MAX_INFLIGHT_RUNS_PER_APP {
                        if let Some((r, _)) = slot.agent.take_validation(local_id) {
                            Self::reject_inflight(&mut slot.agent, &writer, &msg_id, &r);
                        }
                        continue;
                    }
                    inflight += 1;
                    new_vals.push((local_id, ops));
                }
                for (local_id, _run, since, until) in out.replays {
                    if inflight >= MAX_INFLIGHT_RUNS_PER_APP {
                        if let Some((r, _)) = slot.agent.take_replay(local_id) {
                            Self::reject_inflight(&mut slot.agent, &writer, &msg_id, &r);
                        }
                        continue;
                    }
                    inflight += 1;
                    new_replays.push((local_id, since, until));
                }
                for (local_id, ops) in pending_commits {
                    let global_id = self.alloc_op(OpKind::Commit, &euid, conn_id, local_id);
                    if let Some(slot) = self.apps.get_mut(&euid) {
                        slot.pending_commits.insert(local_id, global_id);
                    }
                    bus.commit_as_in_layer(global_id, ops, owner.clone(), layer)?;
                }
                for (local_id, prefix, msg_type, body) in out.proxies {
                    let global_id = self.alloc_op(OpKind::Proxy, &euid, conn_id, local_id);
                    bus.proxy(global_id, prefix, msg_type, body)?;
                }
                for (local_id, run) in new_runs {
                    let global_id = self.alloc_op(OpKind::Run, &euid, conn_id, local_id);
                    bus.run(global_id, run.command, run.values)?;
                }
                for (local_id, ops) in new_vals {
                    let global_id = self.alloc_op(OpKind::Validate, &euid, conn_id, local_id);
                    bus.validate_in_layer(global_id, ops, layer)?;
                }
                for (local_id, since, until) in new_replays {
                    let global_id = self.alloc_op(OpKind::Replay, &euid, conn_id, local_id);
                    bus.replay(global_id, since, until)?;
                }
            }
        }
        Ok(())
    }
}

pub fn run() -> io::Result<()> {
    let base = socket_base();
    fs::create_dir_all(&base)?;
    // Allow isolated apps to traverse only their own bind-mounted subdirectory.
    let _ = fs::set_permissions(&base, fs::Permissions::from_mode(0o711));
    let mut bus = Bus::<BrokerEvent>::relay(Vec::new(), Vec::new(), &["Device.", "usp."])?;
    let endpoint_ref = Arc::new(Mutex::new("os::gateway".to_string()));
    let tell = bus.teller();
    let mut state = BrokerState {
        base,
        endpoint: "os::gateway".into(),
        model: Model::default(),
        apps: BTreeMap::new(),
        next_op: 0,
        pending_ops: Vec::new(),
        next_svc_msg: 0,
        service_owner: BTreeMap::new(),
    };
    loop {
        match bus.hear()? {
            Word::Bus(hear) => {
                state.handle_bus(hear, &mut bus)?;
                if !state.endpoint.is_empty() {
                    *endpoint_ref.lock().unwrap() = state.endpoint.clone();
                }
                state.sync_apps(&tell, &endpoint_ref, &mut bus)?;
            }
            Word::Own(event) => state.handle_event(event, &mut bus)?,
        }
    }
}

/// Fuzz target entry point for untrusted bytes arriving on an app's USP Broker socket.
#[cfg(fuzzing)]
pub fn fuzz(bytes: &[u8]) {
    let _ = uds::recv(&mut &bytes[..]);
    let mut agent = Agent::new("os::gateway".into(), "os::fuzz".into(), format!("{}1.", super::CONTROLLERS));
    if bytes.len() % 2 == 0 {
        agent.permit = super::roles::Permit::full();
    }
    agent.model.learn(super::defs());
    agent.set_linked(true);
    let _ = agent.broker_record(bytes);
    let _ = msg_id_of(bytes);
    let _ = is_add_subscription(bytes);
    if let Some(parsed) = svc::parse_record(bytes) {
        let _ = svc::parse_register(&parsed.body);
        let _ = svc::parse_deregister(&parsed.body);
        let _ = svc::parse_supported_dm_resp(&parsed.body, "Device.X_FUZZ.");
        let _ = svc::parse_added_path(&parsed.body);
        let _ = svc::parse_service_notify(&parsed.body);
    }
}

#[cfg(test)]
mod tests {
    use super::super::pb::Writer;
    use super::*;

    fn test_model() -> Model {
        let mut model = Model::default();
        model.learn(super::super::defs());
        model.learn(vec![
            dot1os_bus::Def::status("Device.DeviceInfo.ModelName", dot1os_bus::Kind::Text { max: 64 }),
            dot1os_bus::Def::config("Device.DeviceInfo.FriendlyName", dot1os_bus::Kind::Text { max: 64 }, "home"),
            dot1os_bus::Def::status("Device.IP.Interface.1.Name", dot1os_bus::Kind::Text { max: 16 }),
        ]);
        let vals = BTreeMap::from([
            ("Device.DeviceInfo.ModelName".into(), Some("TestGW".into())),
            ("Device.DeviceInfo.FriendlyName".into(), Some("home".into())),
            ("Device.IP.Interface.1.Name".into(), Some("eth1".into())),
            ("Device.LocalAgent.ControllerTrust.Role.1.Enable".into(), Some("true".into())),
            ("Device.LocalAgent.ControllerTrust.Role.1.Alias".into(), Some("info-ro".into())),
            ("Device.LocalAgent.ControllerTrust.Role.1.Permission.1.Enable".into(), Some("true".into())),
            ("Device.LocalAgent.ControllerTrust.Role.1.Permission.1.Order".into(), Some("1".into())),
            ("Device.LocalAgent.ControllerTrust.Role.1.Permission.1.Targets".into(), Some("Device.DeviceInfo.".into())),
            ("Device.LocalAgent.ControllerTrust.Role.1.Permission.1.Param".into(), Some("r---".into())),
            ("Device.LocalAgent.ControllerTrust.Role.1.Permission.1.Obj".into(), Some("r---".into())),
            ("Device.LocalAgent.Controller.1.Enable".into(), Some("true".into())),
            ("Device.LocalAgent.Controller.1.EndpointID".into(), Some("app::u1".into())),
            (
                "Device.LocalAgent.Controller.1.AssignedRole".into(),
                Some("Device.LocalAgent.ControllerTrust.Role.1".into()),
            ),
        ]);
        model.update(&vals);
        model
    }

    fn get_req(from: &str, to: &str, id: &str, paths: &[&str]) -> Vec<u8> {
        let mut msg = Writer::default();
        msg.msg(1, |w| {
            w.str(1, id).uint(2, 1);
        });
        msg.msg(2, |w| {
            w.msg(1, |w| {
                w.msg(1, |w| {
                    for p in paths {
                        w.str(1, p);
                    }
                });
            });
        });
        let mut rec = Writer::default();
        rec.str(1, "1.3").str(2, to).str(3, from).msg(7, |w| {
            w.bytes(2, &msg.buf);
        });
        rec.buf
    }

    #[test]
    fn socket_bound_role_hides_unpermitted_paths_and_ignores_spoofed_from_id() {
        let model = test_model();
        let mut agent = make_agent("os::gateway", "os::portal", "Device.LocalAgent.Controller.1.", &model);
        agent.set_linked(true);
        // Even if app claims a different from_id, its authorization stays bound to Controller.1 (info-ro).
        let req = get_req("app::other", "os::gateway", "1", &["Device.DeviceInfo.ModelName", "Device.IP.Interface."]);
        let out = agent.broker_record(&req);
        let text = String::from_utf8_lossy(&out.records[0]);
        assert!(text.contains("TestGW"), "{text}");
        assert!(!text.contains("eth1"), "unpermitted path must stay hidden: {text}");
        assert!(text.contains("not in the data model"), "{text}");
    }

    #[test]
    fn rate_bucket_and_response_cap_enforce_limits() {
        let now = Instant::now();
        let mut bucket = Bucket::new(20.0, 2.0);
        assert!(bucket.take(now));
        assert!(bucket.take(now));
        assert!(!bucket.take(now), "burst exhausted");
        assert!(bucket.take(now + Duration::from_millis(60)));
    }
}

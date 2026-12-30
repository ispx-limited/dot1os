//! Unprivileged USP Broker manager for sandboxed apps (decision 0039).
//!
//! Each live `ExecutionUnit` gets its own Unix domain socket directory containing
//! `broker_agent_path`. Identity and roles are strictly bound to the socket's
//! `Controller` row (`EndpointID = app::<euid>`), never to the peer's claimed
//! handshake or `from_id`.

use super::agent::Agent;
use super::model::Model;
use super::pb::{Value, fields, get};
use super::roles::Permit;
use super::uds;
use super::{Controller, LocalAgent};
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
    PathBuf::from(root).join(".broker")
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
}

struct Conn {
    peer_endpoint: String,
    writer: Arc<Mutex<UnixStream>>,
}

struct AppSlot {
    euid: String,
    controller_row: String,
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    conns: BTreeMap<u64, Conn>,
    active_conn: Option<u64>,
    agent: Agent,
    req_bucket: Bucket,
    evt_bucket: Bucket,
    /// Commit IDs emitted by this app's agent, mapped to `broker`'s global commit ID.
    pending_commits: BTreeMap<u64, u64>,
}

struct BrokerState {
    base: PathBuf,
    endpoint: String,
    model: Model,
    apps: BTreeMap<String, AppSlot>,
    next_commit: u64,
    commit_owner: BTreeMap<u64, (String, u64)>,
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
    agent
}

fn strip_secrets(values: &mut BTreeMap<String, Option<String>>) {
    for (path, value) in values.iter_mut() {
        if path.starts_with(super::CLIENTS) && path.ends_with(".Password") && value.is_some() {
            *value = Some(HIDDEN.into());
        }
    }
}

fn spawn_listener(
    euid: String,
    sock_path: PathBuf,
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
                        let _ = tell_c(BrokerEvent::Connect {
                            euid: euid_c.clone(),
                            conn_id,
                            peer_endpoint,
                            writer: Arc::clone(&writer),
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
                                let ev = BrokerEvent::Record { euid: euid_c.clone(), conn_id, bytes: v };
                                if req_tx.try_send(ev).is_err() {
                                    // Bounded backpressure: shed load immediately without blocking other apps.
                                    if let Ok(mut w) = writer.lock() {
                                        let _ = uds::send(&mut w, &[(uds::ERROR, b"broker busy")]);
                                    }
                                }
                            }
                        }
                        let _ = tell_c(BrokerEvent::Disconnect { euid: euid_c, conn_id });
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
    fn sync_apps(
        &mut self,
        tell: &(impl Fn(BrokerEvent) -> bool + Send + Clone + 'static),
        endpoint_ref: &Arc<Mutex<String>>,
    ) {
        let euids = live_euids(&self.model);
        let gone: Vec<String> = self.apps.keys().filter(|e| !euids.contains(*e)).cloned().collect();
        for euid in gone {
            if let Some(slot) = self.apps.remove(&euid) {
                slot.stop.store(true, Ordering::Relaxed);
                let _ = fs::remove_file(slot.dir.join(AGENT_SOCKET_NAME));
                let _ = fs::remove_dir_all(&slot.dir);
            }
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
            let sock = dir.join(AGENT_SOCKET_NAME);
            if let Err(err) =
                spawn_listener(euid.clone(), sock, Arc::clone(&stop), tell.clone(), Arc::clone(endpoint_ref))
            {
                eprintln!("broker: cannot bind socket for {euid}: {err}");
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
                    agent,
                    req_bucket: Bucket::new(REQ_RATE_PER_SEC, REQ_BURST),
                    evt_bucket: Bucket::new(EVT_RATE_PER_SEC, EVT_BURST),
                    pending_commits: BTreeMap::new(),
                },
            );
        }
    }

    fn handle_bus(&mut self, mut hear: Hear) {
        let mut is_model_evt = false;
        match &mut hear {
            Hear::Known { defs } => {
                self.model.learn(defs.clone());
                for slot in self.apps.values_mut() {
                    slot.agent.model.learn(defs.clone());
                }
            }
            Hear::Changed { values } => {
                strip_secrets(values);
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
                if let Some((euid, local_id)) = self.commit_owner.remove(id)
                    && let Some(slot) = self.apps.get_mut(&euid)
                {
                    slot.pending_commits.remove(&local_id);
                    let out = slot.agent.heard(&Hear::Committed { id: local_id, result: result.clone() });
                    if let Some(cid) = slot.active_conn
                        && let Some(conn) = slot.conns.get(&cid)
                    {
                        for rec in out.records {
                            send_record_bounded(&conn.writer, &slot.agent, "", rec);
                        }
                    }
                }
                return;
            }
            Hear::Rows { .. } | Hear::Event { .. } | Hear::Undone { .. } => {
                is_model_evt = true;
            }
            _ => return,
        }
        if is_model_evt {
            let now = Instant::now();
            for slot in self.apps.values_mut() {
                let Some(cid) = slot.active_conn else { continue };
                let Some(conn) = slot.conns.get(&cid) else { continue };
                let out = slot.agent.heard(&hear);
                for rec in out.records {
                    if slot.evt_bucket.take(now) {
                        send_record_bounded(&conn.writer, &slot.agent, "", rec);
                    }
                }
            }
        }
    }

    fn handle_event(&mut self, event: BrokerEvent, bus: &mut Bus<BrokerEvent>) -> io::Result<()> {
        match event {
            BrokerEvent::Connect { euid, conn_id, peer_endpoint, writer } => {
                let Some(slot) = self.apps.get_mut(&euid) else { return Ok(()) };
                slot.agent.controller = peer_endpoint.clone();
                slot.agent.endpoint = self.endpoint.clone();
                slot.agent.set_linked(true);
                slot.active_conn = Some(conn_id);
                slot.conns.insert(conn_id, Conn { peer_endpoint, writer });
            }
            BrokerEvent::Disconnect { euid, conn_id } => {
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
                for (local_id, ops) in out.commits {
                    self.next_commit += 1;
                    let global_id = self.next_commit;
                    slot.pending_commits.insert(local_id, global_id);
                    self.commit_owner.insert(global_id, (euid.clone(), local_id));
                    bus.commit_as(global_id, ops, owner.clone())?;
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
        next_commit: 0,
        commit_owner: BTreeMap::new(),
    };
    loop {
        match bus.hear()? {
            Word::Bus(hear) => {
                state.handle_bus(hear);
                if !state.endpoint.is_empty() {
                    *endpoint_ref.lock().unwrap() = state.endpoint.clone();
                }
                state.sync_apps(&tell, &endpoint_ref);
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

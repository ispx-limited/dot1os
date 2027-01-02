//! Blocking TR-369 (USP 1.3) client over a Unix domain socket.

use crate::pb::{Value, Writer, all, fields, get, map};
use crate::uds;
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// Standard USP Broker agent socket path inside sandboxed OCI app containers.
pub const BROKER_AGENT_SOCKET: &str = "/run/usp/broker_agent_path";
/// Fallback socket path on gateways using `/var/run`.
pub const FALLBACK_BROKER_AGENT_SOCKET: &str = "/var/run/usp/broker_agent_path";

const USP_VERSION: &str = "1.3";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

const MSG_ERROR: u64 = 0;
const MSG_GET: u64 = 1;
const MSG_GET_RESP: u64 = 2;
const MSG_NOTIFY: u64 = 3;
const MSG_SET: u64 = 4;
const MSG_SET_RESP: u64 = 5;
const MSG_OPERATE: u64 = 6;
const MSG_OPERATE_RESP: u64 = 7;
const MSG_ADD: u64 = 8;
const MSG_ADD_RESP: u64 = 9;
const MSG_DELETE: u64 = 10;
const MSG_DELETE_RESP: u64 = 11;
const MSG_GET_SUPPORTED_DM: u64 = 12;
const MSG_GET_SUPPORTED_DM_RESP: u64 = 13;
const MSG_GET_INSTANCES: u64 = 14;
const MSG_GET_INSTANCES_RESP: u64 = 15;
const MSG_NOTIFY_RESP: u64 = 16;

const REQ_GET: u32 = 1;
const REQ_GET_SUPPORTED_DM: u32 = 2;
const REQ_GET_INSTANCES: u32 = 3;
const REQ_SET: u32 = 4;
const REQ_ADD: u32 = 5;
const REQ_DELETE: u32 = 6;
const REQ_OPERATE: u32 = 7;
const REQ_NOTIFY: u32 = 8;

const RESP_GET: u32 = 1;
const RESP_GET_SUPPORTED_DM: u32 = 2;
const RESP_GET_INSTANCES: u32 = 3;
const RESP_SET: u32 = 4;
const RESP_ADD: u32 = 5;
const RESP_DELETE: u32 = 6;
const RESP_OPERATE: u32 = 7;
const RESP_NOTIFY: u32 = 8;

/// Error returned by [`Client`] operations.
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Usp { code: u32, message: String },
    Protocol(String),
    Timeout(String),
    Pending { request_path: String, command_key: String },
}

impl Error {
    /// Returns the TR-369 numeric error code when this is [`Error::Usp`].
    pub fn usp_code(&self) -> Option<u32> {
        match self {
            Error::Usp { code, .. } => Some(*code),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Usp { code, message } => write!(f, "USP error {code}: {message}"),
            Error::Protocol(msg) => write!(f, "{msg}"),
            Error::Timeout(msg) => write!(f, "{msg}"),
            Error::Pending { request_path, command_key } => {
                write!(f, "operation still pending at {request_path} (command_key={command_key})")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

impl From<Error> for io::Error {
    fn from(err: Error) -> Self {
        match err {
            Error::Io(e) => e,
            Error::Timeout(msg) => io::Error::new(io::ErrorKind::TimedOut, msg),
            Error::Pending { request_path, .. } => {
                io::Error::new(io::ErrorKind::TimedOut, format!("operation still pending at {request_path}"))
            }
            Error::Usp { code, message } => io::Error::other(format!("USP error {code}: {message}")),
            Error::Protocol(msg) => io::Error::new(io::ErrorKind::InvalidData, msg),
        }
    }
}

/// TR-369 supported parameter value type (`GetSupportedDM`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueType {
    String,
    Bool,
    DateTime,
    Int,
    Uint,
    Ulong,
}

impl ValueType {
    fn from_wire(kind: u64) -> Self {
        match kind {
            2 => ValueType::Bool,
            3 => ValueType::DateTime,
            7 => ValueType::Int,
            9 => ValueType::Uint,
            10 => ValueType::Ulong,
            _ => ValueType::String,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ValueType::String => "string",
            ValueType::Bool => "bool",
            ValueType::DateTime => "dateTime",
            ValueType::Int => "int",
            ValueType::Uint => "uint",
            ValueType::Ulong => "ulong",
        }
    }
}

/// Supported parameter metadata returned by [`Client::get_supported_dm`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportedParam {
    pub name: String,
    pub value_type: ValueType,
    pub writable: bool,
}

/// Supported command metadata returned by [`Client::get_supported_dm`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportedCommand {
    pub name: String,
    pub input: Vec<String>,
    pub output: Vec<String>,
    pub is_async: bool,
}

/// Supported event metadata returned by [`Client::get_supported_dm`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportedEvent {
    pub name: String,
    pub fields: Vec<String>,
}

/// Supported object metadata returned by [`Client::get_supported_dm`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportedObject {
    pub path: String,
    pub is_table: bool,
    pub is_creatable: bool,
    pub unique_keys: Vec<String>,
    pub params: Vec<SupportedParam>,
    pub commands: Vec<SupportedCommand>,
    pub events: Vec<SupportedEvent>,
}

/// Per-path entry returned by [`Client::get_results`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GetResult {
    pub requested_path: String,
    pub objects: BTreeMap<String, BTreeMap<String, String>>,
    pub error: Option<(u32, String)>,
}

/// Incoming TR-369 `Notify` message decoded by [`Client`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notify {
    Event {
        subscription_id: String,
        obj_path: String,
        event_name: String,
        params: BTreeMap<String, String>,
    },
    ValueChange {
        subscription_id: String,
        param_path: String,
        param_value: String,
    },
    ObjectCreation {
        subscription_id: String,
        obj_path: String,
        unique_keys: BTreeMap<String, String>,
    },
    ObjectDeletion {
        subscription_id: String,
        obj_path: String,
    },
    OperationComplete {
        subscription_id: String,
        obj_path: String,
        command_name: String,
        command_key: String,
        output: BTreeMap<String, String>,
        error: Option<(u32, String)>,
    },
    Other {
        subscription_id: String,
    },
}

/// Blocking TR-369 USP 1.3 client over a Unix domain socket.
pub struct Client {
    stream: UnixStream,
    from: String,
    to: String,
    next_id: u64,
    timeout: Duration,
    pending_notifies: VecDeque<Notify>,
}

impl Client {
    /// Connects to the gateway's USP Broker agent socket (`/run/usp/broker_agent_path`,
    /// falling back to `/var/run/usp/broker_agent_path`).
    pub fn connect_default() -> Result<Self, Error> {
        match Self::connect(BROKER_AGENT_SOCKET) {
            Ok(client) => Ok(client),
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => Self::connect(FALLBACK_BROKER_AGENT_SOCKET),
            Err(e) => Err(e),
        }
    }

    /// Connects to `path` with a process-scoped controller endpoint ID.
    pub fn connect(path: impl AsRef<Path>) -> Result<Self, Error> {
        let ep = format!("local::client-{}", std::process::id());
        Self::connect_with_endpoint(path, &ep)
    }

    /// Connects to `path` and performs the TR-369 UDS handshake claiming `endpoint_id`.
    pub fn connect_with_endpoint(path: impl AsRef<Path>, endpoint_id: &str) -> Result<Self, Error> {
        let mut stream = UnixStream::connect(path)?;
        stream.set_read_timeout(Some(DEFAULT_TIMEOUT))?;
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
        uds::send(&mut stream, &[(uds::HANDSHAKE, endpoint_id.as_bytes())])?;
        let tlvs = uds::recv(&mut stream)?;
        let to = tlvs
            .into_iter()
            .find(|(t, _)| *t == uds::HANDSHAKE)
            .map(|(_, v)| String::from_utf8_lossy(&v).into_owned())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Protocol("TR-369 UDS socket closed without handshake".into()))?;
        Ok(Client {
            stream,
            from: endpoint_id.to_string(),
            to,
            next_id: 1,
            timeout: DEFAULT_TIMEOUT,
            pending_notifies: VecDeque::new(),
        })
    }

    /// Sets the read timeout used for subsequent requests and notifications.
    pub fn set_timeout(&mut self, timeout: Duration) -> Result<(), Error> {
        self.timeout = timeout;
        self.stream.set_read_timeout(Some(timeout))?;
        Ok(())
    }

    /// Returns this client's endpoint ID sent in the handshake and record header.
    pub fn endpoint(&self) -> &str {
        &self.from
    }

    /// Returns the agent or broker endpoint ID received in the handshake.
    pub fn agent_endpoint(&self) -> &str {
        &self.to
    }

    /// Reads TR-181 parameters into a flat `full.path -> value` map.
    pub fn get(&mut self, paths: &[&str]) -> Result<BTreeMap<String, String>, Error> {
        let objects = self.get_objects(paths)?;
        let mut out = BTreeMap::new();
        for (obj, kvs) in objects {
            for (k, v) in kvs {
                out.insert(format!("{obj}{k}"), v);
            }
        }
        Ok(out)
    }

    /// Reads TR-181 objects grouped by resolved object path, failing on the first per-path error.
    pub fn get_objects(&mut self, paths: &[&str]) -> Result<BTreeMap<String, BTreeMap<String, String>>, Error> {
        let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for res in self.get_results(paths)? {
            if let Some((code, message)) = res.error {
                return Err(Error::Usp { code, message });
            }
            for (obj, kvs) in res.objects {
                out.entry(obj).or_default().extend(kvs);
            }
        }
        Ok(out)
    }

    /// Reads TR-181 paths and preserves per-path partial success and errors.
    pub fn get_results(&mut self, paths: &[&str]) -> Result<Vec<GetResult>, Error> {
        let (ty, body) = self.call(MSG_GET, REQ_GET, |w| {
            for p in paths {
                w.str(1, p);
            }
        })?;
        check_top_error(ty, &body)?;
        expect_type(ty, MSG_GET_RESP)?;
        let raw = resp_submessage(&body, RESP_GET, "GetResp")?;
        let get_resp = parse_fields(&raw, "GetResp")?;
        let mut out = Vec::new();
        for req_path_v in all(&get_resp, 1) {
            let rp = parse_fields(req_path_v.bytes(), "req_path_results")?;
            let requested_path = get(&rp, 1).map_or("", Value::str).to_string();
            if let Some(code) = get(&rp, 2).map(Value::uint).filter(|&c| c != 0) {
                let message = get(&rp, 3).map_or("", Value::str).to_string();
                out.push(GetResult { requested_path, objects: BTreeMap::new(), error: Some((code as u32, message)) });
                continue;
            }
            let mut objects = BTreeMap::new();
            for resolved_v in all(&rp, 4) {
                let res = parse_fields(resolved_v.bytes(), "resolved_path_results")?;
                let obj = get(&res, 1).map_or("", Value::str).to_string();
                let entry = objects.entry(obj).or_insert_with(BTreeMap::new);
                for (k, v) in map(&res, 2) {
                    entry.insert(k.to_string(), v.to_string());
                }
            }
            out.push(GetResult { requested_path, objects, error: None });
        }
        Ok(out)
    }

    /// Lists table instances and their unique key maps under `paths`.
    pub fn get_instances(
        &mut self,
        paths: &[&str],
        first_level_only: bool,
    ) -> Result<BTreeMap<String, BTreeMap<String, String>>, Error> {
        let (ty, body) = self.call(MSG_GET_INSTANCES, REQ_GET_INSTANCES, |w| {
            for p in paths {
                w.str(1, p);
            }
            w.bool(2, first_level_only);
        })?;
        check_top_error(ty, &body)?;
        expect_type(ty, MSG_GET_INSTANCES_RESP)?;
        let raw = resp_submessage(&body, RESP_GET_INSTANCES, "GetInstancesResp")?;
        let gi = parse_fields(&raw, "GetInstancesResp")?;
        let mut rows = BTreeMap::new();
        for rp_v in all(&gi, 1) {
            let rp = parse_fields(rp_v.bytes(), "req_path_results")?;
            check_result_err(&rp)?;
            for inst_v in all(&rp, 4) {
                let inst = parse_fields(inst_v.bytes(), "curr_instance")?;
                let path = get(&inst, 1).map_or("", Value::str).to_string();
                let mut keys = BTreeMap::new();
                for (k, v) in map(&inst, 2) {
                    keys.insert(k.to_string(), v.to_string());
                }
                rows.insert(path, keys);
            }
        }
        Ok(rows)
    }

    /// Discovers supported objects, parameters, commands, and events under `paths`.
    pub fn get_supported_dm(
        &mut self,
        paths: &[&str],
        first_level_only: bool,
    ) -> Result<BTreeMap<String, SupportedObject>, Error> {
        let (ty, body) = self.call(MSG_GET_SUPPORTED_DM, REQ_GET_SUPPORTED_DM, |w| {
            for p in paths {
                w.str(1, p);
            }
            w.bool(2, first_level_only).bool(3, true).bool(4, true).bool(5, true);
        })?;
        check_top_error(ty, &body)?;
        expect_type(ty, MSG_GET_SUPPORTED_DM_RESP)?;
        let raw = resp_submessage(&body, RESP_GET_SUPPORTED_DM, "GetSupportedDMResp")?;
        let gsdm = parse_fields(&raw, "GetSupportedDMResp")?;
        let mut out = BTreeMap::new();
        for res_v in all(&gsdm, 1) {
            let res = parse_fields(res_v.bytes(), "req_obj_results")?;
            check_result_err(&res)?;
            for obj_v in all(&res, 5) {
                let obj = parse_fields(obj_v.bytes(), "supported_obj")?;
                let path = get(&obj, 1).map_or("", Value::str).to_string();
                let is_creatable = get(&obj, 2).is_some_and(|v| v.uint() != 0);
                let is_table = get(&obj, 3).is_some_and(|v| v.uint() != 0);
                let mut unique_keys = Vec::new();
                for k_v in all(&obj, 8) {
                    if let Ok(k) = fields(k_v.bytes()) {
                        for s in all(&k, 1).map(Value::str) {
                            unique_keys.push(s.to_string());
                        }
                    }
                }
                let mut params = Vec::new();
                for p_v in all(&obj, 6) {
                    if let Ok(p) = fields(p_v.bytes()) {
                        params.push(SupportedParam {
                            name: get(&p, 1).map_or("", Value::str).to_string(),
                            writable: get(&p, 2).is_some_and(|v| v.uint() != 0),
                            value_type: ValueType::from_wire(get(&p, 3).map_or(8, Value::uint)),
                        });
                    }
                }
                let mut commands = Vec::new();
                for c_v in all(&obj, 4) {
                    if let Ok(c) = fields(c_v.bytes()) {
                        // TR-369 command_type: 1 = sync, 2 = async (default async if absent).
                        let is_async = get(&c, 4).map_or(2, Value::uint) != 1;
                        commands.push(SupportedCommand {
                            name: get(&c, 1).map_or("", Value::str).to_string(),
                            input: all(&c, 2).map(|v| v.str().to_string()).collect(),
                            output: all(&c, 3).map(|v| v.str().to_string()).collect(),
                            is_async,
                        });
                    }
                }
                let mut events = Vec::new();
                for e_v in all(&obj, 5) {
                    if let Ok(e) = fields(e_v.bytes()) {
                        events.push(SupportedEvent {
                            name: get(&e, 1).map_or("", Value::str).to_string(),
                            fields: all(&e, 2).map(|v| v.str().to_string()).collect(),
                        });
                    }
                }
                out.insert(
                    path.clone(),
                    SupportedObject { path, is_table, is_creatable, unique_keys, params, commands, events },
                );
            }
        }
        Ok(out)
    }

    /// Sets flat `(full_param_path, value)` pairs atomically (`allow_partial = false`).
    pub fn set(&mut self, params: &[(&str, &str)]) -> Result<Vec<(String, String)>, Error> {
        let mut groups: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for &(path, val) in params {
            let Some(dot) = path.rfind('.') else {
                return Err(Error::Protocol(format!("parameter path '{path}' must include an object prefix")));
            };
            let (obj, leaf) = path.split_at(dot + 1);
            if leaf.is_empty() {
                return Err(Error::Protocol(format!("missing parameter name in '{path}'")));
            }
            groups.entry(obj.to_string()).or_default().push((leaf.to_string(), val.to_string()));
        }
        self.set_grouped(&groups)
    }

    /// Sets parameters grouped by object path atomically (`allow_partial = false`).
    pub fn set_grouped(
        &mut self,
        groups: &BTreeMap<String, Vec<(String, String)>>,
    ) -> Result<Vec<(String, String)>, Error> {
        let (ty, body) = self.call(MSG_SET, REQ_SET, |w| {
            w.bool(1, false);
            for (obj, kvs) in groups {
                w.msg(2, |w| {
                    w.str(1, obj);
                    for (k, v) in kvs {
                        w.msg(2, |w| {
                            w.str(1, k).str(2, v).bool(3, true);
                        });
                    }
                });
            }
        })?;
        check_top_error(ty, &body)?;
        expect_type(ty, MSG_SET_RESP)?;
        let raw = resp_submessage(&body, RESP_SET, "SetResp")?;
        let set_resp = parse_fields(&raw, "SetResp")?;
        let mut updated = Vec::new();
        for res_v in all(&set_resp, 1) {
            let res = parse_fields(res_v.bytes(), "updated_obj_results")?;
            let status = oper_status(&res)?;
            check_oper_failure(&status)?;
            if let Some(ok_v) = get(&status, 2) {
                let ok = parse_fields(ok_v.bytes(), "oper_success")?;
                for inst_v in all(&ok, 1) {
                    let inst = parse_fields(inst_v.bytes(), "updated_inst_results")?;
                    let path = get(&inst, 1).map_or("", Value::str);
                    for (k, v) in map(&inst, 3) {
                        updated.push((format!("{path}{k}"), v.to_string()));
                    }
                }
            }
        }
        Ok(updated)
    }

    /// Creates a row in `table` and returns its instantiated path.
    pub fn add(&mut self, table: &str, params: &[(&str, &str)]) -> Result<String, Error> {
        let (ty, body) = self.call(MSG_ADD, REQ_ADD, |w| {
            w.bool(1, false).msg(2, |w| {
                w.str(1, table);
                for (k, v) in params {
                    w.msg(2, |w| {
                        w.str(1, k).str(2, v).bool(3, true);
                    });
                }
            });
        })?;
        check_top_error(ty, &body)?;
        expect_type(ty, MSG_ADD_RESP)?;
        let raw = resp_submessage(&body, RESP_ADD, "AddResp")?;
        let add_resp = parse_fields(&raw, "AddResp")?;
        let mut created = String::new();
        for cr_v in all(&add_resp, 1) {
            let cr = parse_fields(cr_v.bytes(), "created_obj_results")?;
            let status = oper_status(&cr)?;
            check_oper_failure(&status)?;
            if let Some(ok_v) = get(&status, 2) {
                let ok = parse_fields(ok_v.bytes(), "oper_success")?;
                if created.is_empty() {
                    created = get(&ok, 1).map_or("", Value::str).to_string();
                }
            }
        }
        Ok(created)
    }

    /// Deletes the given object paths and returns the affected paths.
    pub fn delete(&mut self, paths: &[&str]) -> Result<Vec<String>, Error> {
        let (ty, body) = self.call(MSG_DELETE, REQ_DELETE, |w| {
            w.bool(1, false);
            for p in paths {
                w.str(2, p);
            }
        })?;
        check_top_error(ty, &body)?;
        expect_type(ty, MSG_DELETE_RESP)?;
        let raw = resp_submessage(&body, RESP_DELETE, "DeleteResp")?;
        let del_resp = parse_fields(&raw, "DeleteResp")?;
        let mut deleted = Vec::new();
        for dr_v in all(&del_resp, 1) {
            let dr = parse_fields(dr_v.bytes(), "deleted_obj_results")?;
            let status = oper_status(&dr)?;
            check_oper_failure(&status)?;
            if let Some(ok_v) = get(&status, 2) {
                let ok = parse_fields(ok_v.bytes(), "oper_success")?;
                for path_v in all(&ok, 1) {
                    deleted.push(path_v.str().to_string());
                }
            }
        }
        Ok(deleted)
    }

    /// Invokes a TR-369 command, handling both synchronous `OperateResp` output
    /// and asynchronous `Notify(OperationComplete)`. Unrelated notifications
    /// received while waiting are buffered for [`Client::next_notify`].
    pub fn operate(&mut self, command: &str, args: &[(&str, &str)]) -> Result<BTreeMap<String, String>, Error> {
        let cmd_key = format!("cli-op-{}", self.next_id);
        let (ty, body) = self.call(MSG_OPERATE, REQ_OPERATE, |w| {
            w.str(1, command).str(2, &cmd_key).bool(3, true);
            for (k, v) in args {
                w.entry(4, k, v);
            }
        })?;
        check_top_error(ty, &body)?;
        expect_type(ty, MSG_OPERATE_RESP)?;
        let raw = resp_submessage(&body, RESP_OPERATE, "OperateResp")?;
        let op_resp = parse_fields(&raw, "OperateResp")?;
        let res = parse_fields(
            get(&op_resp, 1).ok_or_else(|| Error::Protocol("missing operation_results".into()))?.bytes(),
            "operation_results",
        )?;
        if let Some(fail_v) = get(&res, 4) {
            let fail = parse_fields(fail_v.bytes(), "cmd_failure")?;
            return Err(usp_err(&fail));
        }
        if let Some(out_v) = get(&res, 3) {
            let out_f = parse_fields(out_v.bytes(), "req_output_args")?;
            let mut out = BTreeMap::new();
            for (k, v) in map(&out_f, 1) {
                out.insert(k.to_string(), v.to_string());
            }
            return Ok(out);
        }
        if let Some(req_path_v) = get(&res, 2) {
            return self.wait_operation_complete(req_path_v.str(), &cmd_key);
        }
        Ok(BTreeMap::new())
    }

    /// Returns the next buffered or incoming TR-369 `Notify` message.
    pub fn next_notify(&mut self) -> Result<Notify, Error> {
        if let Some(note) = self.pending_notifies.pop_front() {
            return Ok(note);
        }
        let deadline = Instant::now() + self.timeout;
        while let Some((ty, msg_id, body)) = self.recv_message_until(deadline)? {
            if ty != MSG_NOTIFY {
                continue;
            }
            if let Some(note) = self.decode_and_ack_notify(&msg_id, &body)? {
                return Ok(note);
            }
        }
        Err(Error::Timeout("timed out waiting for Notify".into()))
    }

    fn call(
        &mut self,
        msg_type: u64,
        req_field: u32,
        build: impl FnOnce(&mut Writer),
    ) -> Result<(u64, Vec<u8>), Error> {
        let id = format!("cli-{}", self.next_id);
        self.next_id += 1;
        let mut msg = Writer::default();
        msg.msg(1, |w| {
            w.str(1, &id).uint(2, msg_type);
        });
        msg.msg(2, |w| {
            w.msg(1, |w| {
                w.msg(req_field, build);
            });
        });
        self.send_msg(&msg.buf)?;
        self.recv_matching(&id)
    }

    fn send_msg(&mut self, msg_buf: &[u8]) -> Result<(), Error> {
        let mut rec = Writer::default();
        rec.str(1, USP_VERSION).str(2, &self.to).str(3, &self.from).msg(7, |w| {
            w.bytes(2, msg_buf);
        });
        uds::send(&mut self.stream, &[(uds::RECORD, &rec.buf)])?;
        Ok(())
    }

    fn send_notify_resp(&mut self, msg_id: &str, subscription_id: &str) -> Result<(), Error> {
        let mut msg = Writer::default();
        msg.msg(1, |w| {
            w.str(1, msg_id).uint(2, MSG_NOTIFY_RESP);
        });
        msg.msg(2, |w| {
            w.msg(2, |w| {
                w.msg(RESP_NOTIFY, |w| {
                    w.str(1, subscription_id);
                });
            });
        });
        self.send_msg(&msg.buf)
    }

    fn recv_matching(&mut self, want_id: &str) -> Result<(u64, Vec<u8>), Error> {
        let deadline = Instant::now() + self.timeout;
        while let Some((ty, msg_id, body)) = self.recv_message_until(deadline)? {
            if ty == MSG_NOTIFY {
                if let Some(note) = self.decode_and_ack_notify(&msg_id, &body)? {
                    self.pending_notifies.push_back(note);
                }
                continue;
            }
            if msg_id == want_id {
                return Ok((ty, body));
            }
        }
        Err(Error::Timeout(format!("timed out waiting for response to {want_id}")))
    }

    fn wait_operation_complete(
        &mut self,
        request_path: &str,
        want_key: &str,
    ) -> Result<BTreeMap<String, String>, Error> {
        let deadline = Instant::now() + self.timeout;
        while let Some((ty, msg_id, body)) = self.recv_message_until(deadline)? {
            if ty != MSG_NOTIFY {
                continue;
            }
            let Some(note) = self.decode_and_ack_notify(&msg_id, &body)? else {
                continue;
            };
            match note {
                Notify::OperationComplete { ref command_key, ref output, ref error, .. } if command_key == want_key => {
                    if let Some((code, msg)) = error {
                        return Err(Error::Usp { code: *code, message: msg.clone() });
                    }
                    return Ok(output.clone());
                }
                other => self.pending_notifies.push_back(other),
            }
        }
        Err(Error::Pending { request_path: request_path.to_string(), command_key: want_key.to_string() })
    }

    fn recv_message_until(&mut self, deadline: Instant) -> Result<Option<(u64, String, Vec<u8>)>, Error> {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(None);
        };
        self.stream.set_read_timeout(Some(rem.max(Duration::from_millis(1))))?;
        let res = self.recv_message();
        let _ = self.stream.set_read_timeout(Some(self.timeout));
        match res {
            Ok(msg) => Ok(Some(msg)),
            Err(Error::Io(e)) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn decode_and_ack_notify(&mut self, msg_id: &str, body: &[u8]) -> Result<Option<Notify>, Error> {
        let Ok(body_f) = fields(body) else { return Ok(None) };
        let Some(req_v) = get(&body_f, 1) else { return Ok(None) };
        let Ok(req) = fields(req_v.bytes()) else { return Ok(None) };
        let Some(notify_v) = get(&req, REQ_NOTIFY) else { return Ok(None) };
        let Ok(notify) = fields(notify_v.bytes()) else { return Ok(None) };
        let subscription_id = get(&notify, 1).map_or("", Value::str).to_string();
        let send_resp = get(&notify, 2).is_some_and(|v| v.uint() != 0);
        if send_resp {
            self.send_notify_resp(msg_id, &subscription_id)?;
        }
        Ok(Some(parse_notify_payload(subscription_id, &notify)))
    }

    fn recv_message(&mut self) -> Result<(u64, String, Vec<u8>), Error> {
        loop {
            let tlvs = uds::recv(&mut self.stream)?;
            for (t, v) in tlvs {
                if t == uds::ERROR {
                    return Err(Error::Protocol(String::from_utf8_lossy(&v).into_owned()));
                }
                if t != uds::RECORD {
                    continue;
                }
                let rec = parse_fields(&v, "USP record")?;
                let payload = parse_fields(
                    get(&rec, 7).ok_or_else(|| Error::Protocol("missing USP payload".into()))?.bytes(),
                    "USP payload",
                )?;
                let msg = parse_fields(
                    get(&payload, 2).ok_or_else(|| Error::Protocol("missing USP msg".into()))?.bytes(),
                    "USP msg",
                )?;
                let hdr = parse_fields(
                    get(&msg, 1).ok_or_else(|| Error::Protocol("missing USP header".into()))?.bytes(),
                    "USP header",
                )?;
                let msg_id = get(&hdr, 1).map_or("", Value::str).to_string();
                let ty = get(&hdr, 2).map_or(0, Value::uint);
                let body = get(&msg, 2).map_or(&[][..], Value::bytes).to_vec();
                return Ok((ty, msg_id, body));
            }
        }
    }
}

fn parse_notify_payload(subscription_id: String, notify: &[(u32, Value<'_>)]) -> Notify {
    if let Some(ev_v) = get(notify, 3)
        && let Ok(ev) = fields(ev_v.bytes())
    {
        let mut params = BTreeMap::new();
        for (k, v) in map(&ev, 3) {
            params.insert(k.to_string(), v.to_string());
        }
        return Notify::Event {
            subscription_id,
            obj_path: get(&ev, 1).map_or("", Value::str).to_string(),
            event_name: get(&ev, 2).map_or("", Value::str).to_string(),
            params,
        };
    }
    if let Some(vc_v) = get(notify, 4)
        && let Ok(vc) = fields(vc_v.bytes())
    {
        return Notify::ValueChange {
            subscription_id,
            param_path: get(&vc, 1).map_or("", Value::str).to_string(),
            param_value: get(&vc, 2).map_or("", Value::str).to_string(),
        };
    }
    if let Some(oc_v) = get(notify, 5)
        && let Ok(oc) = fields(oc_v.bytes())
    {
        let mut unique_keys = BTreeMap::new();
        for (k, v) in map(&oc, 2) {
            unique_keys.insert(k.to_string(), v.to_string());
        }
        return Notify::ObjectCreation {
            subscription_id,
            obj_path: get(&oc, 1).map_or("", Value::str).to_string(),
            unique_keys,
        };
    }
    if let Some(od_v) = get(notify, 6)
        && let Ok(od) = fields(od_v.bytes())
    {
        return Notify::ObjectDeletion { subscription_id, obj_path: get(&od, 1).map_or("", Value::str).to_string() };
    }
    if let Some(op_v) = get(notify, 7)
        && let Ok(op) = fields(op_v.bytes())
    {
        let error = get(&op, 5)
            .and_then(|v| fields(v.bytes()).ok())
            .map(|f| (get(&f, 1).map_or(0, Value::uint) as u32, get(&f, 2).map_or("", Value::str).to_string()));
        let mut output = BTreeMap::new();
        if let Some(out_v) = get(&op, 4)
            && let Ok(out_f) = fields(out_v.bytes())
        {
            for (k, v) in map(&out_f, 1) {
                output.insert(k.to_string(), v.to_string());
            }
        }
        return Notify::OperationComplete {
            subscription_id,
            obj_path: get(&op, 1).map_or("", Value::str).to_string(),
            command_name: get(&op, 2).map_or("", Value::str).to_string(),
            command_key: get(&op, 3).map_or("", Value::str).to_string(),
            output,
            error,
        };
    }
    Notify::Other { subscription_id }
}

fn parse_fields<'a>(buf: &'a [u8], what: &str) -> Result<Vec<(u32, Value<'a>)>, Error> {
    fields(buf).map_err(|_| Error::Protocol(format!("malformed {what}")))
}

fn expect_type(got: u64, want: u64) -> Result<(), Error> {
    if got == want { Ok(()) } else { Err(Error::Protocol(format!("unexpected USP message type {got}"))) }
}

fn check_top_error(ty: u64, body: &[u8]) -> Result<(), Error> {
    if ty != MSG_ERROR {
        return Ok(());
    }
    let body_f = parse_fields(body, "Error")?;
    let err_f = parse_fields(
        get(&body_f, 3).ok_or_else(|| Error::Protocol("missing Error body".into()))?.bytes(),
        "Error body",
    )?;
    Err(usp_err(&err_f))
}

fn resp_submessage(body: &[u8], field: u32, what: &str) -> Result<Vec<u8>, Error> {
    let body_f = parse_fields(body, what)?;
    let resp = parse_fields(
        get(&body_f, 2).ok_or_else(|| Error::Protocol("missing response body".into()))?.bytes(),
        "response body",
    )?;
    Ok(get(&resp, field).ok_or_else(|| Error::Protocol(format!("missing {what}")))?.bytes().to_vec())
}

fn oper_status<'a>(res: &'a [(u32, Value<'a>)]) -> Result<Vec<(u32, Value<'a>)>, Error> {
    parse_fields(get(res, 2).ok_or_else(|| Error::Protocol("missing oper_status".into()))?.bytes(), "oper_status")
}

fn check_result_err(res: &[(u32, Value<'_>)]) -> Result<(), Error> {
    if let Some(code) = get(res, 2).map(Value::uint).filter(|&c| c != 0) {
        let message = get(res, 3).map_or("", Value::str).to_string();
        return Err(Error::Usp { code: code as u32, message });
    }
    Ok(())
}

fn check_oper_failure(status: &[(u32, Value<'_>)]) -> Result<(), Error> {
    if let Some(fail_v) = get(status, 1) {
        let fail = parse_fields(fail_v.bytes(), "oper_failure")?;
        return Err(usp_err(&fail));
    }
    Ok(())
}

fn usp_err(f: &[(u32, Value<'_>)]) -> Error {
    Error::Usp { code: get(f, 1).map_or(0, Value::uint) as u32, message: get(f, 2).map_or("", Value::str).to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::thread;

    fn send_record(
        stream: &mut UnixStream,
        to: &str,
        from: &str,
        msg_id: &str,
        msg_type: u64,
        build: impl FnOnce(&mut Writer),
    ) {
        let mut msg = Writer::default();
        msg.msg(1, |w| {
            w.str(1, msg_id).uint(2, msg_type);
        });
        msg.msg(2, build);
        let mut rec = Writer::default();
        rec.str(1, USP_VERSION).str(2, to).str(3, from).msg(7, |w| {
            w.bytes(2, &msg.buf);
        });
        uds::send(stream, &[(uds::RECORD, &rec.buf)]).unwrap();
    }

    fn recv_record(stream: &mut UnixStream) -> (u64, String, Vec<u8>) {
        let tlvs = uds::recv(stream).unwrap();
        let bytes = tlvs.into_iter().find(|(t, _)| *t == uds::RECORD).unwrap().1;
        let rec = fields(&bytes).unwrap();
        let payload = fields(get(&rec, 7).unwrap().bytes()).unwrap();
        let msg = fields(get(&payload, 2).unwrap().bytes()).unwrap();
        let hdr = fields(get(&msg, 1).unwrap().bytes()).unwrap();
        (get(&hdr, 2).unwrap().uint(), get(&hdr, 1).unwrap().str().to_string(), get(&msg, 2).unwrap().bytes().to_vec())
    }

    fn temp_sock(label: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("dot1os-usp-{}-{label}.sock", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn round_trips_all_operations_and_buffers_notifies() {
        let sock = temp_sock("ops");
        let listener = UnixListener::bind(&sock).unwrap();
        let srv = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let hs = uds::recv(&mut s).unwrap();
            let peer = String::from_utf8(hs[0].1.clone()).unwrap();
            assert_eq!(peer, "app::ui");
            uds::send(&mut s, &[(uds::HANDSHAKE, b"os::test")]).unwrap();

            // 1. Get
            let (ty, id, _) = recv_record(&mut s);
            assert_eq!(ty, MSG_GET);
            send_record(&mut s, &peer, "os::test", &id, MSG_GET_RESP, |w| {
                w.msg(2, |w| {
                    w.msg(RESP_GET, |w| {
                        w.msg(1, |w| {
                            w.str(1, "Device.DeviceInfo.").msg(4, |w| {
                                w.str(1, "Device.DeviceInfo.").entry(2, "SoftwareVersion", "0.4.0");
                            });
                        });
                    });
                });
            });

            // 2. GetInstances
            let (ty, id, _) = recv_record(&mut s);
            assert_eq!(ty, MSG_GET_INSTANCES);
            send_record(&mut s, &peer, "os::test", &id, MSG_GET_INSTANCES_RESP, |w| {
                w.msg(2, |w| {
                    w.msg(RESP_GET_INSTANCES, |w| {
                        w.msg(1, |w| {
                            w.str(1, "Device.Hosts.Host.").msg(4, |w| {
                                w.str(1, "Device.Hosts.Host.1.").entry(2, "Alias", "laptop");
                            });
                        });
                    });
                });
            });

            // 3. GetSupportedDM (sync=1 + async=2 commands)
            let (ty, id, _) = recv_record(&mut s);
            assert_eq!(ty, MSG_GET_SUPPORTED_DM);
            send_record(&mut s, &peer, "os::test", &id, MSG_GET_SUPPORTED_DM_RESP, |w| {
                w.msg(2, |w| {
                    w.msg(RESP_GET_SUPPORTED_DM, |w| {
                        w.msg(1, |w| {
                            w.str(1, "Device.IP.").msg(5, |w| {
                                w.str(1, "Device.IP.Diagnostics.")
                                    .bool(2, false)
                                    .bool(3, false)
                                    .msg(4, |w| {
                                        w.str(1, "IPPing()").str(2, "Host").str(3, "Status").uint(4, 2);
                                    })
                                    .msg(4, |w| {
                                        w.str(1, "SetState()").str(2, "State").uint(4, 1);
                                    })
                                    .msg(5, |w| {
                                        w.str(1, "Fault!").str(2, "Reason");
                                    })
                                    .msg(6, |w| {
                                        w.str(1, "Enable").bool(2, true).uint(3, 2);
                                    });
                            });
                        });
                    });
                });
            });

            // 4. Set
            let (ty, id, _) = recv_record(&mut s);
            assert_eq!(ty, MSG_SET);
            send_record(&mut s, &peer, "os::test", &id, MSG_SET_RESP, |w| {
                w.msg(2, |w| {
                    w.msg(RESP_SET, |w| {
                        w.msg(1, |w| {
                            w.str(1, "Device.LEDs.LED.1.").msg(2, |w| {
                                w.msg(2, |w| {
                                    w.msg(1, |w| {
                                        w.str(1, "Device.LEDs.LED.1.").entry(3, "Enable", "true");
                                    });
                                });
                            });
                        });
                    });
                });
            });

            // 5. Add
            let (ty, id, _) = recv_record(&mut s);
            assert_eq!(ty, MSG_ADD);
            send_record(&mut s, &peer, "os::test", &id, MSG_ADD_RESP, |w| {
                w.msg(2, |w| {
                    w.msg(RESP_ADD, |w| {
                        w.msg(1, |w| {
                            w.str(1, "Device.QoS.Shaper.").msg(2, |w| {
                                w.msg(2, |w| {
                                    w.str(1, "Device.QoS.Shaper.1.");
                                });
                            });
                        });
                    });
                });
            });

            // 6. Delete
            let (ty, id, _) = recv_record(&mut s);
            assert_eq!(ty, MSG_DELETE);
            send_record(&mut s, &peer, "os::test", &id, MSG_DELETE_RESP, |w| {
                w.msg(2, |w| {
                    w.msg(RESP_DELETE, |w| {
                        w.msg(1, |w| {
                            w.str(1, "Device.QoS.Shaper.1.").msg(2, |w| {
                                w.msg(2, |w| {
                                    w.str(1, "Device.QoS.Shaper.1.");
                                });
                            });
                        });
                    });
                });
            });

            // 7. Sync Operate
            let (ty, id, _) = recv_record(&mut s);
            assert_eq!(ty, MSG_OPERATE);
            send_record(&mut s, &peer, "os::test", &id, MSG_OPERATE_RESP, |w| {
                w.msg(2, |w| {
                    w.msg(RESP_OPERATE, |w| {
                        w.msg(1, |w| {
                            w.str(1, "Device.SetState()").msg(3, |w| {
                                w.entry(1, "Ok", "true");
                            });
                        });
                    });
                });
            });

            // 8. Async Operate with interleaved Event notify (send_resp=true)
            let (ty, id, body) = recv_record(&mut s);
            assert_eq!(ty, MSG_OPERATE);
            let body_f = fields(&body).unwrap();
            let req = fields(get(&body_f, 1).unwrap().bytes()).unwrap();
            let op = fields(get(&req, REQ_OPERATE).unwrap().bytes()).unwrap();
            let cmd_key = get(&op, 2).unwrap().str().to_string();
            send_record(&mut s, &peer, "os::test", &id, MSG_OPERATE_RESP, |w| {
                w.msg(2, |w| {
                    w.msg(RESP_OPERATE, |w| {
                        w.msg(1, |w| {
                            w.str(1, "Device.IP.Diagnostics.IPPing()").str(2, "Device.LocalAgent.Request.1");
                        });
                    });
                });
            });
            // Interleaved Event notify requiring NotifyResp.
            send_record(&mut s, &peer, "os::test", "evt-1", MSG_NOTIFY, |w| {
                w.msg(1, |w| {
                    w.msg(REQ_NOTIFY, |w| {
                        w.str(1, "sub-evt").bool(2, true).msg(3, |w| {
                            w.str(1, "Device.").str(2, "Boot!").entry(3, "Cause", "LocalReboot");
                        });
                    });
                });
            });
            let (ack_ty, ack_id, ack_body) = recv_record(&mut s);
            assert_eq!(ack_ty, MSG_NOTIFY_RESP);
            assert_eq!(ack_id, "evt-1");
            let ack_f = fields(&ack_body).unwrap();
            let ack_r = fields(get(&ack_f, 2).unwrap().bytes()).unwrap();
            let ack_n = fields(get(&ack_r, RESP_NOTIFY).unwrap().bytes()).unwrap();
            assert_eq!(get(&ack_n, 1).unwrap().str(), "sub-evt");

            send_record(&mut s, &peer, "os::test", "oc-1", MSG_NOTIFY, |w| {
                w.msg(1, |w| {
                    w.msg(REQ_NOTIFY, |w| {
                        w.str(1, "sub-op").bool(2, false).msg(7, |w| {
                            w.str(1, "Device.IP.Diagnostics.").str(2, "IPPing()").str(3, &cmd_key).msg(4, |w| {
                                w.entry(1, "Status", "Complete").entry(1, "SuccessCount", "3");
                            });
                        });
                    });
                });
            });

            // 9. Top-level USP Error
            let (ty, id, _) = recv_record(&mut s);
            assert_eq!(ty, MSG_GET);
            send_record(&mut s, &peer, "os::test", &id, MSG_ERROR, |w| {
                w.msg(3, |w| {
                    w.fixed32(1, 7022).str(2, "permission denied");
                });
            });
        });

        let mut c = Client::connect_with_endpoint(&sock, "app::ui").unwrap();
        assert_eq!(c.endpoint(), "app::ui");
        assert_eq!(c.agent_endpoint(), "os::test");

        let got = c.get(&["Device.DeviceInfo.SoftwareVersion"]).unwrap();
        assert_eq!(got.get("Device.DeviceInfo.SoftwareVersion").map(String::as_str), Some("0.4.0"));

        let inst = c.get_instances(&["Device.Hosts.Host."], true).unwrap();
        assert_eq!(inst["Device.Hosts.Host.1."]["Alias"], "laptop");

        let dm = c.get_supported_dm(&["Device.IP.Diagnostics."], false).unwrap();
        let diag = &dm["Device.IP.Diagnostics."];
        assert_eq!(diag.params[0].value_type, ValueType::Bool);
        assert!(diag.params[0].writable);
        assert!(diag.commands[0].is_async);
        assert!(!diag.commands[1].is_async);
        assert_eq!(diag.events[0].name, "Fault!");

        let set_out = c.set(&[("Device.LEDs.LED.1.Enable", "true")]).unwrap();
        assert_eq!(set_out, vec![("Device.LEDs.LED.1.Enable".to_string(), "true".to_string())]);

        let added = c.add("Device.QoS.Shaper.", &[("Alias", "cap")]).unwrap();
        assert_eq!(added, "Device.QoS.Shaper.1.");

        let deleted = c.delete(&["Device.QoS.Shaper.1."]).unwrap();
        assert_eq!(deleted, vec!["Device.QoS.Shaper.1.".to_string()]);

        let sync_out = c.operate("Device.SetState()", &[("State", "On")]).unwrap();
        assert_eq!(sync_out.get("Ok").map(String::as_str), Some("true"));

        let async_out = c.operate("Device.IP.Diagnostics.IPPing()", &[("Host", "192.0.2.1")]).unwrap();
        assert_eq!(async_out.get("Status").map(String::as_str), Some("Complete"));
        assert_eq!(async_out.get("SuccessCount").map(String::as_str), Some("3"));

        let buffered = c.next_notify().unwrap();
        assert!(matches!(
            buffered,
            Notify::Event { subscription_id, event_name, .. }
            if subscription_id == "sub-evt" && event_name == "Boot!"
        ));

        let err = c.get(&["Device.Secret."]).unwrap_err();
        assert_eq!(err.usp_code(), Some(7022));

        srv.join().unwrap();
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn get_results_preserves_partial_success_and_per_path_errors() {
        let sock = temp_sock("get-results");
        let listener = UnixListener::bind(&sock).unwrap();
        let srv = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let hs = uds::recv(&mut s).unwrap();
            let peer = String::from_utf8(hs[0].1.clone()).unwrap();
            uds::send(&mut s, &[(uds::HANDSHAKE, b"os::test")]).unwrap();

            for _ in 0..2 {
                let (ty, id, _) = recv_record(&mut s);
                assert_eq!(ty, MSG_GET);
                send_record(&mut s, &peer, "os::test", &id, MSG_GET_RESP, |w| {
                    w.msg(2, |w| {
                        w.msg(RESP_GET, |w| {
                            w.msg(1, |w| {
                                w.str(1, "Device.DeviceInfo.ModelName").msg(4, |w| {
                                    w.str(1, "Device.DeviceInfo.").entry(2, "ModelName", "DX3301");
                                });
                            })
                            .msg(1, |w| {
                                w.str(1, "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.")
                                    .uint(2, 7026)
                                    .str(3, "unsupported path");
                            })
                            .msg(1, |w| {
                                w.str(1, "Device.DeviceInfo.ProcessStatus.CPUUsage")
                                    .uint(2, 7006)
                                    .str(3, "permission denied");
                            });
                        });
                    });
                });
            }
        });

        let mut c = Client::connect_with_endpoint(&sock, "app::ui").unwrap();
        let paths = [
            "Device.DeviceInfo.ModelName",
            "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.",
            "Device.DeviceInfo.ProcessStatus.CPUUsage",
        ];
        let results = c.get_results(&paths).unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].requested_path, "Device.DeviceInfo.ModelName");
        assert_eq!(results[0].error, None);
        assert_eq!(results[0].objects["Device.DeviceInfo."]["ModelName"], "DX3301");
        assert_eq!(results[1].requested_path, "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.");
        assert!(results[1].objects.is_empty());
        assert_eq!(results[1].error, Some((7026, "unsupported path".to_string())));
        assert_eq!(results[2].requested_path, "Device.DeviceInfo.ProcessStatus.CPUUsage");
        assert!(results[2].objects.is_empty());
        assert_eq!(results[2].error, Some((7006, "permission denied".to_string())));

        let err = c.get_objects(&paths).unwrap_err();
        assert_eq!(err.usp_code(), Some(7026));

        srv.join().unwrap();
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn operate_returns_pending_with_request_path_on_timeout() {
        let sock = temp_sock("op-pending");
        let listener = UnixListener::bind(&sock).unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let srv = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let hs = uds::recv(&mut s).unwrap();
            let peer = String::from_utf8(hs[0].1.clone()).unwrap();
            uds::send(&mut s, &[(uds::HANDSHAKE, b"os::test")]).unwrap();

            let (ty, id, _) = recv_record(&mut s);
            assert_eq!(ty, MSG_OPERATE);
            send_record(&mut s, &peer, "os::test", &id, MSG_OPERATE_RESP, |w| {
                w.msg(2, |w| {
                    w.msg(RESP_OPERATE, |w| {
                        w.msg(1, |w| {
                            w.str(1, "Device.IP.Diagnostics.IPPing()").str(2, "Device.LocalAgent.Request.7");
                        });
                    });
                });
            });
            // Keep the socket open until the client times out.
            let _ = done_rx.recv();
        });

        let mut c = Client::connect_with_endpoint(&sock, "app::ui").unwrap();
        c.set_timeout(Duration::from_millis(100)).unwrap();
        let err = c.operate("Device.IP.Diagnostics.IPPing()", &[("Host", "192.0.2.1")]).unwrap_err();
        match err {
            Error::Pending { request_path, command_key } => {
                assert_eq!(request_path, "Device.LocalAgent.Request.7");
                assert!(!command_key.is_empty());
            }
            other => panic!("expected Error::Pending, got {other:?}"),
        }

        let _ = done_tx.send(());
        srv.join().unwrap();
        let _ = std::fs::remove_file(&sock);
    }
}

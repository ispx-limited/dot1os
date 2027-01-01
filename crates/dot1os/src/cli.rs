//! Unified local operator and bring-up CLI (`dot1oscli`, decision 0045).
//!
//! Speaks TR-369 (USP) over the root-only Unix domain socket at `/run/dot1os/local.sock`
//! and hosts local bring-up helpers (`parts`, `slot`, `leds probe`, `capture`, `netconsole`).

use dot1os_management::usp::local::DEFAULT_SOCKET;
use dot1os_management::usp::pb::{Value, Writer, all, fields, get, map};
use dot1os_management::usp::uds;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MSG_ERROR: u64 = 0;
const MSG_GET: u64 = 1;
const MSG_GET_RESP: u64 = 2;
const MSG_NOTIFY: u64 = 3;
const MSG_SET: u64 = 4;
const MSG_SET_RESP: u64 = 5;
const MSG_ADD: u64 = 8;
const MSG_ADD_RESP: u64 = 9;
const MSG_DELETE: u64 = 10;
const MSG_DELETE_RESP: u64 = 11;
const MSG_GET_SUPPORTED_DM: u64 = 12;
const MSG_GET_SUPPORTED_DM_RESP: u64 = 13;
const MSG_GET_INSTANCES: u64 = 14;
const MSG_GET_INSTANCES_RESP: u64 = 15;
const MSG_OPERATE: u64 = 6;
const MSG_OPERATE_RESP: u64 = 7;

const REQ_GET: u32 = 1;
const REQ_GET_SUPPORTED_DM: u32 = 2;
const REQ_GET_INSTANCES: u32 = 3;
const REQ_SET: u32 = 4;
const REQ_ADD: u32 = 5;
const REQ_DELETE: u32 = 6;
const REQ_OPERATE: u32 = 7;

const RESP_GET: u32 = 1;
const RESP_GET_SUPPORTED_DM: u32 = 2;
const RESP_GET_INSTANCES: u32 = 3;
const RESP_SET: u32 = 4;
const RESP_ADD: u32 = 5;
const RESP_DELETE: u32 = 6;
const RESP_OPERATE: u32 = 7;
const REPLAY_CMD: &str = "Device.LocalAgent.X_ISPX-CO_ReplayEvents()";
const NETCONSOLE_DIR: &str = "/sys/kernel/config/netconsole/dot1os";
const CONFIGFS_ROOT: &str = "/sys/kernel/config";

const USAGE: &str = "\
usage: dot1oscli [--socket PATH] <command> [args...]

TR-369 commands (over local socket):
  get [--json] <path>...
  supported [--json] [--first-level] <path>...
  instances [--json] <path>...
  set <path>=<value>...
  add <table> [<param>=<value>...]
  del <path>...
  operate [--json] <command> [<arg>=<value>...]
  events [--json] [--since T] [--until T] [--filter PREFIX]

Operator and bring-up commands:
  parts
  slot [1|2|write FILE]
  leds probe [--auto [seconds]]
  capture [output-file]
  netconsole <status | enable <target-ip> [target-port] [iface] [local-port] [--mac MAC] | disable>";

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

fn default_socket() -> PathBuf {
    std::env::var("DOT1OS_LOCAL_USP_SOCKET")
        .ok()
        .filter(|s| !s.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_SOCKET), PathBuf::from)
}

pub fn run(args: impl Iterator<Item = String>) -> io::Result<()> {
    let mut socket = default_socket();
    let mut rest = args.collect::<Vec<_>>();
    let i = 0;
    while i < rest.len() {
        if rest[i] == "--socket" {
            let Some(path) = rest.get(i + 1).cloned() else {
                return Err(err("--socket requires a path"));
            };
            socket = PathBuf::from(path);
            rest.drain(i..i + 2);
        } else if let Some(path) = rest[i].strip_prefix("--socket=") {
            socket = PathBuf::from(path);
            rest.remove(i);
        } else {
            break;
        }
    }
    let Some(cmd) = rest.first().map(String::as_str) else {
        eprintln!("{USAGE}");
        return Err(err("missing command"));
    };
    let tail = &rest[1..];
    match cmd {
        "get" => cmd_get(&socket, tail),
        "supported" => cmd_supported(&socket, tail),
        "instances" => cmd_instances(&socket, tail),
        "set" => cmd_set(&socket, tail),
        "add" => cmd_add(&socket, tail),
        "del" | "delete" => cmd_del(&socket, tail),
        "operate" => cmd_operate(&socket, tail),
        "events" => cmd_events(&socket, tail),
        "parts" => {
            print!("{}", super::parts(dot1os_network::sockets(), dot1os_wifi::radios(), dot1os_led::leds()));
            Ok(())
        }
        "slot" => dot1os_init::slot::run_args(tail),
        "leds" => cmd_leds(&socket, tail),
        "capture" => cmd_capture(tail),
        "netconsole" => cmd_netconsole(tail),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err(err(format!("unknown command '{other}'\n{USAGE}"))),
    }
}

struct UdsClient {
    stream: UnixStream,
    from: String,
    to: String,
    next_id: u64,
}

impl UdsClient {
    fn connect(path: &Path) -> io::Result<UdsClient> {
        let mut stream = UnixStream::connect(path).map_err(|e| {
            err(format!(
                "cannot open local TR-369 socket {}: {e} (enable DOT1OS_LOCAL_USP=yes or set Device.LocalAgent.X_ISPX-CO_LocalCLIEnable=true; see docs/hardening.md)",
                path.display()
            ))
        })?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let from = format!("local::cli-{}", std::process::id());
        uds::send(&mut stream, &[(uds::HANDSHAKE, from.as_bytes())])?;
        let tlvs = uds::recv(&mut stream)?;
        let to = tlvs
            .into_iter()
            .find(|(t, _)| *t == uds::HANDSHAKE)
            .map(|(_, v)| String::from_utf8_lossy(&v).into_owned())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| err("local TR-369 socket closed without handshake"))?;
        Ok(UdsClient { stream, from, to, next_id: 1 })
    }

    fn call(&mut self, msg_type: u64, req_field: u32, build: impl FnOnce(&mut Writer)) -> io::Result<(u64, Vec<u8>)> {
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
        let mut rec = Writer::default();
        rec.str(1, "1.3").str(2, &self.to).str(3, &self.from).msg(7, |w| {
            w.bytes(2, &msg.buf);
        });
        uds::send(&mut self.stream, &[(uds::RECORD, &rec.buf)])?;
        self.recv_matching(&id)
    }

    fn recv_matching(&mut self, want_id: &str) -> io::Result<(u64, Vec<u8>)> {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            let (ty, msg_id, body) = self.recv_message()?;
            if msg_id == want_id {
                return Ok((ty, body));
            }
        }
        Err(err(format!("timed out waiting for response to {want_id}")))
    }

    fn recv_message(&mut self) -> io::Result<(u64, String, Vec<u8>)> {
        loop {
            let tlvs = uds::recv(&mut self.stream)?;
            for (t, v) in tlvs {
                if t == uds::ERROR {
                    return Err(err(String::from_utf8_lossy(&v).into_owned()));
                }
                if t != uds::RECORD {
                    continue;
                }
                let rec = fields(&v).map_err(|_| err("malformed USP record"))?;
                let payload = fields(get(&rec, 7).ok_or_else(|| err("missing USP payload"))?.bytes())
                    .map_err(|_| err("malformed USP payload"))?;
                let msg = fields(get(&payload, 2).ok_or_else(|| err("missing USP msg"))?.bytes())
                    .map_err(|_| err("malformed USP msg"))?;
                let hdr = fields(get(&msg, 1).ok_or_else(|| err("missing USP header"))?.bytes())
                    .map_err(|_| err("malformed USP header"))?;
                let msg_id = get(&hdr, 1).map_or("", Value::str).to_string();
                let ty = get(&hdr, 2).map_or(0, Value::uint);
                let body = get(&msg, 2).map_or(&[][..], Value::bytes).to_vec();
                return Ok((ty, msg_id, body));
            }
        }
    }

    fn get(&mut self, paths: &[String]) -> io::Result<BTreeMap<String, String>> {
        let (ty, body) = self.call(MSG_GET, REQ_GET, |w| {
            for p in paths {
                w.str(1, p);
            }
        })?;
        check_top_error(ty, &body)?;
        if ty != MSG_GET_RESP {
            return Err(err(format!("unexpected USP message type {ty}")));
        }
        let body_f = fields(&body).map_err(|_| err("malformed GetResp"))?;
        let resp = fields(get(&body_f, 2).ok_or_else(|| err("missing response body"))?.bytes())
            .map_err(|_| err("malformed response body"))?;
        let get_resp = fields(get(&resp, RESP_GET).ok_or_else(|| err("missing GetResp"))?.bytes())
            .map_err(|_| err("malformed GetResp"))?;
        let mut out = BTreeMap::new();
        for req_path_v in all(&get_resp, 1) {
            let rp = fields(req_path_v.bytes()).map_err(|_| err("malformed req_path_results"))?;
            if let Some(code) = get(&rp, 2).map(Value::uint).filter(|&c| c != 0) {
                let msg = get(&rp, 3).map_or("", Value::str);
                return Err(err(format!("USP error {code}: {msg}")));
            }
            for resolved_v in all(&rp, 4) {
                let res = fields(resolved_v.bytes()).map_err(|_| err("malformed resolved_path_results"))?;
                let obj = get(&res, 1).map_or("", Value::str);
                for (k, v) in map(&res, 2) {
                    out.insert(format!("{obj}{k}"), v.to_string());
                }
            }
        }
        Ok(out)
    }

    fn set(&mut self, groups: &BTreeMap<String, Vec<(String, String)>>) -> io::Result<Vec<(String, String)>> {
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
        if ty != MSG_SET_RESP {
            return Err(err(format!("unexpected USP message type {ty}")));
        }
        let body_f = fields(&body).map_err(|_| err("malformed SetResp"))?;
        let resp = fields(get(&body_f, 2).ok_or_else(|| err("missing response body"))?.bytes())
            .map_err(|_| err("malformed response body"))?;
        let set_resp = fields(get(&resp, RESP_SET).ok_or_else(|| err("missing SetResp"))?.bytes())
            .map_err(|_| err("malformed SetResp"))?;
        let mut updated = Vec::new();
        for res_v in all(&set_resp, 1) {
            let res = fields(res_v.bytes()).map_err(|_| err("malformed updated_obj_results"))?;
            let status = fields(get(&res, 2).ok_or_else(|| err("missing oper_status"))?.bytes())
                .map_err(|_| err("malformed oper_status"))?;
            if let Some(fail_v) = get(&status, 1) {
                let fail = fields(fail_v.bytes()).map_err(|_| err("malformed oper_failure"))?;
                let code = get(&fail, 1).map_or(0, Value::uint);
                let msg = get(&fail, 2).map_or("", Value::str);
                return Err(err(format!("USP error {code}: {msg}")));
            }
            if let Some(ok_v) = get(&status, 2) {
                let ok = fields(ok_v.bytes()).map_err(|_| err("malformed oper_success"))?;
                for inst_v in all(&ok, 1) {
                    let inst = fields(inst_v.bytes()).map_err(|_| err("malformed updated_inst_results"))?;
                    let path = get(&inst, 1).map_or("", Value::str);
                    for (k, v) in map(&inst, 3) {
                        updated.push((format!("{path}{k}"), v.to_string()));
                    }
                }
            }
        }
        Ok(updated)
    }

    fn operate(&mut self, command: &str, args: &[(String, String)]) -> io::Result<BTreeMap<String, String>> {
        let cmd_key = format!("cli-op-{}", self.next_id);
        let (ty, body) = self.call(MSG_OPERATE, REQ_OPERATE, |w| {
            w.str(1, command).str(2, &cmd_key).bool(3, true);
            for (k, v) in args {
                w.entry(4, k, v);
            }
        })?;
        check_top_error(ty, &body)?;
        if ty != MSG_OPERATE_RESP {
            return Err(err(format!("unexpected USP message type {ty}")));
        }
        let body_f = fields(&body).map_err(|_| err("malformed OperateResp"))?;
        let resp = fields(get(&body_f, 2).ok_or_else(|| err("missing response body"))?.bytes())
            .map_err(|_| err("malformed response body"))?;
        let op_resp = fields(get(&resp, RESP_OPERATE).ok_or_else(|| err("missing OperateResp"))?.bytes())
            .map_err(|_| err("malformed OperateResp"))?;
        let res = fields(get(&op_resp, 1).ok_or_else(|| err("missing operation_results"))?.bytes())
            .map_err(|_| err("malformed operation_results"))?;
        if let Some(fail_v) = get(&res, 4) {
            let fail = fields(fail_v.bytes()).map_err(|_| err("malformed cmd_failure"))?;
            let code = get(&fail, 1).map_or(0, Value::uint);
            let msg = get(&fail, 2).map_or("", Value::str);
            return Err(err(format!("USP error {code}: {msg}")));
        }
        if let Some(out_v) = get(&res, 3) {
            let out_f = fields(out_v.bytes()).map_err(|_| err("malformed req_output_args"))?;
            let mut map_out = BTreeMap::new();
            for (k, v) in map(&out_f, 1) {
                map_out.insert(k.to_string(), v.to_string());
            }
            return Ok(map_out);
        }
        if get(&res, 2).is_some() {
            return self.wait_operation_complete(&cmd_key);
        }
        Ok(BTreeMap::new())
    }

    fn wait_operation_complete(&mut self, want_key: &str) -> io::Result<BTreeMap<String, String>> {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            let (ty, _, body) = self.recv_message()?;
            if ty != MSG_NOTIFY {
                continue;
            }
            let Ok(body_f) = fields(&body) else { continue };
            let Some(req_v) = get(&body_f, 1) else { continue };
            let Ok(req) = fields(req_v.bytes()) else { continue };
            let Some(notify_v) = get(&req, 8) else { continue };
            let Ok(notify) = fields(notify_v.bytes()) else { continue };
            let Some(oc_v) = get(&notify, 7) else { continue };
            let Ok(oc) = fields(oc_v.bytes()) else { continue };
            let key = get(&oc, 3).map_or("", Value::str);
            if key != want_key {
                continue;
            }
            if let Some(fail_v) = get(&oc, 5) {
                let fail = fields(fail_v.bytes()).map_err(|_| err("malformed cmd_failure"))?;
                let code = get(&fail, 1).map_or(0, Value::uint);
                let msg = get(&fail, 2).map_or("", Value::str);
                return Err(err(format!("USP error {code}: {msg}")));
            }
            let mut out = BTreeMap::new();
            if let Some(ok_v) = get(&oc, 4) {
                let ok = fields(ok_v.bytes()).map_err(|_| err("malformed req_output_args"))?;
                for (k, v) in map(&ok, 1) {
                    out.insert(k.to_string(), v.to_string());
                }
            }
            return Ok(out);
        }
        Err(err(format!("timed out waiting for OperationComplete for {want_key}")))
    }
}

fn check_top_error(ty: u64, body: &[u8]) -> io::Result<()> {
    if ty != MSG_ERROR {
        return Ok(());
    }
    let body_f = fields(body).map_err(|_| err("malformed Error"))?;
    let err_f = fields(get(&body_f, 3).ok_or_else(|| err("missing Error body"))?.bytes())
        .map_err(|_| err("malformed Error body"))?;
    let code = get(&err_f, 1).map_or(0, Value::uint);
    let msg = get(&err_f, 2).map_or("", Value::str);
    Err(err(format!("USP error {code}: {msg}")))
}

fn split_json_flag(args: &[String]) -> (bool, Vec<String>) {
    let mut json = false;
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        if a == "--json" {
            json = true;
        } else {
            out.push(a.clone());
        }
    }
    (json, out)
}

fn group_set_args(args: &[String]) -> io::Result<BTreeMap<String, Vec<(String, String)>>> {
    if args.is_empty() {
        return Err(err("usage: dot1oscli set <path>=<value>..."));
    }
    let mut groups: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for item in args {
        let Some((path, val)) = item.split_once('=') else {
            return Err(err(format!("expected <path>=<value>, got '{item}'")));
        };
        let Some(dot) = path.rfind('.') else {
            return Err(err(format!("parameter path '{path}' must include an object prefix")));
        };
        let (obj, leaf) = path.split_at(dot + 1);
        if leaf.is_empty() {
            return Err(err(format!("missing parameter name in '{path}'")));
        }
        groups.entry(obj.to_string()).or_default().push((leaf.to_string(), val.to_string()));
    }
    Ok(groups)
}

fn parse_kv_args(args: &[String]) -> io::Result<Vec<(String, String)>> {
    let mut out = Vec::with_capacity(args.len());
    for item in args {
        let Some((k, v)) = item.split_once('=') else {
            return Err(err(format!("expected <name>=<value>, got '{item}'")));
        };
        out.push((k.to_string(), v.to_string()));
    }
    Ok(out)
}

fn cmd_get(socket: &Path, args: &[String]) -> io::Result<()> {
    let (json, paths) = split_json_flag(args);
    if paths.is_empty() {
        return Err(err("usage: dot1oscli get [--json] <path>..."));
    }
    let mut client = UdsClient::connect(socket)?;
    let vals = client.get(&paths)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&vals).map_err(io::Error::other)?);
    } else {
        for (k, v) in vals {
            println!("{k} = {v}");
        }
    }
    Ok(())
}

fn parse_supported_args(args: &[String]) -> io::Result<(bool, bool, Vec<String>)> {
    let mut json = false;
    let mut first_level = false;
    let mut paths = Vec::new();
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            "--first-level" => first_level = true,
            _ => paths.push(a.clone()),
        }
    }
    if paths.is_empty() {
        return Err(err("usage: dot1oscli supported [--json] [--first-level] <path>..."));
    }
    Ok((json, first_level, paths))
}

fn value_type_name(kind: u64) -> &'static str {
    match kind {
        2 => "bool",
        3 => "dateTime",
        7 => "int",
        9 => "uint",
        10 => "ulong",
        _ => "string",
    }
}

fn push_json_str(buf: &mut String, s: &str) {
    buf.push('"');
    for ch in s.chars() {
        match ch {
            '"' => buf.push_str("\\\""),
            '\\' => buf.push_str("\\\\"),
            '\n' => buf.push_str("\\n"),
            '\r' => buf.push_str("\\r"),
            '\t' => buf.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let hex = b"0123456789abcdef";
                let b = c as u8;
                buf.push_str("\\u00");
                buf.push(hex[(b >> 4) as usize] as char);
                buf.push(hex[(b & 0xf) as usize] as char);
            }
            c => buf.push(c),
        }
    }
    buf.push('"');
}

fn push_json_str_list(buf: &mut String, items: &[&str]) {
    buf.push('[');
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            buf.push(',');
        }
        push_json_str(buf, s);
    }
    buf.push(']');
}

fn cmd_supported(socket: &Path, args: &[String]) -> io::Result<()> {
    let (json, first_level, paths) = parse_supported_args(args)?;
    let mut client = UdsClient::connect(socket)?;
    let (ty, body) = client.call(MSG_GET_SUPPORTED_DM, REQ_GET_SUPPORTED_DM, |w| {
        for p in &paths {
            w.str(1, p);
        }
        w.bool(2, first_level).bool(3, true).bool(4, true).bool(5, true);
    })?;
    check_top_error(ty, &body)?;
    if ty != MSG_GET_SUPPORTED_DM_RESP {
        return Err(err(format!("unexpected USP message type {ty}")));
    }
    let body_f = fields(&body).map_err(|_| err("malformed GetSupportedDMResp"))?;
    let resp = fields(get(&body_f, 2).ok_or_else(|| err("missing response body"))?.bytes())
        .map_err(|_| err("malformed response body"))?;
    let gsdm = fields(get(&resp, RESP_GET_SUPPORTED_DM).ok_or_else(|| err("missing GetSupportedDMResp"))?.bytes())
        .map_err(|_| err("malformed GetSupportedDMResp"))?;
    let mut jbuf = String::from("{");
    let mut first_obj = true;
    for res_v in all(&gsdm, 1) {
        let res = fields(res_v.bytes()).map_err(|_| err("malformed req_obj_results"))?;
        if let Some(code) = get(&res, 2).map(Value::uint).filter(|&c| c != 0) {
            return Err(err(format!("USP error {code}: {}", get(&res, 3).map_or("", Value::str))));
        }
        for obj_v in all(&res, 5) {
            let obj = fields(obj_v.bytes()).map_err(|_| err("malformed supported_obj"))?;
            let path = get(&obj, 1).map_or("", Value::str);
            let creatable = get(&obj, 2).is_some_and(|v| v.uint() != 0);
            let table = get(&obj, 3).is_some_and(|v| v.uint() != 0);
            if json {
                if !first_obj {
                    jbuf.push(',');
                }
                first_obj = false;
                push_json_str(&mut jbuf, path);
                jbuf.push_str(":{\"table\":");
                jbuf.push_str(if table { "true" } else { "false" });
                jbuf.push_str(",\"creatable\":");
                jbuf.push_str(if creatable { "true" } else { "false" });
                jbuf.push_str(",\"keys\":[");
                let mut first_k = true;
                for k_v in all(&obj, 8) {
                    if let Ok(k) = fields(k_v.bytes()) {
                        for s in all(&k, 1).map(Value::str) {
                            if !first_k {
                                jbuf.push(',');
                            }
                            first_k = false;
                            push_json_str(&mut jbuf, s);
                        }
                    }
                }
                jbuf.push_str("],\"params\":{");
                let mut first = true;
                for p_v in all(&obj, 6) {
                    let Ok(p) = fields(p_v.bytes()) else { continue };
                    let name = get(&p, 1).map_or("", Value::str);
                    let writable = get(&p, 2).is_some_and(|v| v.uint() != 0);
                    let vtype = value_type_name(get(&p, 3).map_or(8, Value::uint));
                    if !first {
                        jbuf.push(',');
                    }
                    first = false;
                    push_json_str(&mut jbuf, name);
                    jbuf.push_str(":{\"type\":");
                    push_json_str(&mut jbuf, vtype);
                    jbuf.push_str(",\"writable\":");
                    jbuf.push_str(if writable { "true" } else { "false" });
                    jbuf.push('}');
                }
                jbuf.push_str("},\"commands\":{");
                let mut first = true;
                for c_v in all(&obj, 4) {
                    let Ok(c) = fields(c_v.bytes()) else { continue };
                    let name = get(&c, 1).map_or("", Value::str);
                    let input: Vec<&str> = all(&c, 2).map(Value::str).collect();
                    let output: Vec<&str> = all(&c, 3).map(Value::str).collect();
                    if !first {
                        jbuf.push(',');
                    }
                    first = false;
                    push_json_str(&mut jbuf, name);
                    jbuf.push_str(":{\"input\":");
                    push_json_str_list(&mut jbuf, &input);
                    jbuf.push_str(",\"output\":");
                    push_json_str_list(&mut jbuf, &output);
                    jbuf.push('}');
                }
                jbuf.push_str("},\"events\":{");
                let mut first = true;
                for e_v in all(&obj, 5) {
                    let Ok(e) = fields(e_v.bytes()) else { continue };
                    let name = get(&e, 1).map_or("", Value::str);
                    let flist: Vec<&str> = all(&e, 2).map(Value::str).collect();
                    if !first {
                        jbuf.push(',');
                    }
                    first = false;
                    push_json_str(&mut jbuf, name);
                    jbuf.push_str(":{\"fields\":");
                    push_json_str_list(&mut jbuf, &flist);
                    jbuf.push('}');
                }
                jbuf.push_str("}}");
            } else {
                let tag = match (table, creatable) {
                    (true, true) => " [table, creatable]",
                    (true, false) => " [table]",
                    (false, true) => " [creatable]",
                    (false, false) => "",
                };
                println!("{path}{tag}");
                for p_v in all(&obj, 6) {
                    let Ok(p) = fields(p_v.bytes()) else { continue };
                    let name = get(&p, 1).map_or("", Value::str);
                    let rw = if get(&p, 2).is_some_and(|v| v.uint() != 0) { "rw" } else { "ro" };
                    let vtype = value_type_name(get(&p, 3).map_or(8, Value::uint));
                    println!("  {name} ({vtype}, {rw})");
                }
                for c_v in all(&obj, 4) {
                    let Ok(c) = fields(c_v.bytes()) else { continue };
                    let name = get(&c, 1).map_or("", Value::str);
                    let inp = all(&c, 2).map(Value::str).collect::<Vec<_>>().join(", ");
                    let outp = all(&c, 3).map(Value::str).collect::<Vec<_>>().join(", ");
                    if outp.is_empty() {
                        println!("  command {name}({inp})");
                    } else {
                        println!("  command {name}({inp}) returns ({outp})");
                    }
                }
                for e_v in all(&obj, 5) {
                    let Ok(e) = fields(e_v.bytes()) else { continue };
                    let name = get(&e, 1).map_or("", Value::str);
                    let fs = all(&e, 2).map(Value::str).collect::<Vec<_>>().join(", ");
                    println!("  event {name}({fs})");
                }
            }
        }
    }
    if json {
        jbuf.push('}');
        println!("{jbuf}");
    }
    Ok(())
}

fn cmd_instances(socket: &Path, args: &[String]) -> io::Result<()> {
    let (json, paths) = split_json_flag(args);
    if paths.is_empty() {
        return Err(err("usage: dot1oscli instances [--json] <path>..."));
    }
    let mut client = UdsClient::connect(socket)?;
    let (ty, body) = client.call(MSG_GET_INSTANCES, REQ_GET_INSTANCES, |w| {
        for p in &paths {
            w.str(1, p);
        }
        w.bool(2, false);
    })?;
    check_top_error(ty, &body)?;
    if ty != MSG_GET_INSTANCES_RESP {
        return Err(err(format!("unexpected USP message type {ty}")));
    }
    let body_f = fields(&body).map_err(|_| err("malformed GetInstancesResp"))?;
    let resp = fields(get(&body_f, 2).ok_or_else(|| err("missing response body"))?.bytes())
        .map_err(|_| err("malformed response body"))?;
    let gi = fields(get(&resp, RESP_GET_INSTANCES).ok_or_else(|| err("missing GetInstancesResp"))?.bytes())
        .map_err(|_| err("malformed GetInstancesResp"))?;
    let mut rows: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for rp_v in all(&gi, 1) {
        let rp = fields(rp_v.bytes()).map_err(|_| err("malformed req_path_results"))?;
        if let Some(code) = get(&rp, 2).map(Value::uint).filter(|&c| c != 0) {
            return Err(err(format!("USP error {code}: {}", get(&rp, 3).map_or("", Value::str))));
        }
        for inst_v in all(&rp, 4) {
            let inst = fields(inst_v.bytes()).map_err(|_| err("malformed curr_instance"))?;
            let path = get(&inst, 1).map_or("", Value::str).to_string();
            let keys = map(&inst, 2).into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            rows.insert(path, keys);
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&rows).map_err(io::Error::other)?);
    } else {
        for (path, keys) in rows {
            let desc = keys.into_iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" ");
            if desc.is_empty() { println!("{path}") } else { println!("{path}  {desc}") }
        }
    }
    Ok(())
}

fn cmd_set(socket: &Path, args: &[String]) -> io::Result<()> {
    let groups = group_set_args(args)?;
    let mut client = UdsClient::connect(socket)?;
    for (k, v) in client.set(&groups)? {
        println!("{k} = {v}");
    }
    Ok(())
}

fn cmd_add(socket: &Path, args: &[String]) -> io::Result<()> {
    let Some((table, rest)) = args.split_first() else {
        return Err(err("usage: dot1oscli add <table> [<param>=<value>...]"));
    };
    let kvs = parse_kv_args(rest)?;
    let mut client = UdsClient::connect(socket)?;
    let (ty, body) = client.call(MSG_ADD, REQ_ADD, |w| {
        w.bool(1, false).msg(2, |w| {
            w.str(1, table);
            for (k, v) in &kvs {
                w.msg(2, |w| {
                    w.str(1, k).str(2, v).bool(3, true);
                });
            }
        });
    })?;
    check_top_error(ty, &body)?;
    if ty != MSG_ADD_RESP {
        return Err(err(format!("unexpected USP message type {ty}")));
    }
    let body_f = fields(&body).map_err(|_| err("malformed AddResp"))?;
    let resp = fields(get(&body_f, 2).ok_or_else(|| err("missing response body"))?.bytes())
        .map_err(|_| err("malformed response body"))?;
    let add_resp = fields(get(&resp, RESP_ADD).ok_or_else(|| err("missing AddResp"))?.bytes())
        .map_err(|_| err("malformed AddResp"))?;
    for cr_v in all(&add_resp, 1) {
        let cr = fields(cr_v.bytes()).map_err(|_| err("malformed created_obj_results"))?;
        let status = fields(get(&cr, 2).ok_or_else(|| err("missing oper_status"))?.bytes())
            .map_err(|_| err("malformed oper_status"))?;
        if let Some(fail_v) = get(&status, 1) {
            let fail = fields(fail_v.bytes()).map_err(|_| err("malformed oper_failure"))?;
            return Err(err(format!(
                "USP error {}: {}",
                get(&fail, 1).map_or(0, Value::uint),
                get(&fail, 2).map_or("", Value::str)
            )));
        }
        if let Some(ok_v) = get(&status, 2) {
            let ok = fields(ok_v.bytes()).map_err(|_| err("malformed oper_success"))?;
            println!("{}", get(&ok, 1).map_or("", Value::str));
        }
    }
    Ok(())
}

fn cmd_del(socket: &Path, args: &[String]) -> io::Result<()> {
    if args.is_empty() {
        return Err(err("usage: dot1oscli del <path>..."));
    }
    let mut client = UdsClient::connect(socket)?;
    let (ty, body) = client.call(MSG_DELETE, REQ_DELETE, |w| {
        w.bool(1, false);
        for p in args {
            w.str(2, p);
        }
    })?;
    check_top_error(ty, &body)?;
    if ty != MSG_DELETE_RESP {
        return Err(err(format!("unexpected USP message type {ty}")));
    }
    let body_f = fields(&body).map_err(|_| err("malformed DeleteResp"))?;
    let resp = fields(get(&body_f, 2).ok_or_else(|| err("missing response body"))?.bytes())
        .map_err(|_| err("malformed response body"))?;
    let del_resp = fields(get(&resp, RESP_DELETE).ok_or_else(|| err("missing DeleteResp"))?.bytes())
        .map_err(|_| err("malformed DeleteResp"))?;
    for dr_v in all(&del_resp, 1) {
        let dr = fields(dr_v.bytes()).map_err(|_| err("malformed deleted_obj_results"))?;
        let status = fields(get(&dr, 2).ok_or_else(|| err("missing oper_status"))?.bytes())
            .map_err(|_| err("malformed oper_status"))?;
        if let Some(fail_v) = get(&status, 1) {
            let fail = fields(fail_v.bytes()).map_err(|_| err("malformed oper_failure"))?;
            return Err(err(format!(
                "USP error {}: {}",
                get(&fail, 1).map_or(0, Value::uint),
                get(&fail, 2).map_or("", Value::str)
            )));
        }
        if let Some(ok_v) = get(&status, 2) {
            let ok = fields(ok_v.bytes()).map_err(|_| err("malformed oper_success"))?;
            for path_v in all(&ok, 1) {
                println!("{}", path_v.str());
            }
        }
    }
    Ok(())
}

fn cmd_operate(socket: &Path, args: &[String]) -> io::Result<()> {
    let (json, rest) = split_json_flag(args);
    let Some((command, kv_args)) = rest.split_first() else {
        return Err(err("usage: dot1oscli operate [--json] <command> [<arg>=<value>...]"));
    };
    let kvs = parse_kv_args(kv_args)?;
    let mut client = UdsClient::connect(socket)?;
    let out = client.operate(command, &kvs)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&out).map_err(io::Error::other)?);
    } else {
        for (k, v) in out {
            println!("{k} = {v}");
        }
    }
    Ok(())
}

fn cmd_events(socket: &Path, args: &[String]) -> io::Result<()> {
    let mut json = false;
    let mut op_args = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--since" => {
                let v = args.get(i + 1).ok_or_else(|| err("--since requires a value"))?;
                op_args.push(("Since".into(), v.clone()));
                i += 1;
            }
            "--until" => {
                let v = args.get(i + 1).ok_or_else(|| err("--until requires a value"))?;
                op_args.push(("Until".into(), v.clone()));
                i += 1;
            }
            "--filter" => {
                let v = args.get(i + 1).ok_or_else(|| err("--filter requires a prefix"))?;
                op_args.push(("ReferenceList".into(), v.clone()));
                i += 1;
            }
            other => return Err(err(format!("unknown events flag '{other}'"))),
        }
        i += 1;
    }
    let mut client = UdsClient::connect(socket)?;
    let out = client.operate(REPLAY_CMD, &op_args)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&out).map_err(io::Error::other)?);
    } else {
        let count = out.get("EventCount").map_or("0", String::as_str);
        let start = out.get("BufferStart").map_or("", String::as_str);
        let truncated = out.get("Truncated").map_or("false", String::as_str);
        println!("events={count} buffer_start={start} truncated={truncated}");
        if let Some(raw) = out.get("Events")
            && let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(raw)
        {
            for item in items {
                println!(
                    "  #{} {} {} {:?}",
                    item.get("seq").and_then(serde_json::Value::as_u64).unwrap_or(0),
                    item.get("last_time").and_then(serde_json::Value::as_str).unwrap_or(""),
                    item.get("path").and_then(serde_json::Value::as_str).unwrap_or(""),
                    item.get("values").unwrap_or(&serde_json::Value::Null)
                );
            }
        }
    }
    Ok(())
}

fn cmd_leds(socket: &Path, args: &[String]) -> io::Result<()> {
    match args {
        [sub] if sub == "probe" => leds_probe(socket, false, 0),
        [sub, flag] if sub == "probe" && flag == "--auto" => leds_probe(socket, true, 3),
        [sub, flag, secs] if sub == "probe" && flag == "--auto" => {
            let secs = secs.parse::<u64>().map_err(|_| err("--auto seconds must be a number"))?;
            leds_probe(socket, true, secs)
        }
        _ => Err(err("usage: dot1oscli leds probe [--auto [seconds]]")),
    }
}

fn leds_probe(socket: &Path, auto: bool, secs: u64) -> io::Result<()> {
    let mut client = UdsClient::connect(socket)?;
    let vals = client.get(&["Device.LEDs.LED.".to_string()])?;
    let mut rows: BTreeMap<String, (String, String, String)> = BTreeMap::new();
    for (k, v) in vals {
        let Some(rest) = k.strip_prefix("Device.LEDs.LED.") else { continue };
        let Some((idx, leaf)) = rest.split_once('.') else { continue };
        let entry = rows.entry(format!("Device.LEDs.LED.{idx}.")).or_default();
        match leaf {
            "Alias" => entry.0 = v,
            "Enable" => entry.1 = v,
            "X_ISPX-CO_Trigger" => entry.2 = v,
            _ => {}
        }
    }
    if rows.is_empty() {
        println!("no LEDs found under Device.LEDs.LED.");
        return Ok(());
    }
    let set_all_off = |c: &mut UdsClient| {
        let mut groups = BTreeMap::new();
        for row in rows.keys() {
            groups.insert(row.clone(), vec![("Enable".to_string(), "false".to_string())]);
        }
        let _ = c.set(&groups);
    };
    set_all_off(&mut client);

    let mut out_lines = vec!["[leds]".to_string()];
    let total = rows.len();
    let probe_res: io::Result<()> = (|| {
        for (i, (row, (alias, _, _))) in rows.iter().enumerate() {
            let mut g = BTreeMap::new();
            g.insert(
                row.clone(),
                vec![("Enable".to_string(), "true".to_string()), ("X_ISPX-CO_Trigger".to_string(), "timer".into())],
            );
            if client.set(&g).is_err() {
                g.insert(
                    row.clone(),
                    vec![
                        ("Enable".to_string(), "true".to_string()),
                        ("X_ISPX-CO_Trigger".to_string(), "default-on".into()),
                    ],
                );
                client.set(&g)?;
            }
            println!("[{}/{total}] {alias} ({row})", i + 1);
            if auto {
                if secs > 0 {
                    std::thread::sleep(Duration::from_secs(secs));
                }
                out_lines.push(format!("{} = {{ at = \"{alias}\" }}", i + 1));
            } else {
                print!("  label (empty to skip): ");
                let _ = io::stdout().flush();
                let mut label = String::new();
                io::stdin().lock().read_line(&mut label)?;
                let label = label.trim();
                if !label.is_empty() {
                    print!("  trigger (default-on, wan, wifi, netdev:<iface>, or empty): ");
                    let _ = io::stdout().flush();
                    let mut trig = String::new();
                    io::stdin().lock().read_line(&mut trig)?;
                    let trig = trig.trim();
                    if trig.is_empty() {
                        out_lines.push(format!("{} = {{ label = \"{label}\", at = \"{alias}\" }}", i + 1));
                    } else {
                        out_lines.push(format!(
                            "{} = {{ label = \"{label}\", at = \"{alias}\", X_ISPX-CO_Trigger = \"{trig}\" }}",
                            i + 1
                        ));
                    }
                }
            }
            let mut off = BTreeMap::new();
            off.insert(row.clone(), vec![("Enable".to_string(), "false".to_string())]);
            let _ = client.set(&off);
        }
        Ok(())
    })();

    // Always restore original Enable and X_ISPX-CO_Trigger values.
    let mut restore = BTreeMap::new();
    for (row, (_, enable, trig)) in &rows {
        restore.insert(
            row.clone(),
            vec![("Enable".to_string(), enable.clone()), ("X_ISPX-CO_Trigger".to_string(), trig.clone())],
        );
    }
    let _ = client.set(&restore);
    probe_res?;
    println!();
    for line in out_lines {
        println!("{line}");
    }
    Ok(())
}

fn read_opt(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).map_or_else(|_| String::new(), |s| s.trim_end().to_string())
}

fn build_capture() -> String {
    let mut out = String::new();
    let section = |out: &mut String, title: &str, body: &str| {
        *out += &format!("=== {title} ===\n");
        if !body.is_empty() {
            *out += body;
            if !body.ends_with('\n') {
                out.push('\n');
            }
        }
    };
    section(&mut out, "CMDLINE", &read_opt("/proc/cmdline"));
    section(&mut out, "VERSION", &read_opt("/proc/version"));
    section(&mut out, "CPUINFO", &read_opt("/proc/cpuinfo"));
    section(&mut out, "MEMINFO", &read_opt("/proc/meminfo"));
    section(&mut out, "MTD", &read_opt("/proc/mtd"));

    let mut ubi = String::new();
    if let Ok(entries) = fs::read_dir("/sys/class/ubi") {
        let mut names = entries.flatten().map(|e| e.path()).collect::<Vec<_>>();
        names.sort();
        for p in names {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            if p.join("name").exists() {
                ubi += &format!(
                    "{name}: name={} bytes={} corrupted={}\n",
                    read_opt(p.join("name")),
                    read_opt(p.join("data_bytes")),
                    read_opt(p.join("corrupted"))
                );
            }
        }
    }
    section(&mut out, "UBI", &ubi);

    let mut net = String::new();
    if let Ok(entries) = fs::read_dir("/sys/class/net") {
        let mut names = entries.flatten().map(|e| e.path()).collect::<Vec<_>>();
        names.sort();
        for p in names {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            net += &format!(
                "{name}: state={} mac={} carrier={} mtu={}\n",
                read_opt(p.join("operstate")),
                read_opt(p.join("address")),
                read_opt(p.join("carrier")),
                read_opt(p.join("mtu"))
            );
        }
    }
    section(&mut out, "NET", &net);

    let mut leds = String::new();
    if let Ok(entries) = fs::read_dir("/sys/class/leds") {
        let mut names = entries.flatten().map(|e| e.path()).collect::<Vec<_>>();
        names.sort();
        for p in names {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            leds += &format!(
                "{name}: brightness={}/{} trigger={}\n",
                read_opt(p.join("brightness")),
                read_opt(p.join("max_brightness")),
                read_opt(p.join("trigger"))
            );
        }
    }
    section(&mut out, "LEDS", &leds);
    section(&mut out, "STAT", &read_opt("/proc/stat"));
    section(&mut out, "INTERRUPTS", &read_opt("/proc/interrupts"));

    let mut pstore = String::new();
    if let Ok(entries) = fs::read_dir("/sys/fs/pstore") {
        for e in entries.flatten() {
            pstore += &format!("{}\n", e.file_name().to_string_lossy());
        }
    }
    section(&mut out, "PSTORE", &pstore);
    out
}

fn cmd_capture(args: &[String]) -> io::Result<()> {
    let data = build_capture();
    match args {
        [] => {
            print!("{data}");
            Ok(())
        }
        [file] => {
            fs::write(file, &data)?;
            println!("wrote {file} ({} bytes)", data.len());
            Ok(())
        }
        _ => Err(err("usage: dot1oscli capture [output-file]")),
    }
}

#[derive(Debug, PartialEq)]
struct NetconsoleCfg {
    target_ip: String,
    target_port: u16,
    iface: Option<String>,
    local_port: u16,
    mac: Option<String>,
}

fn parse_netconsole_enable(args: &[String]) -> io::Result<NetconsoleCfg> {
    let mut mac = None;
    let mut pos = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--mac" {
            let m = args.get(i + 1).ok_or_else(|| err("--mac requires an address"))?;
            mac = Some(m.clone());
            i += 1;
        } else {
            pos.push(args[i].clone());
        }
        i += 1;
    }
    let Some(target_ip) = pos.first().cloned() else {
        return Err(err(
            "usage: dot1oscli netconsole enable <target-ip> [target-port] [iface] [local-port] [--mac MAC]",
        ));
    };
    let target_port = match pos.get(1) {
        Some(p) => p.parse::<u16>().map_err(|_| err("invalid target-port"))?,
        None => 6666,
    };
    let iface = pos.get(2).cloned();
    let local_port = match pos.get(3) {
        Some(p) => p.parse::<u16>().map_err(|_| err("invalid local-port"))?,
        None => 6665,
    };
    Ok(NetconsoleCfg { target_ip, target_port, iface, local_port, mac })
}

fn arp_mac(ip: &str) -> Option<(String, String)> {
    let text = fs::read_to_string("/proc/net/arp").ok()?;
    for line in text.lines().skip(1) {
        let cols = line.split_whitespace().collect::<Vec<_>>();
        if cols.len() >= 6 && cols[0] == ip && cols[3] != "00:00:00:00:00:00" {
            return Some((cols[3].to_string(), cols[5].to_string()));
        }
    }
    None
}

fn cmd_netconsole(args: &[String]) -> io::Result<()> {
    let Some((sub, rest)) = args.split_first() else {
        return Err(err("usage: dot1oscli netconsole <status | enable ... | disable>"));
    };
    let dir = Path::new(NETCONSOLE_DIR);
    match sub.as_str() {
        "status" => {
            if !dir.exists() {
                println!("netconsole: disabled");
                return Ok(());
            }
            for f in ["enabled", "dev_name", "local_port", "remote_ip", "remote_port", "remote_mac"] {
                println!("{f} = {}", read_opt(dir.join(f)));
            }
            Ok(())
        }
        "disable" => {
            if dir.exists() {
                let _ = fs::write(dir.join("enabled"), "0\n");
                let _ = fs::remove_dir(dir);
            }
            println!("netconsole: disabled");
            Ok(())
        }
        "enable" => {
            let cfg = parse_netconsole_enable(rest)?;
            if !Path::new(CONFIGFS_ROOT).join("netconsole").exists() {
                let _ =
                    rustix::mount::mount("none", CONFIGFS_ROOT, "configfs", rustix::mount::MountFlags::empty(), None);
            }
            if !Path::new(CONFIGFS_ROOT).join("netconsole").exists() {
                return Err(err(
                    "dynamic netconsole is not available in this kernel (missing CONFIG_NETCONSOLE_DYNAMIC / configfs; use a diag image)",
                ));
            }
            let (mac, arp_iface) = match cfg.mac {
                Some(m) => (m, None),
                None => match arp_mac(&cfg.target_ip) {
                    Some((m, dev)) => (m, Some(dev)),
                    None => {
                        return Err(err(format!(
                            "no ARP entry for {}; pass --mac <mac> or ping target first",
                            cfg.target_ip
                        )));
                    }
                },
            };
            let iface =
                cfg.iface.or(arp_iface).ok_or_else(|| err("missing interface name; pass [iface] after target-port"))?;
            fs::create_dir_all(dir)?;
            let _ = fs::write(dir.join("enabled"), "0\n");
            fs::write(dir.join("dev_name"), format!("{iface}\n"))?;
            fs::write(dir.join("local_port"), format!("{}\n", cfg.local_port))?;
            fs::write(dir.join("remote_ip"), format!("{}\n", cfg.target_ip))?;
            fs::write(dir.join("remote_port"), format!("{}\n", cfg.target_port))?;
            fs::write(dir.join("remote_mac"), format!("{mac}\n"))?;
            fs::write(dir.join("enabled"), "1\n")?;
            println!("netconsole: enabled -> {}:{} via {} ({mac})", cfg.target_ip, cfg.target_port, iface);
            Ok(())
        }
        other => Err(err(format!("unknown netconsole command '{other}'"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_set_parameters_by_object() {
        let args = vec![
            "Device.WiFi.Radio.1.Channel=36".into(),
            "Device.WiFi.Radio.1.Enable=true".into(),
            "Device.LocalAgent.X_ISPX-CO_LocalCLIEnable=true".into(),
        ];
        let g = group_set_args(&args).unwrap();
        assert_eq!(g["Device.WiFi.Radio.1."], vec![("Channel".into(), "36".into()), ("Enable".into(), "true".into())]);
        assert_eq!(g["Device.LocalAgent."], vec![("X_ISPX-CO_LocalCLIEnable".into(), "true".into())]);
        assert!(group_set_args(&["bad".into()]).is_err());
        assert!(group_set_args(&["NoDot=1".into()]).is_err());
        assert!(group_set_args(&["Trailing.=1".into()]).is_err());
    }

    #[test]
    fn parses_netconsole_enable_arguments() {
        let args = vec![
            "192.0.2.10".into(),
            "7777".into(),
            "eth0".into(),
            "6000".into(),
            "--mac".into(),
            "aa:bb:cc:dd:ee:ff".into(),
        ];
        assert_eq!(
            parse_netconsole_enable(&args).unwrap(),
            NetconsoleCfg {
                target_ip: "192.0.2.10".into(),
                target_port: 7777,
                iface: Some("eth0".into()),
                local_port: 6000,
                mac: Some("aa:bb:cc:dd:ee:ff".into()),
            }
        );
        let minimal = parse_netconsole_enable(&["192.0.2.10".into()]).unwrap();
        assert_eq!((minimal.target_port, minimal.local_port, minimal.iface), (6666, 6665, None));
        assert!(parse_netconsole_enable(&[]).is_err());
    }

    #[test]
    fn parses_supported_flags_and_paths() {
        let args = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse_supported_args(&args(&["--json", "--first-level", "Device."])).unwrap(),
            (true, true, vec!["Device.".into()])
        );
        assert_eq!(
            parse_supported_args(&args(&["Device.WiFi.", "--first-level", "Device.IP."])).unwrap(),
            (false, true, vec!["Device.WiFi.".into(), "Device.IP.".into()])
        );
        assert!(parse_supported_args(&args(&["--json"])).is_err());
    }

    #[test]
    fn capture_includes_core_sections() {
        let out = build_capture();
        for section in ["=== CMDLINE ===", "=== CPUINFO ===", "=== MEMINFO ===", "=== NET ==="] {
            assert!(out.contains(section), "missing {section}");
        }
    }
}

//! TR-369 USP Service protocol codecs and policy checks for `broker_controller_path`.

use super::model::Model;
use super::pb::{Value, Writer, all, fields, get, map};
use dot1os_bus::{Def, Kind, under};
use std::collections::{BTreeMap, BTreeSet};

pub const CONTROLLER_SOCKET_NAME: &str = "broker_controller_path";
pub const MAX_REGISTERED_PATHS_PER_APP: usize = 8;
pub const MAX_SERVICE_DEFS: usize = 512;
pub const MAX_SERVICE_INFLIGHT: usize = 32;

// USP message types (usp-msg-1-5.proto).
pub const ERROR: u64 = 0;
pub const GET: u64 = 1;
pub const GET_RESP: u64 = 2;
pub const NOTIFY: u64 = 3;
pub const SET_RESP: u64 = 5;
pub const ADD: u64 = 8;
pub const ADD_RESP: u64 = 9;
pub const DELETE: u64 = 10;
pub const DELETE_RESP: u64 = 11;
pub const GET_SUPPORTED_DM: u64 = 12;
pub const GET_SUPPORTED_DM_RESP: u64 = 13;
pub const GET_INSTANCES_RESP: u64 = 15;
pub const NOTIFY_RESP: u64 = 16;
pub const REGISTER: u64 = 19;
pub const REGISTER_RESP: u64 = 20;
pub const DEREGISTER: u64 = 21;
pub const DEREGISTER_RESP: u64 = 22;

pub const ERR_PERMISSION_DENIED: u32 = 7006;
pub const ERR_INVALID_PATH: u32 = 7026;
pub const ERR_REG_FAILED: u32 = 7030;

const SUBS: &str = "Device.LocalAgent.Subscription.";

/// Non-generic USP Record wrapper to keep ARM binary size small.
pub fn wrap_record(from: &str, to: &str, msg_id: &str, msg_type: u64, body_bytes: &[u8]) -> Vec<u8> {
    let mut hdr = Writer::default();
    hdr.str(1, msg_id).uint(2, msg_type);
    let mut msg = Writer::default();
    msg.bytes(1, &hdr.buf).bytes(2, body_bytes);
    let mut nsc = Writer::default();
    nsc.bytes(2, &msg.buf);
    let mut rec = Writer::default();
    rec.str(1, super::agent::VERSION).str(2, to).str(3, from).bytes(7, &nsc.buf);
    rec.buf
}

pub struct ParsedMsg<'a> {
    pub id: String,
    pub msg_type: u64,
    pub body_raw: &'a [u8],
    pub body: Vec<(u32, Value<'a>)>,
}

pub fn parse_record(bytes: &[u8]) -> Option<ParsedMsg<'_>> {
    let rec = fields(bytes).ok()?;
    let nsc = fields(get(&rec, 7)?.bytes()).ok()?;
    let msg = fields(get(&nsc, 2)?.bytes()).ok()?;
    let header = fields(get(&msg, 1)?.bytes()).ok()?;
    let body_raw = get(&msg, 2)?.bytes();
    let body = fields(body_raw).ok()?;
    let id = get(&header, 1).map_or("", Value::str).to_string();
    let msg_type = get(&header, 2).map_or(0, Value::uint);
    Some(ParsedMsg { id, msg_type, body_raw, body })
}

pub fn parse_register(body: &[(u32, Value<'_>)]) -> Vec<String> {
    let Some(req) = get(body, 1).and_then(|v| fields(v.bytes()).ok()) else { return Vec::new() };
    let Some(reg) = get(&req, 10).and_then(|v| fields(v.bytes()).ok()) else { return Vec::new() };
    all(&reg, 2)
        .filter_map(|p| {
            let path = get(&fields(p.bytes()).ok()?, 1)?.str().trim();
            (!path.is_empty()).then(|| path.to_string())
        })
        .collect()
}

pub fn parse_deregister(body: &[(u32, Value<'_>)]) -> Vec<String> {
    let Some(req) = get(body, 1).and_then(|v| fields(v.bytes()).ok()) else { return Vec::new() };
    let Some(dereg) = get(&req, 11).and_then(|v| fields(v.bytes()).ok()) else { return Vec::new() };
    all(&dereg, 1).map(|p| p.str().trim().to_string()).filter(|p| !p.is_empty()).collect()
}

pub type RegResult = (String, Result<(), (u32, String)>);

pub fn encode_register_resp(from: &str, to: &str, id: &str, results: &[RegResult]) -> Vec<u8> {
    let mut b = Writer::default();
    b.msg(2, |resp| {
        resp.msg(10, |rr| {
            for (path, res) in results {
                rr.msg(1, |rpr| {
                    rpr.str(1, path).msg(2, |st| match res {
                        Ok(()) => {
                            st.msg(2, |ok| {
                                ok.str(1, path);
                            });
                        }
                        Err((code, msg)) => {
                            st.msg(1, |err| {
                                err.fixed32(1, *code).str(2, msg);
                            });
                        }
                    });
                });
            }
        });
    });
    wrap_record(from, to, id, REGISTER_RESP, &b.buf)
}

pub fn encode_deregister_resp(from: &str, to: &str, id: &str, paths: &[String]) -> Vec<u8> {
    let mut b = Writer::default();
    b.msg(2, |resp| {
        resp.msg(11, |dr| {
            for path in paths {
                dr.msg(1, |dpr| {
                    dpr.str(1, path).msg(2, |st| {
                        st.msg(2, |ok| {
                            ok.str(1, path);
                        });
                    });
                });
            }
        });
    });
    wrap_record(from, to, id, DEREGISTER_RESP, &b.buf)
}

pub fn encode_get_supported_dm(from: &str, to: &str, id: &str, prefix: &str) -> Vec<u8> {
    let mut b = Writer::default();
    b.msg(1, |req| {
        req.msg(2, |gsdm| {
            gsdm.str(1, prefix).bool(2, false).bool(3, true).bool(4, true).bool(5, true);
        });
    });
    wrap_record(from, to, id, GET_SUPPORTED_DM, &b.buf)
}

pub fn encode_get_subs(from: &str, to: &str, id: &str) -> Vec<u8> {
    let mut b = Writer::default();
    b.msg(1, |req| {
        req.msg(1, |g| {
            g.str(1, SUBS);
        });
    });
    wrap_record(from, to, id, GET, &b.buf)
}

pub fn encode_add_sub(from: &str, to: &str, id: &str, sub_id: &str, notif_type: &str, ref_path: &str) -> Vec<u8> {
    let mut b = Writer::default();
    b.msg(1, |req| {
        req.msg(5, |add| {
            add.bool(1, false).msg(2, |obj| {
                obj.str(1, SUBS);
                for (k, v) in
                    [("Enable", "true"), ("ID", sub_id), ("NotifType", notif_type), ("ReferenceList", ref_path)]
                {
                    obj.msg(2, |s| {
                        s.str(1, k).str(2, v).bool(3, false);
                    });
                }
            });
        });
    });
    wrap_record(from, to, id, ADD, &b.buf)
}

pub fn encode_delete_sub(from: &str, to: &str, id: &str, row_path: &str) -> Vec<u8> {
    let mut b = Writer::default();
    b.msg(1, |req| {
        req.msg(6, |del| {
            del.bool(1, false).str(2, row_path);
        });
    });
    wrap_record(from, to, id, DELETE, &b.buf)
}

pub fn encode_notify_resp(from: &str, to: &str, id: &str, sub_id: &str) -> Vec<u8> {
    let mut b = Writer::default();
    b.msg(2, |resp| {
        resp.msg(8, |nr| {
            nr.str(1, sub_id);
        });
    });
    wrap_record(from, to, id, NOTIFY_RESP, &b.buf)
}

/// Extracts `instantiated_path` from an `AddResp` body (used for synced subscriptions).
pub fn parse_added_path(body: &[(u32, Value<'_>)]) -> Option<String> {
    let resp = fields(get(body, 2)?.bytes()).ok()?;
    let ar = fields(get(&resp, 5)?.bytes()).ok()?;
    let cor = fields(all(&ar, 1).next()?.bytes()).ok()?;
    let st = fields(get(&cor, 2)?.bytes()).ok()?;
    let ok = fields(get(&st, 2)?.bytes()).ok()?;
    let path = get(&ok, 1)?.str();
    (!path.is_empty()).then(|| path.to_string())
}

/// Parses a `GetSupportedDMResp`, keeping only definitions strictly under `prefix`.
pub fn parse_supported_dm_resp(body: &[(u32, Value<'_>)], prefix: &str) -> (Vec<Def>, Vec<String>) {
    let mut defs = Vec::new();
    let mut creatable = Vec::new();
    let Some(resp) = get(body, 2).and_then(|v| fields(v.bytes()).ok()) else { return (defs, creatable) };
    let Some(gsdm) = get(&resp, 2).and_then(|v| fields(v.bytes()).ok()) else { return (defs, creatable) };
    for ror in all(&gsdm, 1) {
        let Ok(ror) = fields(ror.bytes()) else { continue };
        for so in all(&ror, 5) {
            let Ok(so) = fields(so.bytes()) else { continue };
            let obj_path = get(&so, 1).map_or("", Value::str);
            if !under(obj_path, prefix) || !obj_path.ends_with('.') {
                continue;
            }
            if get(&so, 3).is_some_and(|v| v.uint() != 0) && get(&so, 2).map_or(0, Value::uint) == 1 {
                creatable.push(obj_path.to_string());
            }
            let mut key_params = BTreeSet::new();
            for uks in all(&so, 8) {
                if let Ok(uks) = fields(uks.bytes()) {
                    for kp in all(&uks, 1) {
                        key_params.insert(kp.str().to_string());
                    }
                }
            }
            for ev in all(&so, 5) {
                if defs.len() >= MAX_SERVICE_DEFS {
                    return (defs, creatable);
                }
                let Ok(ev) = fields(ev.bytes()) else { continue };
                let name = get(&ev, 1).map_or("", Value::str);
                if !name.is_empty() {
                    let args = all(&ev, 2).map(|a| a.str().to_string()).collect();
                    defs.push(Def {
                        path: format!("{obj_path}{name}"),
                        kind: Kind::Event(args),
                        writable: false,
                        default: String::new(),
                        key: false,
                    });
                }
            }
            for param in all(&so, 6) {
                if defs.len() >= MAX_SERVICE_DEFS {
                    return (defs, creatable);
                }
                let Ok(param) = fields(param.bytes()) else { continue };
                let name = get(&param, 1).map_or("", Value::str);
                if name.is_empty() {
                    continue;
                }
                let access = get(&param, 2).map_or(0, Value::uint);
                let kind = match get(&param, 3).map_or(8, Value::uint) {
                    2 => Kind::Bool,
                    3 => Kind::DateTime,
                    6 | 7 => Kind::Int { min: i64::MIN, max: i64::MAX },
                    9 => Kind::Uint,
                    10 => Kind::Ulong,
                    _ if access == 2 => Kind::Secret { max: 4096 },
                    _ => Kind::Text { max: 4096 },
                };
                let def = Def {
                    path: format!("{obj_path}{name}"),
                    kind,
                    writable: access != 0,
                    default: String::new(),
                    key: key_params.contains(name),
                };
                defs.push(def);
            }
        }
    }
    (defs, creatable)
}

pub enum ServiceNotify {
    Event { sub_id: String, send_resp: bool, path: String, args: BTreeMap<String, String> },
    Created { sub_id: String, send_resp: bool, path: String, keys: BTreeMap<String, String> },
    Deleted { sub_id: String, send_resp: bool, path: String },
}

pub fn parse_service_notify(body: &[(u32, Value<'_>)]) -> Option<ServiceNotify> {
    let req = fields(get(body, 1)?.bytes()).ok()?;
    let n = fields(get(&req, 8)?.bytes()).ok()?;
    let sub_id = get(&n, 1).map_or("", Value::str).to_string();
    let send_resp = get(&n, 2).is_some_and(|v| v.uint() != 0);
    if let Some(ev) = get(&n, 3).and_then(|v| fields(v.bytes()).ok()) {
        let obj = get(&ev, 1).map_or("", Value::str);
        let name = get(&ev, 2).map_or("", Value::str);
        let args = map(&ev, 3).into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        return Some(ServiceNotify::Event { sub_id, send_resp, path: format!("{obj}{name}"), args });
    }
    if let Some(c) = get(&n, 5).and_then(|v| fields(v.bytes()).ok()) {
        let path = get(&c, 1).map_or("", Value::str).to_string();
        let keys = map(&c, 2).into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        return Some(ServiceNotify::Created { sub_id, send_resp, path, keys });
    }
    if let Some(d) = get(&n, 6).and_then(|v| fields(v.bytes()).ok()) {
        let path = get(&d, 1).map_or("", Value::str).to_string();
        return Some(ServiceNotify::Deleted { sub_id, send_resp, path });
    }
    None
}

/// Returns normalized `RegisterTrustPaths` for the ExecutionUnit matching `euid`.
pub fn trust_paths_for(model: &Model, euid: &str) -> Vec<String> {
    let eu_row = model.values.iter().find_map(|(k, v)| {
        let num = k.strip_prefix("Device.SoftwareModules.ExecutionUnit.")?.strip_suffix(".EUID")?;
        (v == euid).then(|| format!("Device.SoftwareModules.ExecutionUnit.{num}."))
    });
    let Some(row) = eu_row else { return Vec::new() };
    let raw = model.values.get(&format!("{row}RegisterTrustPaths")).map_or("", String::as_str);
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| if s.ends_with('.') { s.to_string() } else { format!("{s}.") })
        .collect()
}

pub fn is_valid_service_path(path: &str) -> bool {
    path.starts_with("Device.")
        && path.ends_with('.')
        && path != "Device."
        && !path.contains('{')
        && !path.contains('*')
}

pub fn is_trusted_path(path: &str, trust_paths: &[String]) -> bool {
    trust_paths.iter().any(|allowed| under(path, allowed))
}

/// Whether `path` collides with any static data model definition or another registered service.
pub fn collides(model: &Model, path: &str, active_prefixes: impl IntoIterator<Item = String>) -> bool {
    for other in active_prefixes {
        if under(path, &other) || under(&other, path) {
            return true;
        }
    }
    let trimmed = path.trim_end_matches('.');
    model.defs.keys().any(|def_path| {
        if model.services.keys().any(|svc| under(def_path, svc)) {
            return false;
        }
        under(def_path, path) || under(path, def_path) || def_path == trimmed
    })
}

/// Whether a Controller subscription reference could match notifications under `prefix`.
pub fn ref_overlaps_service(ref_path: &str, prefix: &str) -> bool {
    let r = ref_path.trim();
    if r.is_empty() {
        return false;
    }
    let norm = Model::kind(r);
    under(&norm, prefix) || (norm.ends_with('.') && under(prefix, &norm))
}

/// Collects deduplicated `(notif_type, ref_path)` entries matching `prefix`.
pub fn matching_subs(model: &Model, prefix: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let get_field = |row: &str, name: &str| model.values.get(&format!("{row}{name}")).map_or("", String::as_str);
    for row in dot1os_bus::rows::rows(&model.values, SUBS) {
        if !matches!(get_field(&row, "Enable"), "true" | "1") {
            continue;
        }
        let notif_type = get_field(&row, "NotifType");
        if !matches!(notif_type, "Event" | "ObjectCreation" | "ObjectDeletion") {
            continue;
        }
        for r in get_field(&row, "ReferenceList").split(',').map(str::trim) {
            if ref_overlaps_service(r, prefix) {
                let entry = (notif_type.to_string(), r.to_string());
                if !out.contains(&entry) {
                    out.push(entry);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_path_and_collision_checks() {
        let trust = vec!["Device.X_TEST_Svc.".to_string(), "Device.LMAP.".to_string()];
        assert!(is_valid_service_path("Device.X_TEST_Svc."));
        assert!(!is_valid_service_path("Device."));
        assert!(!is_valid_service_path("Device.X_TEST_Svc"));
        assert!(!is_valid_service_path("Device.X_TEST_Svc.*."));
        assert!(is_trusted_path("Device.X_TEST_Svc.", &trust));
        assert!(is_trusted_path("Device.X_TEST_Svc.Sub.", &trust));
        assert!(!is_trusted_path("Device.X_OTHER_Svc.", &trust));
        assert!(!is_trusted_path("Device.DeviceInfo.", &trust));

        let mut model = Model::default();
        model.learn(vec![Def::status("Device.DeviceInfo.ModelName", Kind::Text { max: 32 })]);
        assert!(collides(&model, "Device.DeviceInfo.", []));
        assert!(!collides(&model, "Device.X_TEST_Svc.", []));
        assert!(collides(&model, "Device.X_TEST_Svc.Sub.", ["Device.X_TEST_Svc.".into()]));
    }

    #[test]
    fn supported_dm_parsing_scopes_to_prefix_and_reads_creatable_and_events() {
        let mut w = Writer::default();
        w.msg(2, |resp| {
            resp.msg(2, |gsdm| {
                gsdm.msg(1, |ror| {
                    ror.str(1, "Device.X_TEST.").msg(5, |so| {
                        so.str(1, "Device.X_TEST.")
                            .uint(2, 0)
                            .bool(3, false)
                            .msg(5, |ev| {
                                ev.str(1, "Sample!").str(2, "Val");
                            })
                            .msg(6, |p| {
                                p.str(1, "Interval").uint(2, 1).uint(3, 9);
                            });
                    });
                    ror.msg(5, |so| {
                        so.str(1, "Device.X_TEST.Item.{i}.")
                            .uint(2, 1)
                            .bool(3, true)
                            .msg(6, |p| {
                                p.str(1, "Alias").uint(2, 1).uint(3, 8);
                            })
                            .msg(8, |uk| {
                                uk.str(1, "Alias");
                            });
                    });
                    // Spoofed object outside registered prefix must be ignored.
                    ror.msg(5, |so| {
                        so.str(1, "Device.DeviceInfo.").uint(2, 0).bool(3, false);
                    });
                });
            });
        });
        let body = fields(&w.buf).unwrap();
        let (defs, creatable) = parse_supported_dm_resp(&body, "Device.X_TEST.");
        assert_eq!(creatable, ["Device.X_TEST.Item.{i}."]);
        assert!(defs.iter().any(|d| d.path == "Device.X_TEST.Interval" && d.writable && d.kind == Kind::Uint));
        assert!(defs.iter().any(|d| d.path == "Device.X_TEST.Sample!" && d.kind == Kind::Event(vec!["Val".into()])));
        assert!(defs.iter().any(|d| d.path == "Device.X_TEST.Item.{i}.Alias" && d.key));
        assert!(!defs.iter().any(|d| d.path.starts_with("Device.DeviceInfo.")));
    }

    #[test]
    fn sub_overlap_matches_events_and_tables() {
        assert!(ref_overlaps_service(
            "Device.X_CPECONTAINERS-IO_Metrics.Sample!",
            "Device.X_CPECONTAINERS-IO_Metrics."
        ));
        assert!(ref_overlaps_service("Device.LMAP.Report.", "Device.LMAP."));
        assert!(ref_overlaps_service("Device.", "Device.LMAP."));
        assert!(!ref_overlaps_service("Device.DeviceInfo.", "Device.LMAP."));
    }
}

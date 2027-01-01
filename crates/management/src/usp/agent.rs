//! The USP agent: reads a controller's requests, answers from the model, and
//! turns changes into commits.

use super::model::{Model, SUBSCRIPTIONS, covers};
use super::pb::{Value, Writer, all, fields, get, map};
use super::roles::{Of, Permit, Right};
use super::{CHANGE_UNDONE, REPLAY_EVENTS, REQUESTS, VALIDATE};
use dot1os_bus::{
    Gather, Hear, Kind, Op, Reason, Refusal, ReplayedEvent, hex_decode, hex_encode, is_instance, rows, template, under,
};
use dot1os_sdk::{Time, Value as SdkValue};
use std::collections::{BTreeMap, BTreeSet};

pub const VERSION: &str = "1.3";

/// `Permission denied` of TR-369.
const DENIED: u32 = 7006;
/// `Object is not creatable` of TR-369.
const NOT_CREATABLE: u32 = 7008;

/// What the agent wants done after an event. It does no input or output itself.
#[derive(Default)]
pub struct Output {
    pub records: Vec<Vec<u8>>,
    /// Changes for the core, each with a number.
    pub commits: Vec<(u64, Vec<Op>)>,
    /// Live operations proxied to dynamic USP Services: (id, prefix, msg_type, hex_body).
    pub proxies: Vec<(u64, String, u64, String)>,
    /// Commands to run, each with a number, which is that of its row in the table of requests.
    pub runs: Vec<(u64, Running)>,
    /// Dry-run validations to send to core, each with its request number.
    pub validations: Vec<(u64, Running, Vec<Op>)>,
    /// Event replay queries to send to core, each with its request number.
    pub replays: Vec<(u64, Running, Option<u64>, Option<u64>)>,
    /// The numbers of those that are done.
    pub done: Vec<u64>,
    /// The change with which the controller was reached.
    pub proved: Option<u64>,
    /// Whether the connection is of no use, and a new one has to be made.
    pub hang_up: bool,
}

pub struct Agent {
    pub endpoint: String,
    /// Its endpoint, and its row in the data model.
    pub controller: String,
    pub row: String,
    /// What it may do.
    pub permit: Permit,
    /// Lent by the group while it does something.
    pub model: Model,
    /// Whether it was told that the gateway started.
    pub boot_said: bool,
    /// Whether this start is the first one of another system than before.
    pub is_updated: bool,
    linked: bool,
    messages: u64,
    /// The numbers of the last commit, command, and proxy, of all controllers together.
    pub commits: u64,
    pub proxies: u64,
    next_req: u64,
    /// Changes that wait for the core, by a number of our own.
    pending: BTreeMap<u64, Change>,
    /// For each commit sent, the change it belongs to and the objects in it.
    asked: BTreeMap<u64, (u64, Vec<usize>)>,
    pending_gets: Vec<(u64, PendingGet)>,
    pending_insts: Vec<(u64, PendingInstances)>,
    proxy_wait: Vec<(u64, ProxyWait)>,
    running: Vec<(u64, Running)>,
    pending_validations: Vec<(u64, Running, Vec<usize>)>,
    pending_replays: Vec<(u64, Running, Vec<String>)>,
    pending_sync: BTreeMap<u64, PendingSyncOperate>,
    next_sync_op: u64,
    pub runs: u64,
    proof: Option<Proof>,
    /// Changes that were undone, and that the controller has not been told of.
    undone: Vec<Vec<String>>,
    /// Emit `OperationComplete` directly to this peer even without a matching subscription row.
    pub direct_notify: bool,
    /// Restrict `Device.LocalAgent.Subscription.` visibility and mutations to rows owned by `self.row`.
    pub scope_subscriptions: bool,
    /// Resource limits enforced on `Device.BulkData.` mutations.
    pub bulkdata_limits: super::bulkdata::Limits,
}

/// A change after which the controller has to be reached.
struct Proof {
    id: u64,
    /// The numbers of our questions to it.
    asked: Vec<String>,
    /// Whether the change had the time to do its harm.
    ready: bool,
}

/// A command that a controller asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Running {
    pub command: String,
    /// What the controller calls this one.
    pub key: String,
    pub values: BTreeMap<String, String>,
    sync_op: Option<u64>,
}

impl Running {
    pub fn is_sync(&self) -> bool {
        self.sync_op.is_some()
    }
}

type SyncOutcome = Result<BTreeMap<String, String>, String>;

struct PendingSyncOperate {
    id: String,
    answer: bool,
    results: Vec<(String, Option<SyncOutcome>)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Verb {
    Set,
    Add,
    Delete,
}

/// A Set, Add or Delete on its way through the core.
struct Change {
    message: String,
    verb: Verb,
    partial: bool,
    objects: Vec<Object>,
    waiting: usize,
}

enum ProxyWait {
    Get(u64, String),
    Instances(u64, String),
    Change(u64, usize),
}

type ParamPairs = Vec<(String, String)>;
type GetEntry = (String, Result<ParamPairs, (u32, String)>);
type RowParams = Vec<(String, ParamPairs)>;
type RowEntry = (String, Result<RowParams, (u32, String)>);
type DeleteEntry = (String, Result<Vec<String>, (u32, String)>);

struct PendingGet {
    message: String,
    order: Vec<String>,
    results: Vec<GetEntry>,
    waiting: usize,
}

struct PendingInstances {
    message: String,
    order: Vec<String>,
    first_level: bool,
    results: Vec<RowEntry>,
    waiting: usize,
}

enum Outcome {
    Local(Result<Vec<String>, (u32, String)>),
    ProxySet(Vec<RowEntry>),
    ProxyAdd(String, ParamPairs),
    ProxyDelete(Vec<DeleteEntry>),
}

struct Object {
    requested: String,
    ops: Vec<Op>,
    proxy_op: Option<(String, u64, String)>,
    outcome: Outcome,
}

impl Agent {
    pub fn new(endpoint: String, controller: String, row: String) -> Agent {
        Agent {
            endpoint,
            controller,
            row,
            permit: Permit::default(),
            model: Model::default(),
            linked: false,
            boot_said: false,
            is_updated: false,
            messages: 0,
            commits: 0,
            proxies: 0,
            next_req: 0,
            pending: BTreeMap::new(),
            asked: BTreeMap::new(),
            pending_gets: Vec::new(),
            pending_insts: Vec::new(),
            proxy_wait: Vec::new(),
            running: Vec::new(),
            pending_validations: Vec::new(),
            pending_replays: Vec::new(),
            pending_sync: BTreeMap::new(),
            next_sync_op: 0,
            runs: 0,
            proof: None,
            undone: Vec::new(),
            direct_notify: false,
            scope_subscriptions: false,
            bulkdata_limits: super::bulkdata::Limits::default(),
        }
    }

    /// Says who we are each time the link comes up, and once that the gateway
    /// started.
    pub fn link_up(&mut self) -> Output {
        let mut out = Output::default();
        let info =
            |name: &str| self.model.values.get(&format!("Device.DeviceInfo.{name}")).cloned().unwrap_or_default();
        let (oui, class, serial) = (info("ManufacturerOUI"), info("ProductClass"), info("SerialNumber"));
        let shown = ["SoftwareVersion", "HardwareVersion", "ProvisioningCode"]
            .map(|name| (format!("Device.DeviceInfo.{name}"), info(name)));
        let shown = shown.into_iter().filter(|(path, _)| self.is_readable(path)).collect::<Vec<_>>();
        // It asks for an answer, which is how we know that the controller is there.
        out.records.push(self.notify("", |w| {
            w.bool(2, true).msg(8, |w| {
                w.str(1, &oui).str(2, &class).str(3, &serial).str(4, VERSION);
            });
        }));
        self.linked = true;
        if !std::mem::replace(&mut self.boot_said, true) {
            let shown = serde_json::json!(shown.into_iter().gather::<BTreeMap<_, _>>()).to_string();
            let is_updated = if self.is_updated { "true" } else { "false" };
            for id in self.subscribers("Event", "Device.Boot!") {
                out.records.push(self.notify(&id, |w| {
                    w.msg(3, |w| {
                        w.str(1, "Device.").str(2, "Boot!");
                        w.entry(3, "Cause", "LocalReboot").entry(3, "CommandKey", "").entry(3, "Reason", "");
                        w.entry(3, "FirmwareUpdated", is_updated).entry(3, "ParameterMap", &shown);
                    });
                }));
            }
        }
        self.ask_for_proof(&mut out);
        self.tell_undone(&mut out);
        out
    }

    /// Emits `Device.BulkData.Profile.{i}.Push!` when this controller is linked and subscribed.
    pub fn push_bulkdata(&mut self, profile_row: &str, data: &str) -> Output {
        let mut out = Output::default();
        if !self.linked {
            return out;
        }
        let event_path = format!("{profile_row}Push!");
        for id in self.subscribers("Event", &event_path) {
            out.records.push(self.notify(&id, |w| {
                w.msg(3, |w| {
                    w.str(1, profile_row).str(2, "Push!");
                    w.entry(3, "Data", data);
                });
            }));
        }
        out
    }

    /// Its subscriptions that want this, if it may be told.
    fn subscribers(&self, notif_type: &str, path: &str) -> Vec<String> {
        let of = if notif_type == "ValueChange" { Of::Param } else { Of::Command };
        if !self.permit.may(of, Right::Notify, path) {
            return Vec::new();
        }
        self.model.subscribers(&self.row, notif_type, path)
    }

    fn subscribers_to_rows(&self, notif_type: &str, row: &str) -> Vec<String> {
        let may = match notif_type {
            "ObjectCreation" => self.permit.may(Of::Object, Right::Notify, table_of(row)),
            _ => self.permit.may(Of::Instance, Right::Notify, row),
        };
        if may { self.model.subscribers_to_rows(&self.row, notif_type, row) } else { Vec::new() }
    }

    fn is_foreign_subscription(&self, path: &str) -> bool {
        if !self.scope_subscriptions || !path.starts_with(SUBSCRIPTIONS) {
            return false;
        }
        let rest = &path[SUBSCRIPTIONS.len()..];
        let num = rest.split('.').next().unwrap_or("");
        if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let own = self.row.trim_end_matches('.');
        if own.is_empty() {
            return true;
        }
        let recipient =
            self.model.values.get(&format!("{SUBSCRIPTIONS}{num}.Recipient")).map(String::as_str).unwrap_or("");
        rows::follow(&self.model.values, recipient).as_deref() != Some(self.row.as_str())
            && recipient.trim_end_matches('.') != own
    }

    fn is_bad_subscription_recipient(&self, path: &str, value: &str) -> bool {
        self.scope_subscriptions
            && path.starts_with(SUBSCRIPTIONS)
            && path.ends_with(".Recipient")
            && value.trim_end_matches('.') != self.row.trim_end_matches('.')
    }

    fn is_readable(&self, path: &str) -> bool {
        !self.is_foreign_subscription(path) && self.permit.may(Of::Param, Right::Read, path)
    }

    /// What tells a row from its neighbours, as far as it may be read.
    fn keys(&self, row: &str) -> Vec<(&str, &str)> {
        let mut keys = self.model.keys(row);
        keys.retain(|(name, _)| self.is_readable(&format!("{row}{name}")));
        keys
    }

    /// The real paths that one means. With `*` or a search it finds only rows that may be listed, and by nothing that
    /// may not be read, because the answer would tell what is in it.
    fn expand(&self, path: &str) -> Vec<String> {
        let wanted = rows::split(path);
        let is_found = |real: &String| {
            let mut end = 0;
            real.split_inclusive('.').zip(&wanted).all(|(part, want)| {
                end += part.len();
                let want = want.trim_end_matches('.');
                if want != "*" && !want.starts_with('[') {
                    return true;
                }
                let row = format!("{}.", real[..end].trim_end_matches('.'));
                let tests = want.trim_matches(['[', ']']).split("&&").filter(|test| test.contains('='));
                let mut names = tests.map(|test| test.split(['=', '!']).next().unwrap_or_default().trim());
                self.permit.may(Of::Instance, Right::Read, &row)
                    && names.all(|name| self.is_readable(&format!("{row}{name}")))
            })
        };
        self.model
            .expand(path)
            .into_iter()
            .filter(|real| !self.is_foreign_subscription(real) && is_found(real))
            .collect()
    }

    /// Whether there is such a path, as far as this controller is to know (R-GET.1, R-GSP.0).
    fn supports(&self, of: &[Of], path: &str) -> bool {
        let could = |path: &str| of.iter().any(|of| self.permit.could(*of, Right::Read, path));
        self.model.supports(path) && self.model.supported(path).any(could)
    }

    /// Asks the controller whether it is there, if a change waits for that.
    fn ask_for_proof(&mut self, out: &mut Output) {
        if !self.linked || self.proof.as_ref().is_none_or(|proof| !proof.ready) {
            return;
        }
        // It is for nobody who subscribed. All that counts is that it is answered.
        let record = self.notify("", |w| {
            w.bool(2, true).msg(3, |w| {
                w.str(1, "Device.LocalAgent.").str(2, "X_ISPX-CO_AreYouThere!");
            });
        });
        let number = format!("notify-{}", self.messages);
        self.proof.as_mut().into_iter().for_each(|proof| proof.asked.push(number.clone()));
        out.records.push(record);
    }

    /// Some time went by since a change that has to be proven. Says whether it still has to be.
    pub fn time_for_proof(&mut self, id: u64) -> Option<Output> {
        let proof = self.proof.as_mut().filter(|proof| proof.id == id)?;
        proof.ready = true;
        // It was asked and did not answer. The connection may be from before the change.
        let hang_up = !proof.asked.is_empty();
        let mut out = Output { hang_up, ..Output::default() };
        if hang_up {
            proof.asked.clear();
        } else {
            self.ask_for_proof(&mut out);
        }
        Some(out)
    }

    fn tell_undone(&mut self, out: &mut Output) {
        if !self.linked {
            return;
        }
        for paths in std::mem::take(&mut self.undone) {
            for id in self.subscribers("Event", CHANGE_UNDONE) {
                out.records.push(self.notify(&id, |w| {
                    w.msg(3, |w| {
                        w.str(1, "Device.LocalAgent.").str(2, "X_ISPX-CO_ChangeUndone!");
                        w.entry(3, "Paths", &paths.join(","));
                    });
                }));
            }
        }
    }

    /// The link is gone.
    pub fn link_down(&mut self) {
        self.linked = false;
    }

    pub fn is_asking(&self) -> bool {
        !self.asked.is_empty()
    }

    /// Whether this one asked for the commit with this number.
    pub fn asked_for(&self, commit: u64) -> bool {
        self.asked.contains_key(&commit)
    }

    /// Somebody else has proven it.
    pub fn is_proven(&mut self, id: u64) {
        self.proof.take_if(|proof| proof.id == id);
    }

    /// The model has what is new already.
    pub fn heard(&mut self, hear: &Hear) -> Output {
        let mut out = Output::default();
        match hear {
            Hear::Prove { id } => self.proof = Some(Proof { id: *id, asked: Vec::new(), ready: false }),
            Hear::Undone { paths } => {
                self.undone.push(paths.clone());
                self.tell_undone(&mut out);
            }
            Hear::Known { .. } | Hear::Service { .. } | Hear::ServiceGone { .. } => {}
            Hear::ServiceRows { created, deleted } if self.linked => {
                for (row, keys) in created {
                    for id in self.subscribers_to_rows("ObjectCreation", row) {
                        let visible: Vec<_> =
                            keys.iter().filter(|(name, _)| self.is_readable(&format!("{row}{name}"))).collect();
                        out.records.push(self.notify(&id, |w| {
                            w.msg(5, |w| {
                                w.str(1, row);
                                for (name, value) in visible {
                                    w.entry(2, name, value);
                                }
                            });
                        }));
                    }
                }
                for row in deleted {
                    for id in self.subscribers_to_rows("ObjectDeletion", row) {
                        out.records.push(self.notify(&id, |w| {
                            w.msg(6, |w| {
                                w.str(1, row);
                            });
                        }));
                    }
                }
            }
            Hear::ServiceRows { .. } => {}
            Hear::Proxy { .. } => {}
            Hear::Proxied { id, msg_type, code, body } => {
                out.records.extend(self.proxied(*id, *msg_type, *code, body));
            }
            Hear::Changed { values } => {
                if self.linked {
                    for (path, value) in values.iter().filter_map(|(path, value)| Some((path, value.as_ref()?))) {
                        for id in self.subscribers("ValueChange", path) {
                            out.records.push(self.notify(&id, |w| {
                                w.msg(4, |w| {
                                    w.str(1, path).str(2, value);
                                });
                            }));
                        }
                    }
                }
            }
            Hear::Rows { new, gone } if self.linked => {
                for row in new {
                    for id in self.subscribers_to_rows("ObjectCreation", row) {
                        let keys =
                            self.keys(row).into_iter().map(|(name, value)| (name.to_string(), value.to_string()));
                        let keys = keys.collect::<Vec<_>>();
                        out.records.push(self.notify(&id, |w| {
                            w.msg(5, |w| {
                                w.str(1, row);
                                for (name, value) in &keys {
                                    w.entry(2, name, value);
                                }
                            });
                        }));
                    }
                }
                for row in gone {
                    for id in self.subscribers_to_rows("ObjectDeletion", row) {
                        out.records.push(self.notify(&id, |w| {
                            w.msg(6, |w| {
                                w.str(1, row);
                            });
                        }));
                    }
                }
            }
            Hear::Rows { .. } => {}
            Hear::Event { path, values } => {
                let (object, name) = path.split_at(path.rfind('.').map_or(0, |dot| dot + 1));
                let wanted = if self.linked { self.subscribers("Event", path) } else { Vec::new() };
                for id in wanted {
                    out.records.push(self.notify(&id, |w| {
                        w.msg(3, |w| {
                            w.str(1, object).str(2, name);
                            for (name, value) in values {
                                w.entry(3, name, value);
                            }
                        });
                    }));
                }
            }
            // It does not ask for these.
            Hear::Check { .. }
            | Hear::Place { .. }
            | Hear::Run { .. }
            | Hear::AppCommit { .. }
            | Hear::Remembered { .. } => {}
            // The group finds out whose it is.
            Hear::Ran { .. } | Hear::Validated { .. } | Hear::Replayed { .. } | Hear::Log { .. } => {}
            Hear::Committed { id, result } => {
                if let Some((change, objects)) = self.asked.remove(id) {
                    out.records.extend(self.committed(change, &objects, result.clone()));
                }
            }
        }
        out
    }

    /// Reads one record. Whatever is not a request to us from our controller is
    /// dropped without an answer.
    pub fn record(&mut self, bytes: &[u8]) -> Output {
        self.request(bytes, true).unwrap_or_default()
    }

    /// Reads one record from an authenticated UDS broker socket.
    /// Authorization stays bound to `self.row` and `self.permit`; `from_id` is only validated as present.
    pub fn broker_record(&mut self, bytes: &[u8]) -> Output {
        self.request(bytes, false).unwrap_or_default()
    }

    /// Marks the link active without emitting Boot/Connect notifications (for UDS broker clients).
    pub fn set_linked(&mut self, linked: bool) {
        self.linked = linked;
    }

    /// Builds a USP ERROR response addressed to this agent's peer.
    pub fn broker_error(&self, id: &str, code: u32, why: &str) -> Vec<u8> {
        self.error(id, code, why)
    }

    fn request(&mut self, bytes: &[u8], check_controller: bool) -> Option<Output> {
        let record = fields(bytes).ok()?;
        let text = |number| get(&record, number).map_or("", Value::str);
        if text(2) != self.endpoint || (check_controller && text(3) != self.controller) || text(3).is_empty() {
            eprintln!("usp: dropped a record from {:?} to {:?}", text(3), text(2));
            return None;
        }
        let payload = fields(get(&record, 7)?.bytes()).ok()?;
        let message = fields(get(&payload, 2)?.bytes()).ok()?;
        let header = fields(get(&message, 1)?.bytes()).ok()?;
        let id = get(&header, 1)?.str().to_string();
        let body = fields(get(&message, 2)?.bytes()).ok()?;
        // An answer to a question of ours. The only one that counts is whether it is there.
        if get(&body, 1).is_none() {
            let proof = self.proof.take_if(|proof| proof.asked.contains(&id))?;
            return Some(Output { proved: Some(proof.id), ..Output::default() });
        }
        let request = fields(get(&body, 1)?.bytes()).ok()?;
        let (kind, content) = request.first()?;
        let Ok(content) = fields(content.bytes()) else {
            return Some(self.answer(self.error(&id, 7000, "the message cannot be read")));
        };
        let paths = |number| all(&content, number).map(Value::str).collect::<Vec<_>>();
        let flag = |number| get(&content, number).is_some_and(|value| value.uint() != 0);
        Some(match kind {
            1 => self.get(&id, &paths(1)),
            2 => self.answer(self.supported(&id, &paths(1), [2, 3, 4, 5].map(flag))),
            3 => self.instances(&id, &paths(1), flag(2)),
            4 => self.change(id, Verb::Set, flag(1), self.sets(flag(1), all(&content, 2))),
            5 => self.change(id, Verb::Add, flag(1), self.adds(all(&content, 2))),
            6 => self.change(id, Verb::Delete, flag(1), self.deletes(&paths(2))),
            7 => {
                let values = all(&content, 4).filter_map(|entry| {
                    let entry = fields(entry.bytes()).ok()?;
                    let text = |number| get(&entry, number).map_or("", Value::str).to_string();
                    Some((text(1), text(2)))
                });
                let text = |number| get(&content, number).map_or("", Value::str);
                self.operate(&id, text(1), text(2), flag(3), values.gather())
            }
            9 => self.answer(self.response(&id, 18, 9, |w| {
                w.str(1, VERSION);
            })),
            _ => self.answer(self.error(&id, 7001, "this message is not supported")),
        })
    }

    fn get(&mut self, id: &str, paths: &[&str]) -> Output {
        let mut out = Output::default();
        let mut order = Vec::new();
        let mut results: Vec<GetEntry> = Vec::new();
        let mut waiting = 0usize;
        self.next_req += 1;
        let req_id = self.next_req;
        for path in paths {
            let key = (*path).to_string();
            order.push(key.clone());
            if !self.supports(&[Of::Param], path) {
                results.push((key, Err((7026, "this path is not in the data model".into()))));
                continue;
            }
            if let Some(prefix) = self.model.service_for(path).map(str::to_string) {
                let mut w = Writer::default();
                w.msg(1, |r| {
                    r.msg(1, |g| {
                        g.str(1, &key);
                    });
                });
                self.proxies += 1;
                let pid = self.proxies;
                out.proxies.push((pid, prefix, 1, hex_encode(&w.buf)));
                self.proxy_wait.push((pid, ProxyWait::Get(req_id, key.clone())));
                results.push((key, Ok(Vec::new())));
                waiting += 1;
                continue;
            }
            let real = self.expand(path);
            let local: Vec<(String, String)> = real
                .iter()
                .flat_map(|p| self.model.under(p))
                .filter(|(p, _)| self.is_readable(p))
                .map(|(p, v)| (p.to_string(), v.to_string()))
                .collect();
            results.push((key.clone(), Ok(local)));
            for prefix in self.model.services_under(path).into_iter().map(str::to_string).collect::<Vec<_>>() {
                let mut w = Writer::default();
                w.msg(1, |r| {
                    r.msg(1, |g| {
                        g.str(1, &prefix);
                    });
                });
                self.proxies += 1;
                let pid = self.proxies;
                out.proxies.push((pid, prefix, 1, hex_encode(&w.buf)));
                self.proxy_wait.push((pid, ProxyWait::Get(req_id, key.clone())));
                waiting += 1;
            }
        }
        if waiting == 0 {
            out.records.push(self.render_get(id, &order, &results));
            return out;
        }
        self.pending_gets.push((req_id, PendingGet { message: id.into(), order, results, waiting }));
        out
    }

    fn render_get(&self, id: &str, order: &[String], results: &[GetEntry]) -> Vec<u8> {
        self.response(id, 2, 1, |w| {
            for path in order {
                w.msg(1, |w| {
                    w.str(1, path);
                    match results.iter().find(|(k, _)| k == path).map(|(_, r)| r) {
                        Some(Err((code, msg))) => {
                            w.fixed32(2, *code).str(3, msg);
                        }
                        Some(Ok(pairs)) => {
                            let mut objects = BTreeMap::<&str, Vec<(&str, &str)>>::new();
                            for (p, v) in pairs {
                                if !self.is_readable(p) {
                                    continue;
                                }
                                let (object, name) = p.split_at(p.rfind('.').map_or(0, |dot| dot + 1));
                                objects.entry(object).or_default().push((name, v.as_str()));
                            }
                            for (object, values) in objects {
                                w.msg(4, |w| {
                                    w.str(1, object);
                                    for (name, value) in values {
                                        w.entry(2, name, value);
                                    }
                                });
                            }
                        }
                        None => {
                            w.fixed32(2, 7026).str(3, "this path is not in the data model");
                        }
                    }
                });
            }
        })
    }

    fn instances(&mut self, id: &str, paths: &[&str], first_level: bool) -> Output {
        let mut out = Output::default();
        let mut order = Vec::new();
        let mut results: Vec<RowEntry> = Vec::new();
        let mut waiting = 0usize;
        self.next_req += 1;
        let req_id = self.next_req;
        for path in paths {
            let key = (*path).to_string();
            order.push(key.clone());
            if !self.supports(&[Of::Param, Of::Instance], path) {
                results.push((key, Err((7026, "this path is not in the data model".into()))));
                continue;
            }
            if let Some(prefix) = self.model.service_for(path).map(str::to_string) {
                let mut w = Writer::default();
                w.msg(1, |r| {
                    r.msg(3, |gi| {
                        gi.str(1, &key).bool(2, first_level);
                    });
                });
                self.proxies += 1;
                let pid = self.proxies;
                out.proxies.push((pid, prefix, 14, hex_encode(&w.buf)));
                self.proxy_wait.push((pid, ProxyWait::Instances(req_id, key.clone())));
                results.push((key, Ok(Vec::new())));
                waiting += 1;
                continue;
            }
            let mut rows = BTreeSet::new();
            for root in self.expand(path) {
                for (found, _) in self.model.under(&root) {
                    let mut end = root.len();
                    for part in found[root.len()..].split_inclusive('.') {
                        end += part.len();
                        if part.ends_with('.') && is_instance(&part[..part.len() - 1]) {
                            rows.insert(found[..end].to_string());
                        }
                        if first_level {
                            break;
                        }
                    }
                }
            }
            rows.retain(|row| !self.is_foreign_subscription(row) && self.permit.may(Of::Instance, Right::Read, row));
            let local: Vec<(String, Vec<(String, String)>)> = rows
                .into_iter()
                .map(|row| {
                    let keys = self.keys(&row).into_iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
                    (row, keys)
                })
                .collect();
            results.push((key.clone(), Ok(local)));
            for prefix in self.model.services_under(path).into_iter().map(str::to_string).collect::<Vec<_>>() {
                let mut w = Writer::default();
                w.msg(1, |r| {
                    r.msg(3, |gi| {
                        gi.str(1, &prefix).bool(2, first_level);
                    });
                });
                self.proxies += 1;
                let pid = self.proxies;
                out.proxies.push((pid, prefix, 14, hex_encode(&w.buf)));
                self.proxy_wait.push((pid, ProxyWait::Instances(req_id, key.clone())));
                waiting += 1;
            }
        }
        if waiting == 0 {
            out.records.push(self.render_instances(id, &order, &results));
            return out;
        }
        self.pending_insts
            .push((req_id, PendingInstances { message: id.into(), order, first_level, results, waiting }));
        out
    }

    fn render_instances(&self, id: &str, order: &[String], results: &[RowEntry]) -> Vec<u8> {
        self.response(id, 15, 3, |w| {
            for path in order {
                w.msg(1, |w| {
                    w.str(1, path);
                    match results.iter().find(|(k, _)| k == path).map(|(_, r)| r) {
                        Some(Err((code, msg))) => {
                            w.fixed32(2, *code).str(3, msg);
                        }
                        Some(Ok(rows)) => {
                            let mut seen = BTreeSet::new();
                            for (row, keys) in rows {
                                if !self.permit.may(Of::Instance, Right::Read, row) || !seen.insert(row.as_str()) {
                                    continue;
                                }
                                w.msg(4, |w| {
                                    w.str(1, row);
                                    for (name, value) in keys {
                                        if self.is_readable(&format!("{row}{name}")) {
                                            w.entry(2, name, value);
                                        }
                                    }
                                });
                            }
                        }
                        None => {
                            w.fixed32(2, 7026).str(3, "this path is not in the data model");
                        }
                    }
                });
            }
        })
    }

    fn supported(&self, id: &str, paths: &[&str], [first_level, commands, events, params]: [bool; 4]) -> Vec<u8> {
        self.response(id, 13, 2, |w| {
            for path in paths {
                w.msg(1, |w| {
                    w.str(1, path);
                    if !self.supports(&[Of::Object], path) || !path.ends_with('.') {
                        w.fixed32(2, 7026).str(3, "this object is not in the data model");
                        return;
                    }
                    w.str(4, "urn:broadband-forum-org:tr-181-2-18-1-usp");
                    let root = template(path);
                    let mut objects = BTreeMap::<&str, Vec<_>>::new();
                    for def in self.model.defs.values().filter(|def| under(&def.path, &root)) {
                        let mut end = 0;
                        for part in def.path.split_inclusive('.') {
                            end += part.len();
                            let table = def.path[end..].starts_with("{i}.");
                            if part.ends_with('.') && end >= root.len() && !table {
                                objects.entry(&def.path[..end]).or_default();
                            }
                        }
                        let (object, name) = def.path.split_at(def.path.rfind('.').map_or(0, |dot| dot + 1));
                        objects.entry(object).or_default().push((name, def));
                    }
                    // What it may not know of is as if it was not there.
                    objects.retain(|object, defs| {
                        defs.retain(|(_, def)| {
                            let is_done = matches!(def.kind, Kind::Event(_) | Kind::Command { .. });
                            let of = if is_done { Of::Command } else { Of::Param };
                            self.permit.could(of, Right::Read, &def.path)
                        });
                        self.permit.could(Of::Object, Right::Read, object)
                    });
                    let depth = |path: &str| path.replace(".{i}.", ".").matches('.').count();
                    for (object, defs) in objects {
                        if first_level && depth(object) > depth(&root) + 1 {
                            continue;
                        }
                        let table = object.ends_with("{i}.");
                        let creatable = if self.model.service_for(object).is_some() {
                            self.model.is_service_creatable(object)
                        } else {
                            table && defs.iter().any(|(_, def)| def.writable)
                        };
                        w.msg(5, |w| {
                            w.str(1, object);
                            w.uint(2, creatable.into()).bool(3, table);
                            if events
                                && object == "Device."
                                && self.permit.could(Of::Command, Right::Read, "Device.Boot!")
                            {
                                w.msg(5, |w| {
                                    w.str(1, "Boot!");
                                    for name in ["Cause", "CommandKey", "FirmwareUpdated", "ParameterMap", "Reason"] {
                                        w.str(2, name);
                                    }
                                });
                            }
                            for (name, def) in &defs {
                                if let Kind::Event(fields) = &def.kind {
                                    if events {
                                        w.msg(5, |w| {
                                            w.str(1, name);
                                            for field in fields {
                                                w.str(2, field);
                                            }
                                        });
                                    }
                                    continue;
                                }
                                if let Kind::Command { input, output, sync, .. } = &def.kind {
                                    if commands {
                                        w.msg(4, |w| {
                                            w.str(1, name);
                                            for field in input {
                                                w.str(2, field);
                                            }
                                            for field in output {
                                                w.str(3, field);
                                            }
                                            // TR-369 command_type: 1 = sync, 2 = async.
                                            w.uint(4, if *sync { 1 } else { 2 });
                                        });
                                    }
                                    continue;
                                }
                                if !params {
                                    continue;
                                }
                                let kind = match &def.kind {
                                    Kind::Bool => 2,
                                    Kind::DateTime => 3,
                                    Kind::Int { .. } => 7,
                                    Kind::Uint => 9,
                                    Kind::Ulong => 10,
                                    // The rest are text with a shape.
                                    _ => 8,
                                };
                                w.msg(6, |w| {
                                    w.str(1, name).bool(2, def.writable).uint(3, kind).uint(4, 1);
                                });
                            }
                            if table {
                                let keys: Vec<&str> =
                                    defs.iter().filter(|(_, def)| def.key).map(|(name, _)| *name).collect();
                                if !keys.is_empty() {
                                    w.msg(8, |w| {
                                        for key in keys {
                                            w.str(1, key);
                                        }
                                    });
                                }
                            }
                        });
                    }
                });
            }
        })
    }

    fn sets<'a>(&self, partial: bool, objects: impl Iterator<Item = Value<'a>>) -> Vec<Object> {
        settings(objects)
            .map(|(path, values)| {
                if let Some(prefix) = self.model.service_for(&path).map(str::to_string) {
                    let is_wild = path.contains('*') || path.contains('[');
                    let base = if is_wild {
                        let kind = Model::kind(&path);
                        if kind.ends_with('.') { kind } else { format!("{kind}.") }
                    } else if path.ends_with('.') {
                        path.clone()
                    } else {
                        format!("{path}.")
                    };
                    let mut pairs = Vec::new();
                    for Setting { name, value, .. } in values {
                        let target = format!("{base}{name}");
                        let allowed = if is_wild {
                            self.permit.could(Of::Param, Right::Write, &target)
                        } else {
                            self.permit.may(Of::Param, Right::Write, &target)
                        };
                        if !allowed {
                            return denied(format!("{path}{name}"));
                        }
                        pairs.push((name, value));
                    }
                    let mut w = Writer::default();
                    w.msg(1, |r| {
                        r.msg(4, |s| {
                            s.bool(1, partial).msg(2, |uo| {
                                uo.str(1, &path);
                                for (k, v) in &pairs {
                                    uo.msg(2, |ps| {
                                        ps.str(1, k).str(2, v).bool(3, false);
                                    });
                                }
                            });
                        });
                    });
                    return Object {
                        requested: path,
                        ops: Vec::new(),
                        proxy_op: Some((prefix, 4, hex_encode(&w.buf))),
                        outcome: Outcome::Local(Ok(Vec::new())),
                    };
                }
                if self.is_foreign_subscription(&path) {
                    return denied(path);
                }
                let mut ops = Vec::new();
                for row in self.expand(&path) {
                    if self.is_foreign_subscription(&row) {
                        return denied(row);
                    }
                    for Setting { name, value, .. } in &values {
                        let path = format!("{row}{name}");
                        if self.is_bad_subscription_recipient(&path, value)
                            || !self.permit.may(Of::Param, Right::Write, &path)
                        {
                            return denied(path);
                        }
                        ops.push(Op::Set { path, value: value.clone() });
                    }
                }
                Object { requested: path, ops, proxy_op: None, outcome: Outcome::Local(Ok(Vec::new())) }
            })
            .collect()
    }

    fn adds<'a>(&self, objects: impl Iterator<Item = Value<'a>>) -> Vec<Object> {
        settings(objects)
            .map(|(table, settings)| {
                let kind = Model::kind(&table);
                if !self.permit.may(Of::Object, Right::Write, &kind) {
                    return denied(table);
                }
                if let Some(prefix) = self.model.service_for(&table).map(str::to_string) {
                    let tmpl = format!("{kind}{{i}}.");
                    if !self.model.is_service_creatable(&tmpl) {
                        return Object {
                            requested: table,
                            ops: Vec::new(),
                            proxy_op: None,
                            outcome: Outcome::Local(Err((NOT_CREATABLE, "object is not creatable".into()))),
                        };
                    }
                    let mut pairs = Vec::new();
                    for Setting { name, value, required } in settings {
                        if self.permit.may(Of::Param, Right::Write, &format!("{kind}{{i}}.{name}")) {
                            pairs.push((name, value));
                        } else if required {
                            return denied(table);
                        }
                    }
                    let mut w = Writer::default();
                    w.msg(1, |r| {
                        r.msg(5, |a| {
                            a.bool(1, false).msg(2, |co| {
                                co.str(1, &table);
                                for (k, v) in &pairs {
                                    co.msg(2, |ps| {
                                        ps.str(1, k).str(2, v).bool(3, false);
                                    });
                                }
                            });
                        });
                    });
                    return Object {
                        requested: table,
                        ops: Vec::new(),
                        proxy_op: Some((prefix, 8, hex_encode(&w.buf))),
                        outcome: Outcome::Local(Ok(Vec::new())),
                    };
                }
                let mut values = BTreeMap::new();
                for Setting { name, value, required } in settings {
                    // One that may not be set, and need not be, is left as it is at first (TR-369, 7.4.3).
                    if self.permit.may(Of::Param, Right::Write, &format!("{kind}{{i}}.{name}")) {
                        values.insert(name, value);
                    } else if required {
                        return denied(table);
                    }
                }
                if table == SUBSCRIPTIONS {
                    // It is for whoever makes it.
                    let own = self.row.trim_end_matches('.');
                    if self.scope_subscriptions {
                        if own.is_empty() || values.get("Recipient").is_some_and(|r| r.trim_end_matches('.') != own) {
                            return denied(table);
                        }
                        values.insert("Recipient".into(), own.into());
                    } else {
                        values.entry("Recipient".into()).or_insert_with(|| own.into());
                    }
                }
                let ops = vec![Op::Add { table: table.clone(), number: None, values }];
                Object { ops, proxy_op: None, requested: table, outcome: Outcome::Local(Ok(Vec::new())) }
            })
            .collect()
    }

    fn deletes(&self, paths: &[&str]) -> Vec<Object> {
        let one = |path: &&str| {
            if let Some(prefix) = self.model.service_for(path).map(str::to_string) {
                let is_wild = path.contains('*') || path.contains('[');
                let allowed = if is_wild {
                    self.permit.could(Of::Instance, Right::Write, &Model::kind(path))
                } else {
                    self.permit.may(Of::Instance, Right::Write, path)
                };
                if !allowed {
                    return denied(path.to_string());
                }
                let mut w = Writer::default();
                w.msg(1, |r| {
                    r.msg(6, |d| {
                        d.bool(1, false).str(2, path);
                    });
                });
                return Object {
                    requested: path.to_string(),
                    ops: Vec::new(),
                    proxy_op: Some((prefix, 10, hex_encode(&w.buf))),
                    outcome: Outcome::Local(Ok(Vec::new())),
                };
            }
            if self.is_foreign_subscription(path) {
                return denied(path.to_string());
            }
            let rows = self.expand(path);
            if !rows
                .iter()
                .all(|row| !self.is_foreign_subscription(row) && self.permit.may(Of::Instance, Right::Write, row))
            {
                return denied(path.to_string());
            }
            let ops = rows.into_iter().map(|path| Op::Delete { path }).collect();
            Object { requested: path.to_string(), ops, proxy_op: None, outcome: Outcome::Local(Ok(Vec::new())) }
        };
        paths.iter().map(one).collect()
    }

    /// Sends a change to the core or dynamic service. With `partial` each object stands alone.
    fn change(&mut self, message: String, verb: Verb, partial: bool, mut objects: Vec<Object>) -> Output {
        let mut out = Output::default();
        let wrong = objects.iter().find_map(|object| match &object.outcome {
            Outcome::Local(Err(e)) => Some(e),
            _ => None,
        });
        if let Some((code, why)) = wrong.filter(|_| !partial) {
            out.records.push(self.error(&message, *code, why));
            return out;
        }
        if !partial {
            let all_ops: Vec<Op> = objects.iter().flat_map(|o| o.ops.iter().cloned()).collect();
            if let Err(why) = super::bulkdata::validate_ops(&self.model, &all_ops, self.bulkdata_limits) {
                out.records.push(self.error(&message, 7012, &why));
                return out;
            }
        } else {
            for object in &mut objects {
                if !object.ops.is_empty()
                    && let Err(why) = super::bulkdata::validate_ops(&self.model, &object.ops, self.bulkdata_limits)
                {
                    object.ops.clear();
                    object.outcome = Outcome::Local(Err((7012, why)));
                }
            }
        }
        let proxy_indices: Vec<usize> = (0..objects.len()).filter(|at| objects[*at].proxy_op.is_some()).collect();
        let with_work: Vec<usize> = (0..objects.len()).filter(|at| !objects[*at].ops.is_empty()).collect();
        let groups = match (with_work.is_empty(), partial) {
            (true, _) => Vec::new(),
            (_, true) => with_work.into_iter().map(|at| vec![at]).collect(),
            (_, false) => vec![with_work],
        };
        let waiting = groups.len() + proxy_indices.len();
        let mut change = Change { message, verb, partial, waiting, objects };
        if waiting == 0 {
            out.records.push(self.changed(&change));
            return out;
        }
        self.next_req += 1;
        let req_id = self.next_req;
        for group in groups {
            self.commits += 1;
            let ops = group.iter().flat_map(|at| change.objects[*at].ops.clone()).collect();
            out.commits.push((self.commits, ops));
            self.asked.insert(self.commits, (req_id, group));
        }
        for at in proxy_indices {
            if let Some((prefix, msg_type, body)) = change.objects[at].proxy_op.take() {
                self.proxies += 1;
                let pid = self.proxies;
                out.proxies.push((pid, prefix, msg_type, body));
                self.proxy_wait.push((pid, ProxyWait::Change(req_id, at)));
            }
        }
        self.pending.insert(req_id, change);
        out
    }

    fn proxied(&mut self, pid: u64, msg_type: u64, code: u32, body_str: &str) -> Option<Vec<u8>> {
        let idx = self.proxy_wait.iter().position(|(p, _)| *p == pid)?;
        let (_, wait) = self.proxy_wait.swap_remove(idx);
        let raw = (code == 0).then(|| hex_decode(body_str));
        let parsed = raw.as_deref().and_then(|b| fields(b).ok()).unwrap_or_default();
        let top_err = if code != 0 {
            Some((code, body_str.to_string()))
        } else if msg_type == 0 {
            let e = get(&parsed, 3).and_then(|v| fields(v.bytes()).ok()).unwrap_or_default();
            Some((get(&e, 1).map_or(7003, |v| v.uint() as u32), get(&e, 2).map_or("service error", Value::str).into()))
        } else {
            None
        };
        let resp = get(&parsed, 2).and_then(|v| fields(v.bytes()).ok()).unwrap_or_default();
        match wait {
            ProxyWait::Get(req_id, req_path) => {
                let pos = self.pending_gets.iter().position(|(id, _)| *id == req_id)?;
                self.pending_gets[pos].1.waiting -= 1;
                let single = self.pending_gets[pos].1.results.len() == 1;
                let slot = self.pending_gets[pos].1.results.iter_mut().find(|(k, _)| k == &req_path).map(|(_, r)| r);
                if let Some(slot) = slot {
                    if let Some(err) = top_err {
                        if matches!(slot, Ok(list) if list.is_empty()) {
                            *slot = Err(err);
                        }
                    } else if msg_type == 2
                        && let Some(gr) = get(&resp, 1).and_then(|v| fields(v.bytes()).ok())
                    {
                        for rpr in all(&gr, 1) {
                            let Ok(rpr) = fields(rpr.bytes()) else { continue };
                            let ec = get(&rpr, 2).map_or(0, |v| v.uint() as u32);
                            if ec != 0 {
                                if single && matches!(slot, Ok(list) if list.is_empty()) {
                                    *slot = Err((ec, get(&rpr, 3).map_or("", Value::str).into()));
                                }
                                continue;
                            }
                            if let Ok(list) = slot.as_mut() {
                                for res in all(&rpr, 4) {
                                    let Ok(res) = fields(res.bytes()) else { continue };
                                    let obj = get(&res, 1).map_or("", Value::str);
                                    for (k, v) in map(&res, 2) {
                                        list.push((format!("{obj}{k}"), v.into()));
                                    }
                                }
                            }
                        }
                    }
                }
                if self.pending_gets[pos].1.waiting > 0 {
                    return None;
                }
                let (_, pending) = self.pending_gets.swap_remove(pos);
                Some(self.render_get(&pending.message, &pending.order, &pending.results))
            }
            ProxyWait::Instances(req_id, req_path) => {
                let pos = self.pending_insts.iter().position(|(id, _)| *id == req_id)?;
                self.pending_insts[pos].1.waiting -= 1;
                let first_level = self.pending_insts[pos].1.first_level;
                let single = self.pending_insts[pos].1.results.len() == 1;
                let base_depth = req_path.trim_end_matches('.').split('.').count();
                let slot = self.pending_insts[pos].1.results.iter_mut().find(|(k, _)| k == &req_path).map(|(_, r)| r);
                if let Some(slot) = slot {
                    if let Some(err) = top_err {
                        if matches!(slot, Ok(list) if list.is_empty()) {
                            *slot = Err(err);
                        }
                    } else if msg_type == 15
                        && let Some(gir) = get(&resp, 3).and_then(|v| fields(v.bytes()).ok())
                    {
                        for rpr in all(&gir, 1) {
                            let Ok(rpr) = fields(rpr.bytes()) else { continue };
                            let ec = get(&rpr, 2).map_or(0, |v| v.uint() as u32);
                            if ec != 0 {
                                if single && matches!(slot, Ok(list) if list.is_empty()) {
                                    *slot = Err((ec, get(&rpr, 3).map_or("", Value::str).into()));
                                }
                                continue;
                            }
                            if let Ok(list) = slot.as_mut() {
                                for ci in all(&rpr, 4) {
                                    let Ok(ci) = fields(ci.bytes()) else { continue };
                                    let row = get(&ci, 1).map_or("", Value::str).to_string();
                                    if first_level && row.trim_end_matches('.').split('.').count() > base_depth + 2 {
                                        continue;
                                    }
                                    let keys = map(&ci, 2).into_iter().map(|(k, v)| (k.into(), v.into())).collect();
                                    list.push((row, keys));
                                }
                            }
                        }
                    }
                }
                if self.pending_insts[pos].1.waiting > 0 {
                    return None;
                }
                let (_, pending) = self.pending_insts.swap_remove(pos);
                Some(self.render_instances(&pending.message, &pending.order, &pending.results))
            }
            ProxyWait::Change(req_id, at) => {
                let change = self.pending.get_mut(&req_id)?;
                change.waiting -= 1;
                if let Some((ec, msg)) = top_err {
                    if !change.partial {
                        let req_msg = self.pending.remove(&req_id)?.message;
                        return Some(self.error(&req_msg, ec, &msg));
                    }
                    change.objects[at].outcome = Outcome::Local(Err((ec, msg)));
                } else if msg_type == 5
                    && let Some(sr) = get(&resp, 4).and_then(|v| fields(v.bytes()).ok())
                {
                    let mut entries = Vec::new();
                    for uor in all(&sr, 1) {
                        let Ok(uor) = fields(uor.bytes()) else { continue };
                        let req = get(&uor, 1).map_or("", Value::str).to_string();
                        let st = get(&uor, 2).and_then(|v| fields(v.bytes()).ok()).unwrap_or_default();
                        if let Some(e) = get(&st, 1).and_then(|v| fields(v.bytes()).ok()) {
                            let err = (
                                get(&e, 1).map_or(7012, |v| v.uint() as u32),
                                get(&e, 2).map_or("", Value::str).to_string(),
                            );
                            if !change.partial {
                                let req_msg = self.pending.remove(&req_id)?.message;
                                return Some(self.error(&req_msg, err.0, &err.1));
                            }
                            entries.push((req, Err(err)));
                        } else {
                            let mut rows = Vec::new();
                            if let Some(ok) = get(&st, 2).and_then(|v| fields(v.bytes()).ok()) {
                                for uir in all(&ok, 1) {
                                    let Ok(uir) = fields(uir.bytes()) else { continue };
                                    let affected = get(&uir, 1).map_or("", Value::str).to_string();
                                    let updated = map(&uir, 3).into_iter().map(|(k, v)| (k.into(), v.into())).collect();
                                    rows.push((affected, updated));
                                }
                            }
                            entries.push((req, Ok(rows)));
                        }
                    }
                    change.objects[at].outcome = Outcome::ProxySet(entries);
                } else if msg_type == 9
                    && let Some(ar) = get(&resp, 5).and_then(|v| fields(v.bytes()).ok())
                    && let Some(cor) = all(&ar, 1).next().and_then(|v| fields(v.bytes()).ok())
                {
                    let st = get(&cor, 2).and_then(|v| fields(v.bytes()).ok()).unwrap_or_default();
                    if let Some(e) = get(&st, 1).and_then(|v| fields(v.bytes()).ok()) {
                        let err = (
                            get(&e, 1).map_or(7012, |v| v.uint() as u32),
                            get(&e, 2).map_or("", Value::str).to_string(),
                        );
                        if !change.partial {
                            let req_msg = self.pending.remove(&req_id)?.message;
                            return Some(self.error(&req_msg, err.0, &err.1));
                        }
                        change.objects[at].outcome = Outcome::Local(Err(err));
                    } else {
                        let ok = get(&st, 2).and_then(|v| fields(v.bytes()).ok()).unwrap_or_default();
                        let path = get(&ok, 1).map_or("", Value::str).to_string();
                        let keys = map(&ok, 3).into_iter().map(|(k, v)| (k.into(), v.into())).collect();
                        change.objects[at].outcome = Outcome::ProxyAdd(path, keys);
                    }
                } else if msg_type == 11
                    && let Some(dr) = get(&resp, 6).and_then(|v| fields(v.bytes()).ok())
                {
                    let mut entries = Vec::new();
                    for dor in all(&dr, 1) {
                        let Ok(dor) = fields(dor.bytes()) else { continue };
                        let req = get(&dor, 1).map_or("", Value::str).to_string();
                        let st = get(&dor, 2).and_then(|v| fields(v.bytes()).ok()).unwrap_or_default();
                        if let Some(e) = get(&st, 1).and_then(|v| fields(v.bytes()).ok()) {
                            let err = (
                                get(&e, 1).map_or(7012, |v| v.uint() as u32),
                                get(&e, 2).map_or("", Value::str).to_string(),
                            );
                            if !change.partial {
                                let req_msg = self.pending.remove(&req_id)?.message;
                                return Some(self.error(&req_msg, err.0, &err.1));
                            }
                            entries.push((req, Err(err)));
                        } else {
                            let ok = get(&st, 2).and_then(|v| fields(v.bytes()).ok()).unwrap_or_default();
                            entries.push((req, Ok(all(&ok, 1).map(|p| p.str().into()).collect())));
                        }
                    }
                    change.objects[at].outcome = Outcome::ProxyDelete(entries);
                }
                if change.waiting > 0 {
                    return None;
                }
                let change = self.pending.remove(&req_id)?;
                Some(self.changed(&change))
            }
        }
    }

    fn committed(&mut self, id: u64, group: &[usize], result: Result<Vec<String>, Refusal>) -> Option<Vec<u8>> {
        let change = self.pending.get_mut(&id)?;
        change.waiting -= 1;
        match result {
            Ok(touched) => {
                let mut touched = touched.into_iter();
                for at in group {
                    let object = &mut change.objects[*at];
                    object.outcome = Outcome::Local(Ok(touched.by_ref().take(object.ops.len()).collect()));
                }
            }
            Err(refusal) => {
                let code = code(&refusal, change.verb, self.model.supports(&refusal.path));
                let why = format!("{}: {}", refusal.path, reason(&refusal));
                if !change.partial {
                    let message = self.pending.remove(&id)?.message;
                    return Some(self.error(&message, code, &why));
                }
                for at in group {
                    change.objects[*at].outcome = Outcome::Local(Err((code, why.clone())));
                }
            }
        }
        if change.waiting > 0 {
            return None;
        }
        let change = self.pending.remove(&id)?;
        Some(self.changed(&change))
    }

    fn changed(&self, change: &Change) -> Vec<u8> {
        let (kind, field) = match change.verb {
            Verb::Set => (5, 4),
            Verb::Add => (9, 5),
            Verb::Delete => (11, 6),
        };
        self.response(&change.message, kind, field, |w| {
            for object in &change.objects {
                w.msg(1, |w| {
                    w.str(1, &object.requested).msg(2, |w| match &object.outcome {
                        Outcome::ProxySet(entries) => {
                            let res = entries.first().map(|(_, r)| r);
                            match res {
                                Some(Err((code, why))) => {
                                    w.msg(1, |w| {
                                        w.fixed32(1, *code).str(2, why);
                                    });
                                }
                                Some(Ok(rows)) => {
                                    w.msg(2, |w| {
                                        for (row, values) in rows {
                                            w.msg(1, |w| {
                                                w.str(1, row);
                                                for (name, value) in values {
                                                    if self.is_readable(&format!("{row}{name}")) {
                                                        w.entry(3, name, value);
                                                    }
                                                }
                                            });
                                        }
                                    });
                                }
                                None => {
                                    w.msg(2, |_| {});
                                }
                            }
                        }
                        Outcome::ProxyAdd(row, keys) => {
                            w.msg(2, |w| {
                                w.str(1, row);
                                for (name, value) in keys {
                                    if self.is_readable(&format!("{row}{name}")) {
                                        w.entry(3, name, value);
                                    }
                                }
                            });
                        }
                        Outcome::ProxyDelete(entries) => {
                            let res = entries.first().map(|(_, r)| r);
                            match res {
                                Some(Err((code, why))) => {
                                    w.msg(1, |w| {
                                        w.fixed32(1, *code).str(2, why);
                                    });
                                }
                                Some(Ok(affected)) => {
                                    w.msg(2, |w| {
                                        for path in affected {
                                            if self.permit.may(Of::Instance, Right::Read, path) {
                                                w.str(1, path);
                                            }
                                        }
                                    });
                                }
                                None => {
                                    w.msg(2, |_| {});
                                }
                            }
                        }
                        Outcome::Local(Err((code, why))) => {
                            w.msg(1, |w| {
                                w.fixed32(1, *code).str(2, why);
                            });
                        }
                        Outcome::Local(Ok(touched)) => {
                            w.msg(2, |w| match change.verb {
                                Verb::Add => {
                                    let row = touched.first().map_or("", String::as_str);
                                    w.str(1, row);
                                    for (name, value) in self.keys(row) {
                                        w.entry(3, name, value);
                                    }
                                }
                                Verb::Delete => {
                                    let seen = |row: &&String| self.permit.may(Of::Instance, Right::Read, row);
                                    touched.iter().filter(seen).for_each(|path| {
                                        w.str(1, path);
                                    });
                                }
                                Verb::Set => {
                                    let mut rows = BTreeMap::<&str, Vec<(&str, &str)>>::new();
                                    for path in touched.iter().filter(|path| self.is_readable(path)) {
                                        let (row, name) = path.split_at(path.rfind('.').map_or(0, |dot| dot + 1));
                                        let value = self.model.values.get(path).map_or("", String::as_str);
                                        rows.entry(row).or_default().push((name, value));
                                    }
                                    for (row, values) in rows {
                                        w.msg(1, |w| {
                                            w.str(1, row);
                                            for (name, value) in values {
                                                w.entry(3, name, value);
                                            }
                                        });
                                    }
                                }
                            });
                        }
                    });
                });
            }
        })
    }

    /// Has a command done, in each row that its path means. The answer says where each request
    /// is, and what comes of it is told later to whoever subscribed.
    fn operate(&mut self, id: &str, asked: &str, key: &str, answer: bool, values: BTreeMap<String, String>) -> Output {
        let mut out = Output::default();
        let def_kind = self.model.def(asked).map(|def| &def.kind);
        let is_sync = matches!(def_kind, Some(Kind::Command { sync: true, .. }));
        let known = matches!(def_kind, Some(Kind::Command { .. }));
        let mut commands = if known { self.expand(asked) } else { Vec::new() };
        let found = commands.len();
        commands.retain(|command| self.permit.may(Of::Command, Right::Execute, command));
        let could = self.permit.could(Of::Command, Right::Execute, &Model::kind(asked));
        let is_denied = commands.len() < found || known && !could;
        let sync_op = if is_sync && !commands.is_empty() {
            self.next_sync_op += 1;
            let op_id = self.next_sync_op;
            let results = commands.iter().map(|command| (command.clone(), None)).collect();
            self.pending_sync.insert(op_id, PendingSyncOperate { id: id.into(), answer, results });
            Some(op_id)
        } else {
            None
        };
        for command in commands {
            self.runs += 1;
            let number = self.runs;
            let running = Running { command, key: key.into(), values: values.clone(), sync_op };
            if running.command == VALIDATE {
                if answer {
                    out.records.push(self.response(id, 7, 7, |w| {
                        w.msg(1, |w| {
                            w.str(1, &running.command).str(2, &format!("{REQUESTS}{number}"));
                        });
                    }));
                }
                match self.prepare_validate(&running.values) {
                    Err(err) => out.records.extend(self.ran(&running, &BTreeMap::new(), Some(&err)).records),
                    Ok((expanded_ops, op_map, local_refusals)) if local_refusals.is_empty() => {
                        self.pending_validations.push((number, running.clone(), op_map));
                        out.validations.push((number, running, expanded_ops));
                    }
                    Ok((_, _, local_refusals)) => {
                        let values = format_validation(false, &[], false, &local_refusals);
                        out.records.extend(self.ran(&running, &values, None).records);
                    }
                }
                continue;
            }
            if running.command == REPLAY_EVENTS {
                if answer {
                    out.records.push(self.response(id, 7, 7, |w| {
                        w.msg(1, |w| {
                            w.str(1, &running.command).str(2, &format!("{REQUESTS}{number}"));
                        });
                    }));
                }
                match prepare_replay(&running.values) {
                    Err(err) => out.records.extend(self.ran(&running, &BTreeMap::new(), Some(&err)).records),
                    Ok((since, until, refs)) => {
                        self.pending_replays.push((number, running.clone(), refs));
                        out.replays.push((number, running, since, until));
                    }
                }
                continue;
            }
            self.running.push((number, running.clone()));
            out.runs.push((number, running));
        }
        // Synchronous commands hold their OperateResp until the core returns every outcome.
        if answer && sync_op.is_none() && (!out.runs.is_empty() || out.records.is_empty()) {
            out.records.push(self.response(id, 7, 7, |w| {
                for (number, running) in &out.runs {
                    w.msg(1, |w| {
                        w.str(1, &running.command).str(2, &format!("{REQUESTS}{number}"));
                    });
                }
                if out.runs.is_empty() {
                    let (code, why) = match known {
                        _ if is_denied && asked == super::roles::PACKET_CAPTURE => (
                            DENIED,
                            "packet capture requires an explicit ControllerTrust.Role permission targeting Device.PacketCaptureDiagnostics()",
                        ),
                        _ if is_denied => (DENIED, "this controller may not do that"),
                        true => (7016, "there is no such row"),
                        false => (7022, "this command is not supported"),
                    };
                    w.msg(1, |w| {
                        w.str(1, asked).msg(4, |w| {
                            w.fixed32(1, code).str(2, why);
                        });
                    });
                }
            }));
        }
        out
    }

    fn prepare_validate(&self, values: &BTreeMap<String, String>) -> Result<PreparedValidate, String> {
        if let Some(name) = values.keys().find(|name| name.as_str() != "Operations") {
            return Err(format!("it does not take {name}"));
        }
        let raw = values.get("Operations").map(String::as_str).unwrap_or("");
        if raw.is_empty() {
            return Err("Operations is required".into());
        }
        let ops: Vec<Op> =
            serde_json::from_slice(raw.as_bytes()).map_err(|e| format!("invalid Operations JSON: {e}"))?;
        let mut expanded_ops = Vec::new();
        let mut op_map = Vec::new();
        let mut refusals = Vec::new();
        for (index, op) in ops.into_iter().enumerate() {
            match op {
                Op::RevertOwner { .. } => {
                    refusals.push((index, String::new(), "unsupported", "RevertOwner is not supported".into()));
                }
                Op::ResetSubscriber => {
                    refusals.push((index, String::new(), "unsupported", "ResetSubscriber is not supported".into()));
                }
                Op::Set { path, value } => {
                    if self.model.service_for(&path).is_some() {
                        refusals.push((index, path, "unsupported", "dynamic service paths cannot be validated".into()));
                    } else if path.contains('*') || path.contains('[') {
                        let real = self.expand(&path);
                        if real.is_empty() {
                            let (code, why) = if self.permit.could(Of::Param, Right::Write, &Model::kind(&path)) {
                                ("unknown_path", "no matching row")
                            } else {
                                ("permission_denied", "this controller may not do that")
                            };
                            refusals.push((index, path, code, why.into()));
                        } else {
                            for target in real {
                                if !self.is_foreign_subscription(&target)
                                    && !self.is_bad_subscription_recipient(&target, &value)
                                    && self.permit.may(Of::Param, Right::Write, &target)
                                {
                                    expanded_ops.push(Op::Set { path: target, value: value.clone() });
                                    op_map.push(index);
                                } else {
                                    refusals.push((
                                        index,
                                        target,
                                        "permission_denied",
                                        "this controller may not do that".into(),
                                    ));
                                }
                            }
                        }
                    } else if self.is_foreign_subscription(&path) || self.is_bad_subscription_recipient(&path, &value) {
                        refusals.push((index, path, "permission_denied", "this controller may not do that".into()));
                    } else if self.permit.may(Of::Param, Right::Write, &path) {
                        expanded_ops.push(Op::Set { path, value });
                        op_map.push(index);
                    } else {
                        refusals.push((index, path, "permission_denied", "this controller may not do that".into()));
                    }
                }
                Op::Add { table, number, mut values } => {
                    if self.model.service_for(&table).is_some() {
                        refusals.push((
                            index,
                            table,
                            "unsupported",
                            "dynamic service paths cannot be validated".into(),
                        ));
                        continue;
                    }
                    let kind = Model::kind(&table);
                    if !self.permit.may(Of::Object, Right::Write, &kind) {
                        refusals.push((index, table, "permission_denied", "this controller may not do that".into()));
                        continue;
                    }
                    let mut denied_field = false;
                    for name in values.keys() {
                        if !self.permit.may(Of::Param, Right::Write, &format!("{kind}{{i}}.{name}")) {
                            refusals.push((
                                index,
                                format!("{table}{name}"),
                                "permission_denied",
                                "this controller may not do that".into(),
                            ));
                            denied_field = true;
                        }
                    }
                    if denied_field {
                        continue;
                    }
                    if table == SUBSCRIPTIONS {
                        let own = self.row.trim_end_matches('.');
                        if self.scope_subscriptions {
                            if own.is_empty() || values.get("Recipient").is_some_and(|r| r.trim_end_matches('.') != own)
                            {
                                refusals.push((
                                    index,
                                    table,
                                    "permission_denied",
                                    "this controller may not do that".into(),
                                ));
                                continue;
                            }
                            values.insert("Recipient".into(), own.into());
                        } else {
                            values.entry("Recipient".into()).or_insert_with(|| own.into());
                        }
                    }
                    expanded_ops.push(Op::Add { table, number, values });
                    op_map.push(index);
                }
                Op::Delete { path } => {
                    if self.model.service_for(&path).is_some() {
                        refusals.push((index, path, "unsupported", "dynamic service paths cannot be validated".into()));
                    } else if path.contains('*') || path.contains('[') {
                        let real = self.expand(&path);
                        if real.is_empty() {
                            let (code, why) = if self.permit.could(Of::Instance, Right::Write, &Model::kind(&path)) {
                                ("unknown_path", "no matching row")
                            } else {
                                ("permission_denied", "this controller may not do that")
                            };
                            refusals.push((index, path, code, why.into()));
                        } else {
                            for target in real {
                                if !self.is_foreign_subscription(&target)
                                    && self.permit.may(Of::Instance, Right::Write, &target)
                                {
                                    expanded_ops.push(Op::Delete { path: target });
                                    op_map.push(index);
                                } else {
                                    refusals.push((
                                        index,
                                        target,
                                        "permission_denied",
                                        "this controller may not do that".into(),
                                    ));
                                }
                            }
                        }
                    } else if !self.is_foreign_subscription(&path) && self.permit.may(Of::Instance, Right::Write, &path)
                    {
                        expanded_ops.push(Op::Delete { path });
                        op_map.push(index);
                    } else {
                        refusals.push((index, path, "permission_denied", "this controller may not do that".into()));
                    }
                }
            }
        }
        if let Err(why) = super::bulkdata::validate_ops(&self.model, &expanded_ops, self.bulkdata_limits) {
            refusals.push((0, super::bulkdata::ROOT.into(), "limit_exceeded", why));
        }
        Ok((expanded_ops, op_map, refusals))
    }

    /// Takes a pending dry-run validation matching `number`.
    pub fn take_validation(&mut self, number: u64) -> Option<(Running, Vec<usize>)> {
        let at = self.pending_validations.iter().position(|(one, _, _)| *one == number)?;
        let (_, run, op_map) = self.pending_validations.remove(at);
        Some((run, op_map))
    }

    /// Formats the result of a dry-run validation for the requesting controller.
    pub fn validated(
        &mut self,
        run: &Running,
        op_map: &[usize],
        valid: bool,
        managers: &[String],
        reachability_trial: bool,
        refusals: &[Refusal],
    ) -> Output {
        let mapped: Vec<LocalRefusal> = refusals
            .iter()
            .map(|r| {
                let op = op_map.get(r.op).copied().unwrap_or(r.op);
                let why = if r.why.is_empty() { reason(r).to_string() } else { r.why.clone() };
                (op, r.path.clone(), r.reason.as_str(), why)
            })
            .collect();
        let values = format_validation(valid, managers, reachability_trial, &mapped);
        self.ran(run, &values, None)
    }

    /// Takes a pending event replay query matching `number`.
    pub fn take_replay(&mut self, number: u64) -> Option<(Running, Vec<String>)> {
        let at = self.pending_replays.iter().position(|(one, _, _)| *one == number)?;
        let (_, run, refs) = self.pending_replays.remove(at);
        Some((run, refs))
    }

    /// Filters replayed events by the caller's `Notify` role and `ReferenceList`, then formats the response.
    pub fn replayed(&mut self, run: &Running, refs: &[String], buffer_start: u64, events: &[ReplayedEvent]) -> Output {
        const MAX_EVENTS_JSON: usize = 60_000;
        let mut items: Vec<serde_json::Value> = events
            .iter()
            .filter(|ev| {
                self.permit.may(Of::Command, Right::Notify, &ev.path) && refs.iter().any(|r| covers(r, &ev.path))
            })
            .map(|ev| {
                let mut val_map = serde_json::Map::new();
                for (k, v) in &ev.values {
                    val_map.insert(k.clone(), serde_json::Value::String(v.clone()));
                }
                let mut obj = serde_json::Map::new();
                obj.insert("seq".into(), serde_json::Value::Number(ev.seq.into()));
                obj.insert("first_time".into(), serde_json::Value::String(Time(Some(ev.first_time)).write()));
                obj.insert("last_time".into(), serde_json::Value::String(Time(Some(ev.last_time)).write()));
                obj.insert("count".into(), serde_json::Value::Number(ev.count.into()));
                obj.insert("path".into(), serde_json::Value::String(ev.path.clone()));
                obj.insert("values".into(), serde_json::Value::Object(val_map));
                serde_json::Value::Object(obj)
            })
            .collect();
        let mut truncated = false;
        let mut encoded = serde_json::to_vec(&items).unwrap_or_else(|_| b"[]".to_vec());
        while encoded.len() > MAX_EVENTS_JSON && !items.is_empty() {
            items.remove(0);
            truncated = true;
            encoded = serde_json::to_vec(&items).unwrap_or_else(|_| b"[]".to_vec());
        }
        let mut values = BTreeMap::new();
        values.insert("BufferStart".into(), Time((buffer_start > 0).then_some(buffer_start)).write());
        values.insert("EventCount".into(), items.len().to_string());
        values.insert("Truncated".into(), if truncated { "true" } else { "false" }.into());
        values.insert("Events".into(), String::from_utf8(encoded).unwrap_or_else(|_| "[]".into()));
        self.ran(run, &values, None)
    }

    /// A command that this one asked for is done.
    pub fn take_run(&mut self, number: u64) -> Option<Running> {
        let at = self.running.iter().position(|(one, _)| *one == number)?;
        Some(self.running.remove(at).1)
    }

    /// Cancels an in-flight command when a peer disconnects, releasing any pending sync state.
    pub fn drop_run(&mut self, number: u64) {
        if let Some(run) = self.take_run(number)
            && let Some(op_id) = run.sync_op
        {
            self.pending_sync.remove(&op_id);
        }
    }

    /// What came of a command: synchronous commands return `OperateResp` directly to the
    /// caller, while async commands emit `OperationComplete` to subscribers.
    pub fn ran(&mut self, run: &Running, values: &BTreeMap<String, String>, wrong: Option<&str>) -> Output {
        let mut out = Output::default();
        if let Some(op_id) = run.sync_op {
            let outcome = match wrong {
                None => Ok(values.clone()),
                Some(why) => Err(why.to_string()),
            };
            let ready = if let Some(pending) = self.pending_sync.get_mut(&op_id) {
                if let Some((_, slot)) =
                    pending.results.iter_mut().find(|(cmd, slot)| *cmd == run.command && slot.is_none())
                {
                    *slot = Some(outcome);
                }
                pending.results.iter().all(|(_, slot)| slot.is_some())
            } else {
                false
            };
            if ready
                && let Some(pending) = self.pending_sync.remove(&op_id)
                && pending.answer
            {
                out.records.push(self.response(&pending.id, 7, 7, |w| {
                    for (command, result) in &pending.results {
                        w.msg(1, |w| {
                            w.str(1, command);
                            match result {
                                Some(Ok(vals)) => {
                                    w.msg(3, |w| {
                                        for (name, value) in vals {
                                            w.entry(1, name, value);
                                        }
                                    });
                                }
                                Some(Err(why)) => {
                                    w.msg(4, |w| {
                                        w.fixed32(1, 7022).str(2, why);
                                    });
                                }
                                None => {}
                            };
                        });
                    }
                }));
            }
            return out;
        }
        let Running { command, key, .. } = run;
        let mut wanted = if self.linked { self.subscribers("OperationComplete", command) } else { Vec::new() };
        if wanted.is_empty() && self.direct_notify {
            wanted.push("local".into());
        }
        let (object, name) = command.split_at(command.rfind('.').map_or(0, |dot| dot + 1));
        for id in wanted {
            out.records.push(self.notify(&id, |w| {
                w.msg(7, |w| {
                    w.str(1, object).str(2, name).str(3, key);
                    match wrong {
                        None => w.msg(4, |w| {
                            for (name, value) in values {
                                w.entry(1, name, value);
                            }
                        }),
                        Some(why) => w.msg(5, |w| {
                            w.fixed32(1, 7022).str(2, why);
                        }),
                    };
                });
            }));
        }
        out
    }

    fn answer(&self, record: Vec<u8>) -> Output {
        Output { records: vec![record], ..Output::default() }
    }

    fn response(&self, id: &str, kind: u64, field: u32, build: impl FnOnce(&mut Writer)) -> Vec<u8> {
        self.wrap(id, kind, |w| {
            w.msg(2, |w| {
                w.msg(field, build);
            });
        })
    }

    fn error(&self, id: &str, code: u32, why: &str) -> Vec<u8> {
        self.wrap(id, 0, |w| {
            w.msg(3, |w| {
                w.fixed32(1, code).str(2, why);
            });
        })
    }

    fn notify(&mut self, subscription: &str, build: impl FnOnce(&mut Writer)) -> Vec<u8> {
        self.messages += 1;
        self.wrap(&format!("notify-{}", self.messages), 3, |w| {
            w.msg(1, |w| {
                w.msg(8, |w| {
                    w.str(1, subscription);
                    build(w);
                });
            });
        })
    }

    fn wrap(&self, id: &str, kind: u64, body: impl FnOnce(&mut Writer)) -> Vec<u8> {
        let mut message = Writer::default();
        message.msg(1, |w| {
            w.str(1, id).uint(2, kind);
        });
        message.msg(2, body);
        let mut record = Writer::default();
        record.str(1, VERSION).str(2, &self.controller).str(3, &self.endpoint).msg(7, |w| {
            w.bytes(2, &message.buf);
        });
        record.buf
    }
}

type LocalRefusal = (usize, String, &'static str, String);
type PreparedValidate = (Vec<Op>, Vec<usize>, Vec<LocalRefusal>);
type PreparedReplay = (Option<u64>, Option<u64>, Vec<String>);

fn prepare_replay(values: &BTreeMap<String, String>) -> Result<PreparedReplay, String> {
    if let Some(name) = values.keys().find(|name| !matches!(name.as_str(), "Since" | "Until" | "ReferenceList")) {
        return Err(format!("it does not take {name}"));
    }
    let parse_bound = |field: &str| -> Result<Option<u64>, String> {
        let raw = values.get(field).map(String::as_str).unwrap_or("").trim();
        if raw.is_empty() {
            return Ok(None);
        }
        Time::parse(raw).map(|t| t.0).ok_or_else(|| format!("invalid {field} timestamp"))
    };
    let since = parse_bound("Since")?;
    let until = parse_bound("Until")?;
    if let (Some(start), Some(end)) = (since, until)
        && start > end
    {
        return Err("Since must not be after Until".into());
    }
    let refs: Vec<String> = values
        .get("ReferenceList")
        .map(String::as_str)
        .unwrap_or("")
        .split([',', ' '])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(String::from)
        .collect();
    let refs = if refs.is_empty() { vec!["Device.".into()] } else { refs };
    Ok((since, until, refs))
}

fn format_validation(
    valid: bool,
    managers: &[String],
    reachability_trial: bool,
    refusals: &[LocalRefusal],
) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    values.insert("Valid".into(), if valid { "true" } else { "false" }.into());
    values.insert("Managers".into(), managers.join(","));
    values.insert("ReachabilityTrial".into(), if reachability_trial { "true" } else { "false" }.into());
    for (idx, (op, path, code, why)) in refusals.iter().enumerate() {
        let n = idx + 1;
        values.insert(format!("Refusals.{n}.Op"), op.to_string());
        values.insert(format!("Refusals.{n}.Path"), path.clone());
        values.insert(format!("Refusals.{n}.Reason"), (*code).into());
        values.insert(format!("Refusals.{n}.Why"), why.clone());
    }
    values
}

/// One value in a Set or an Add.
struct Setting {
    name: String,
    value: String,
    required: bool,
}

fn denied(path: String) -> Object {
    let why = format!("{path}: this controller may not do that");
    Object { requested: path, ops: Vec::new(), proxy_op: None, outcome: Outcome::Local(Err((DENIED, why))) }
}

fn table_of(row: &str) -> &str {
    let row = row.trim_end_matches('.');
    &row[..row.rfind('.').map_or(0, |dot| dot + 1)]
}

/// The path and values of each object in a Set or an Add.
fn settings<'a>(objects: impl Iterator<Item = Value<'a>>) -> impl Iterator<Item = (String, Vec<Setting>)> {
    objects.filter_map(|object| {
        let object = fields(object.bytes()).ok()?;
        let values = all(&object, 2).filter_map(|setting| {
            let setting = fields(setting.bytes()).ok()?;
            let text = |number| get(&setting, number).map_or("", Value::str).to_string();
            let required = get(&setting, 3).is_some_and(|value| value.uint() != 0);
            Some(Setting { name: text(1), value: text(2), required })
        });
        Some((get(&object, 1).map_or("", Value::str).to_string(), values.collect()))
    })
}

fn code(refusal: &Refusal, verb: Verb, supported: bool) -> u32 {
    match refusal.reason {
        Reason::UnknownPath if supported => 7016,
        Reason::UnknownPath => 7010,
        Reason::NotWritable if verb == Verb::Add && refusal.path.ends_with('.') => 7019,
        Reason::NotWritable => 7013,
        Reason::BadValue => 7012,
        Reason::TooMany => 7005,
        Reason::NotSaved | Reason::NoAnswer => 7003,
        Reason::Refused | Reason::NoSuchRow => 7012,
        Reason::InUse => 7024,
        Reason::Taken => 7025,
        Reason::PermissionDenied => DENIED,
    }
}

fn reason(refusal: &Refusal) -> &str {
    match refusal.reason {
        Reason::UnknownPath => "there is no such path",
        Reason::NotWritable => "this cannot be changed",
        Reason::BadValue => "this value is not allowed",
        Reason::TooMany => {
            if refusal.why.is_empty() {
                "there are too many"
            } else {
                &refusal.why
            }
        }
        Reason::NotSaved => "the change could not be saved",
        Reason::NoAnswer => "what this belongs to did not answer",
        Reason::Refused => &refusal.why,
        Reason::NoSuchRow => "it points at a row that does not exist",
        Reason::InUse => "something else points at it",
        Reason::Taken => "another row has this name",
        Reason::PermissionDenied => {
            if refusal.why.is_empty() {
                "this controller may not do that"
            } else {
                &refusal.why
            }
        }
    }
}

/// Reads the answers the way a controller would.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::usp::model::tests::ACS;
    use crate::usp::pb::map;

    fn agent() -> Agent {
        let mut agent = Agent::new("os::gateway".into(), "self::acs".into(), ACS.into());
        agent.model = crate::usp::model::tests::model();
        agent.permit = Permit::full();
        agent
    }

    /// As the group does it.
    fn changed(agent: &mut Agent, values: BTreeMap<String, Option<String>>) -> Output {
        agent.model.update(&values);
        agent.heard(&Hear::Changed { values })
    }

    fn ask(from: &str, field: u32, build: impl FnOnce(&mut Writer)) -> Vec<u8> {
        let mut message = Writer::default();
        message.msg(1, |w| {
            w.str(1, "m1");
        });
        message.msg(2, |w| {
            w.msg(1, |w| {
                w.msg(field, build);
            });
        });
        let mut record = Writer::default();
        record.str(2, "os::gateway").str(3, from).msg(7, |w| {
            w.bytes(2, &message.buf);
        });
        record.buf
    }

    /// The bytes at a trail of field numbers.
    fn dig<'a>(bytes: &'a [u8], trail: &[u32]) -> &'a [u8] {
        trail.iter().fold(bytes, |bytes, number| get(&fields(bytes).unwrap(), *number).expect("field").bytes())
    }

    fn string(bytes: &[u8], trail: &[u32]) -> String {
        String::from_utf8(dig(bytes, trail).to_vec()).unwrap()
    }

    const RESPONSE: [u32; 4] = [7, 2, 2, 2];

    #[test]
    fn a_get_answers_from_the_model() {
        let out = agent().record(&ask("self::acs", 1, |w| {
            w.str(1, "Device.DeviceInfo.").str(1, "Device.WiFi.");
        }));
        let answer = dig(&out.records[0], &RESPONSE);
        let results = fields(dig(answer, &[1])).unwrap();
        let results = all(&results, 1).map(|r| fields(r.bytes()).unwrap()).collect::<Vec<_>>();
        let resolved = fields(get(&results[0], 4).unwrap().bytes()).unwrap();
        assert_eq!(get(&resolved, 1).unwrap().str(), "Device.DeviceInfo.");
        assert_eq!(map(&resolved, 2), [("FriendlyName", "home"), ("UpTime", "5")]);
        assert_eq!(get(&results[1], 2), Some(Value::Fixed32(7026)));
    }

    #[test]
    fn only_our_controller_is_answered() {
        let request = ask("self::stranger", 1, |w| {
            w.str(1, "Device.");
        });
        assert!(agent().record(&request).records.is_empty());
    }

    fn set(path: &str, name: &str, value: &str, partial: bool) -> Vec<u8> {
        ask("self::acs", 4, |w| {
            w.bool(1, partial).msg(2, |w| {
                w.str(1, path).msg(2, |w| {
                    w.str(1, name).str(2, value);
                });
            });
        })
    }

    #[test]
    fn a_set_is_answered_once_the_core_has_committed_it() {
        let mut agent = agent();
        let out = agent.record(&set("Device.DeviceInfo.", "FriendlyName", "attic", false));
        assert!(out.records.is_empty(), "nothing is said before it is true");
        let path = "Device.DeviceInfo.FriendlyName".to_string();
        assert_eq!(out.commits, [(1, vec![Op::Set { path: path.clone(), value: "attic".into() }])]);
        changed(&mut agent, [(path.clone(), Some("attic".into()))].into());
        let out = agent.heard(&Hear::Committed { id: 1, result: Ok(vec![path]) });
        let updated = dig(&out.records[0], &[7, 2, 2, 2, 4, 1, 2, 2, 1]);
        assert_eq!(map(&fields(updated).unwrap(), 3), [("FriendlyName", "attic")]);
    }

    #[test]
    fn a_refused_change_says_why() {
        for (partial, trail) in [(false, &[7, 2, 2, 3][..]), (true, &[7, 2, 2, 2, 4, 1, 2, 1][..])] {
            let mut agent = agent();
            agent.record(&set("Device.DeviceInfo.", "UpTime", "1", partial));
            let refusal = Refusal {
                op: 0,
                path: "Device.DeviceInfo.UpTime".into(),
                reason: Reason::NotWritable,
                why: String::new(),
            };
            let out = agent.heard(&Hear::Committed { id: 1, result: Err(refusal) });
            let failure = fields(dig(&out.records[0], trail)).unwrap();
            assert_eq!(get(&failure, 1), Some(Value::Fixed32(7013)));
        }
    }

    #[test]
    fn an_add_that_is_partial_is_one_commit_for_each_object() {
        let mut agent = agent();
        let out = agent.record(&ask("self::acs", 5, |w| {
            w.bool(1, true);
            for _ in 0..2 {
                w.msg(2, |w| {
                    w.str(1, SUBSCRIPTIONS);
                });
            }
        }));
        assert_eq!(out.commits.len(), 2);
        assert!(agent.heard(&Hear::Committed { id: 2, result: Ok(vec!["b".into()]) }).records.is_empty());
        let out = agent.heard(&Hear::Committed { id: 1, result: Ok(vec!["a".into()]) });
        assert_eq!(string(&out.records[0], &[7, 2, 2, 2, 5, 1, 2, 2, 1]), "a");
        assert!(agent.pending.is_empty() && agent.asked.is_empty());
    }

    #[test]
    fn a_change_is_reported_to_who_asked() {
        let mut agent = agent();
        let change = |value: &str| [("Device.DeviceInfo.UpTime".to_string(), Some(value.to_string()))].into();
        assert!(changed(&mut agent, change("6")).records.is_empty(), "the link is not up yet");
        let hello = agent.link_up();
        assert_eq!(hello.records.len(), 2, "who we are, and Boot!");
        assert_eq!(agent.link_up().records.len(), 1, "Boot! is said once");
        let out = changed(&mut agent, change("7"));
        assert_eq!(string(&out.records[0], &[7, 2, 2, 1, 8, 1]), "up");
        assert_eq!(string(&out.records[0], &[7, 2, 2, 1, 8, 4, 2]), "7");
    }

    #[test]
    fn a_table_is_described_once_whatever_it_holds() {
        let out = agent().record(&ask("self::acs", 2, |w| {
            w.str(1, "Device.").bool(5, true);
        }));
        let result = fields(dig(&out.records[0], &[7, 2, 2, 2, 2, 1])).unwrap();
        let objects = all(&result, 5).map(|o| string(o.bytes(), &[1])).collect::<Vec<_>>();
        let expected = [
            "Device.",
            "Device.DeviceInfo.",
            "Device.LocalAgent.",
            "Device.LocalAgent.Controller.{i}.",
            "Device.LocalAgent.Subscription.{i}.",
        ];
        assert_eq!(objects, expected);
    }

    #[test]
    fn instances_are_rows() {
        let out = agent().record(&ask("self::acs", 3, |w| {
            w.str(1, "Device.");
        }));
        let result = fields(dig(&out.records[0], &[7, 2, 2, 2, 3, 1])).unwrap();
        let rows = all(&result, 4).map(|o| string(o.bytes(), &[1])).collect::<Vec<_>>();
        assert_eq!(rows, [ACS.to_string(), format!("{SUBSCRIPTIONS}1."), format!("{SUBSCRIPTIONS}12.")]);
    }

    /// It reads what a device is and sees its subscriptions, and may change the name of the second one only.
    fn limited() -> Agent {
        let mut agent = agent();
        agent.permit = crate::usp::roles::tests::permit(
            "1 1 Device.DeviceInfo. r--- r--- r--- r---
             1 2 Device.LocalAgent.Subscription. r--- r--- r--- r---
             1 3 Device.LocalAgent.Subscription.*.ReferenceList ---- ---- ---- ----
             1 4 Device.LocalAgent.Subscription.12.ID rw-- ---- ---- ----",
        );
        agent
    }

    /// The code of the error that a request got as a whole.
    fn code_of(out: &Output) -> Option<Value<'_>> {
        get(&fields(dig(&out.records[0], &[7, 2, 2, 3])).unwrap(), 1)
    }

    fn text_of(out: &Output) -> String {
        String::from_utf8_lossy(&out.records[0]).into_owned()
    }

    #[test]
    fn what_a_role_may_not_read_is_as_if_it_was_not_there() {
        let mut agent = limited();
        let mut asks = |field: u32, path: &str| {
            agent.record(&ask("self::acs", field, |w| {
                w.str(1, path);
                if field == 2 {
                    w.bool(5, true).bool(4, true).bool(3, true);
                }
            }))
        };
        let seen = text_of(&asks(1, "Device."));
        assert!(seen.contains("FriendlyName") && seen.contains("NotifType"), "{seen}");
        assert!(
            !seen.contains("ReferenceList") && !seen.contains("self::acs\u{12}") && !seen.contains("EndpointID"),
            "{seen}"
        );
        for path in ["Device.LocalAgent.Controller.", "Device.LocalAgent.Controller.1.EndpointID", "Device.WiFi."] {
            let out = asks(1, path);
            let failure = fields(dig(&out.records[0], &[7, 2, 2, 2, 1, 1])).unwrap();
            assert_eq!(get(&failure, 2), Some(Value::Fixed32(7026)), "{path} is not told from one that does not exist");
        }
        let model = text_of(&asks(2, "Device."));
        assert!(model.contains("UpTime") && !model.contains("Controller.") && !model.contains("Boot!"), "{model}");
        assert!(!model.contains("ReferenceList"));
        let rows = text_of(&asks(3, "Device."));
        assert!(rows.contains("Subscription.12.") && !rows.contains("Controller.1."), "{rows}");
    }

    /// Whether a search finds something would tell what is in it.
    #[test]
    fn nobody_can_search_by_what_they_may_not_read() {
        let find = |agent: &mut Agent, test: &str| {
            let path = format!("{SUBSCRIPTIONS}[{test}].ID");
            text_of(&agent.record(&ask("self::acs", 1, |w| {
                w.str(1, &path);
            })))
        };
        let secret = "ReferenceList==\"Device.DeviceInfo.UpTime\"";
        assert!(find(&mut agent(), secret).contains("Subscription.12."));
        let mut agent = limited();
        assert!(find(&mut agent, "NotifType==\"ValueChange\"").contains("Subscription.12."));
        assert!(!find(&mut agent, secret).contains("Subscription.12."));
        assert!(!find(&mut agent, &format!("NotifType==\"ValueChange\"&&{secret}")).contains("Subscription.12."));
        let change = set(&format!("{SUBSCRIPTIONS}[{secret}]."), "ID", "x", false);
        assert!(agent.record(&change).commits.is_empty());
    }

    #[test]
    fn what_a_role_may_not_change_is_refused() {
        let mut agent = limited();
        let refused = |out: &Output| {
            assert!(out.commits.is_empty() && out.runs.is_empty());
            assert_eq!(code_of(out), Some(Value::Fixed32(7006)));
        };
        refused(&agent.record(&set("Device.DeviceInfo.", "FriendlyName", "attic", false)));
        refused(&agent.record(&set(&format!("{SUBSCRIPTIONS}1."), "ID", "x", false)));
        // Of all of them it may change one, and that is not all of them.
        refused(&agent.record(&set(&format!("{SUBSCRIPTIONS}*."), "ID", "x", false)));
        assert_eq!(agent.record(&set(&format!("{SUBSCRIPTIONS}12."), "ID", "x", false)).commits.len(), 1);
        refused(&agent.record(&ask("self::acs", 5, |w| {
            w.msg(2, |w| {
                w.str(1, SUBSCRIPTIONS);
            });
        })));
        refused(&agent.record(&ask("self::acs", 6, |w| {
            w.str(2, &format!("{SUBSCRIPTIONS}12."));
        })));
        // One that is partial says it for each.
        let out = agent.record(&set("Device.DeviceInfo.", "FriendlyName", "attic", true));
        let failure = fields(dig(&out.records[0], &[7, 2, 2, 2, 4, 1, 2, 1])).unwrap();
        assert!(out.commits.is_empty() && get(&failure, 1) == Some(Value::Fixed32(7006)));
    }

    /// TR-369, 8.9.2.1: one that may not be set is left out, unless it is needed.
    #[test]
    fn an_add_leaves_out_what_may_not_be_set() {
        let mut agent = agent();
        agent.permit = crate::usp::roles::tests::permit(
            "1 1 Device. rwxn rwxn rwxn rwxn
             1 2 Device.LocalAgent.Subscription.*.ReferenceList ---- ---- ---- ----",
        );
        let mut add = |required: bool| {
            agent.record(&ask("self::acs", 5, |w| {
                w.msg(2, |w| {
                    w.str(1, SUBSCRIPTIONS);
                    for name in ["ID", "ReferenceList"] {
                        w.msg(2, |w| {
                            w.str(1, name).str(2, "x").bool(3, required && name != "ID");
                        });
                    }
                });
            }))
        };
        let out = add(false);
        let Op::Add { values, .. } = &out.commits[0].1[0] else { panic!("it adds") };
        assert_eq!(values.keys().collect::<Vec<_>>(), ["ID", "Recipient"]);
        assert_eq!(code_of(&add(true)), Some(Value::Fixed32(7006)));
    }

    #[test]
    fn only_who_may_be_told_is_told() {
        let mut agent = agent();
        assert_eq!(agent.link_up().records.len(), 2);
        let change = |value: &str| [("Device.DeviceInfo.UpTime".to_string(), Some(value.to_string()))].into();
        assert_eq!(changed(&mut agent, change("8")).records.len(), 1);
        agent.permit = limited().permit;
        assert!(changed(&mut agent, change("9")).records.is_empty(), "it may read it, and not subscribe to it");
        agent.boot_said = false;
        assert_eq!(agent.link_up().records.len(), 1, "who we are, and no Boot!");
    }

    #[test]
    fn a_command_needs_the_right_to_run_it() {
        let mut agent = agent();
        let kind = || Kind::Command { input: vec![], output: vec![], longest: 0, sync: false };
        let defs = ["Device.Lamp.Blink()", "Device.Lamp.Burn()"].map(|path| dot1os_sdk::Def::status(path, kind()));
        agent.model.learn(defs.to_vec());
        agent.permit = crate::usp::roles::tests::permit(
            "1 1 Device. r--- r--- r--- r---\n1 2 Device.Lamp.Blink() ---- ---- ---- r-x-",
        );
        let mut operate = |command: &str| {
            agent.record(&ask("self::acs", 7, |w| {
                w.str(1, command).str(2, "mine").bool(3, true);
            }))
        };
        assert_eq!(operate("Device.Lamp.Blink()").runs.len(), 1);
        let out = operate("Device.Lamp.Burn()");
        let failure = fields(dig(&out.records[0], &[7, 2, 2, 2, 7, 1, 4])).unwrap();
        assert!(out.runs.is_empty() && get(&failure, 1) == Some(Value::Fixed32(7006)));
    }

    #[test]
    fn it_asks_whether_the_controller_is_there() {
        let answer = |number: &str| {
            let mut message = Writer::default();
            message.msg(1, |w| {
                w.str(1, number);
            });
            message.msg(2, |w| {
                w.msg(2, |w| {
                    w.msg(8, |_| {});
                });
            });
            let mut record = Writer::default();
            record.str(2, "os::gateway").str(3, "self::acs").msg(7, |w| {
                w.bytes(2, &message.buf);
            });
            record.buf
        };
        let number = |out: &Output| string(&out.records[0], &[7, 2, 1, 1]);
        let mut agent = agent();
        agent.link_up();
        assert!(agent.heard(&Hear::Prove { id: 4 }).records.is_empty(), "the change has not done its harm yet");
        assert_eq!(agent.record(&answer("notify-1")).proved, None, "an answer from before proves nothing");
        let first = number(&agent.time_for_proof(4).unwrap());
        assert!(agent.time_for_proof(3).is_none());
        let late = agent.time_for_proof(4).unwrap();
        assert!(late.hang_up && late.records.is_empty(), "no answer, so the connection is made again");
        agent.link_down();
        assert_eq!(agent.record(&answer(&first)).proved, None);
        let again = agent.link_up();
        let asked = string(again.records.last().unwrap(), &[7, 2, 1, 1]);
        assert_eq!(agent.record(&answer(&asked)).proved, Some(4));
        assert!(agent.time_for_proof(4).is_none(), "that is over");
    }

    #[test]
    fn a_command_is_answered_twice() {
        let mut agent = agent();
        let kind = Kind::Command { input: vec!["Times".into()], output: vec!["Seen".into()], longest: 0, sync: false };
        agent.model.learn(vec![dot1os_sdk::Def::status("Device.Lamp.Blink()", kind)]);
        let row = format!("{SUBSCRIPTIONS}20.");
        for (name, value) in [
            ("ID", "blinks"),
            ("Enable", "true"),
            ("NotifType", "OperationComplete"),
            ("ReferenceList", "Device.Lamp."),
            ("Recipient", "Device.LocalAgent.Controller.1"),
        ] {
            agent.model.values.insert(format!("{row}{name}"), value.into());
        }
        agent.link_up();
        let operate = |command: &str| {
            ask("self::acs", 7, |w| {
                w.str(1, command).str(2, "mine").bool(3, true).entry(4, "Times", "3");
            })
        };
        let out = agent.record(&operate("Device.Lamp.Blink()"));
        assert_eq!(string(&out.records[0], &[7, 2, 2, 2, 7, 1, 2]), "Device.LocalAgent.Request.1");
        let (number, running) = &out.runs[0];
        assert_eq!((*number, running.values["Times"].as_str()), (1, "3"));
        let values = BTreeMap::from([("Seen".to_string(), "yes".to_string())]);
        let run = agent.take_run(1).unwrap();
        let out = agent.ran(&run, &values, None);
        let told = fields(dig(&out.records[0], &[7, 2, 2, 1, 8, 7])).unwrap();
        let text = |number| get(&told, number).unwrap().str();
        assert_eq!((text(1), text(2), text(3)), ("Device.Lamp.", "Blink()", "mine"));
        assert_eq!(map(&fields(get(&told, 4).unwrap().bytes()).unwrap(), 1), [("Seen", "yes")]);
        assert!(agent.take_run(1).is_none(), "once");
        let out = agent.record(&operate("Device.Lamp.Sing()"));
        assert!(out.runs.is_empty());
        let failure = fields(dig(&out.records[0], &[7, 2, 2, 2, 7, 1, 4])).unwrap();
        assert_eq!(get(&failure, 1), Some(Value::Fixed32(7022)));
    }

    #[test]
    fn sync_commands_report_type_one_and_answer_with_operate_resp() {
        let mut agent = agent();
        let sync_kind = Kind::Command { input: vec!["RequestedState".into()], output: vec![], longest: 0, sync: true };
        let async_kind = Kind::Command { input: vec![], output: vec![], longest: 0, sync: false };
        agent.model.learn(vec![
            dot1os_sdk::Def::status("Device.Lamp.Switch()", sync_kind),
            dot1os_sdk::Def::status("Device.Lamp.Blink()", async_kind),
        ]);
        agent.model.values.insert("Device.Lamp.Node.1.Name".into(), "n1".into());
        agent.model.values.insert("Device.Lamp.Node.2.Name".into(), "n2".into());
        let node_sync = Kind::Command { input: vec![], output: vec!["Ok".into()], longest: 0, sync: true };
        agent.model.learn(vec![
            dot1os_sdk::Def::status("Device.Lamp.Node.{i}.Name", Kind::Text { max: 16 }),
            dot1os_sdk::Def::status("Device.Lamp.Node.{i}.Ping()", node_sync),
        ]);
        agent.link_up();

        // GetSupportedDM reports command_type 1 for sync and 2 for async.
        let dm = agent.record(&ask("self::acs", 2, |w| {
            w.str(1, "Device.Lamp.").bool(2, true).bool(3, true).bool(4, true).bool(5, false);
        }));
        let obj = fields(dig(&dm.records[0], &[7, 2, 2, 2, 2, 1, 5])).unwrap();
        let mut types = BTreeMap::new();
        for entry in all(&obj, 4) {
            let f = fields(entry.bytes()).unwrap();
            types.insert(get(&f, 1).unwrap().str().to_string(), get(&f, 4).unwrap().uint());
        }
        assert_eq!(types.get("Switch()"), Some(&1));
        assert_eq!(types.get("Blink()"), Some(&2));

        // Single sync command: no immediate response, then OperateResp with req_output_args (and no OperationComplete).
        let req = ask("self::acs", 7, |w| {
            w.str(1, "Device.Lamp.Switch()").str(2, "k1").bool(3, true).entry(4, "RequestedState", "Active");
        });
        let out = agent.record(&req);
        assert!(out.records.is_empty());
        assert_eq!(out.runs.len(), 1);
        assert!(out.runs[0].1.is_sync());
        let run = agent.take_run(out.runs[0].0).unwrap();
        let done = agent.ran(&run, &BTreeMap::new(), None);
        assert_eq!(done.records.len(), 1);
        let op_res = fields(dig(&done.records[0], &[7, 2, 2, 2, 7, 1])).unwrap();
        assert!(get(&op_res, 3).is_some(), "req_output_args present");
        let body = fields(dig(&done.records[0], &[7, 2, 2])).unwrap();
        assert!(get(&body, 1).is_none(), "no Notify/OperationComplete");

        // Error case returns cmd_failure inside OperateResp.
        let out_err = agent.record(&req);
        let run_err = agent.take_run(out_err.runs[0].0).unwrap();
        let fail = agent.ran(&run_err, &BTreeMap::new(), Some("boom"));
        let failure = fields(dig(&fail.records[0], &[7, 2, 2, 2, 7, 1, 4])).unwrap();
        assert_eq!(get(&failure, 1), Some(Value::Fixed32(7022)));
        assert_eq!(get(&failure, 2).unwrap().str(), "boom");

        // Wildcard sync command aggregates both runs into one OperateResp.
        let multi = ask("self::acs", 7, |w| {
            w.str(1, "Device.Lamp.Node.*.Ping()").str(2, "k2").bool(3, true);
        });
        let out_m = agent.record(&multi);
        assert!(out_m.records.is_empty());
        assert_eq!(out_m.runs.len(), 2);
        let r1 = agent.take_run(out_m.runs[0].0).unwrap();
        let r2 = agent.take_run(out_m.runs[1].0).unwrap();
        let mid = agent.ran(&r1, &BTreeMap::from([("Ok".into(), "1".into())]), None);
        assert!(mid.records.is_empty(), "wait for second matched command");
        let last = agent.ran(&r2, &BTreeMap::from([("Ok".into(), "2".into())]), None);
        assert_eq!(last.records.len(), 1);
        let body = fields(dig(&last.records[0], &[7, 2, 2, 2, 7])).unwrap();
        assert_eq!(all(&body, 1).count(), 2);
        assert!(agent.pending_sync.is_empty());
    }

    #[test]
    fn dynamic_service_proxies_get_set_add_delete_and_rows() {
        let mut agent = agent();
        agent.link_up();
        let defs = vec![
            dot1os_bus::Def::config("Device.X_SVC.Interval", Kind::Uint, ""),
            dot1os_bus::Def::status("Device.X_SVC.Sample!", Kind::Event(vec!["Val".into()])),
            dot1os_bus::Def::config("Device.X_SVC.Item.{i}.Alias", Kind::Text { max: 32 }, "").as_key(),
            dot1os_bus::Def::status("Device.X_SVC.Log.{i}.Msg", Kind::Text { max: 64 }),
        ];
        agent.model.learn_service("Device.X_SVC.".into(), defs, vec!["Device.X_SVC.Item.{i}.".into()]);
        let body = |f: fn(&mut Writer)| {
            let mut w = Writer::default();
            f(&mut w);
            hex_encode(&w.buf)
        };

        // Mixed local + service Get("Device.") dispatches a proxy and merges results.
        let out = agent.record(&ask("self::acs", 1, |w| {
            w.str(1, "Device.");
        }));
        assert!(out.records.is_empty());
        assert_eq!(out.proxies.len(), 1);
        let pid = out.proxies[0].0;
        let out = agent.heard(&Hear::Proxied {
            id: pid,
            msg_type: 2,
            code: 0,
            body: body(|w| {
                w.msg(2, |r| {
                    r.msg(1, |gr| {
                        gr.msg(1, |rpr| {
                            rpr.str(1, "Device.X_SVC.").msg(4, |rp| {
                                rp.str(1, "Device.X_SVC.").entry(2, "Interval", "5");
                            });
                        });
                    });
                });
            }),
        });
        let text = String::from_utf8_lossy(&out.records[0]);
        assert!(text.contains("FriendlyName") && text.contains("Interval"), "{text}");

        // Non-creatable table is refused with 7008 before proxying.
        let out = agent.record(&ask("self::acs", 5, |w| {
            w.msg(2, |w| {
                w.str(1, "Device.X_SVC.Log.");
            });
        }));
        assert!(out.proxies.is_empty());
        let err = fields(dig(&out.records[0], &[7, 2, 2, 3])).unwrap();
        assert_eq!(get(&err, 1), Some(Value::Fixed32(NOT_CREATABLE)));

        // Creatable table proxies Add and returns row + keys.
        let out = agent.record(&ask("self::acs", 5, |w| {
            w.msg(2, |w| {
                w.str(1, "Device.X_SVC.Item.").msg(2, |w| {
                    w.str(1, "Alias").str(2, "one");
                });
            });
        }));
        let pid = out.proxies[0].0;
        let out = agent.heard(&Hear::Proxied {
            id: pid,
            msg_type: 9,
            code: 0,
            body: body(|w| {
                w.msg(2, |r| {
                    r.msg(5, |ar| {
                        ar.msg(1, |cor| {
                            cor.str(1, "Device.X_SVC.Item.").msg(2, |st| {
                                st.msg(2, |ok| {
                                    ok.str(1, "Device.X_SVC.Item.1.").entry(3, "Alias", "one");
                                });
                            });
                        });
                    });
                });
            }),
        });
        assert!(String::from_utf8_lossy(&out.records[0]).contains("Device.X_SVC.Item.1."));

        // Set proxies update and returns updated params.
        let out = agent.record(&set("Device.X_SVC.", "Interval", "2", false));
        let pid = out.proxies[0].0;
        let out = agent.heard(&Hear::Proxied {
            id: pid,
            msg_type: 5,
            code: 0,
            body: body(|w| {
                w.msg(2, |r| {
                    r.msg(4, |sr| {
                        sr.msg(1, |uor| {
                            uor.str(1, "Device.X_SVC.").msg(2, |st| {
                                st.msg(2, |ok| {
                                    ok.msg(1, |uir| {
                                        uir.str(1, "Device.X_SVC.").entry(3, "Interval", "2");
                                    });
                                });
                            });
                        });
                    });
                });
            }),
        });
        assert!(String::from_utf8_lossy(&out.records[0]).contains("Interval"));

        // Delete proxies row removal.
        let out = agent.record(&ask("self::acs", 6, |w| {
            w.str(2, "Device.X_SVC.Item.1.");
        }));
        let pid = out.proxies[0].0;
        let out = agent.heard(&Hear::Proxied {
            id: pid,
            msg_type: 11,
            code: 0,
            body: body(|w| {
                w.msg(2, |r| {
                    r.msg(6, |dr| {
                        dr.msg(1, |dor| {
                            dor.str(1, "Device.X_SVC.Item.1.").msg(2, |st| {
                                st.msg(2, |ok| {
                                    ok.str(1, "Device.X_SVC.Item.1.");
                                });
                            });
                        });
                    });
                });
            }),
        });
        assert!(String::from_utf8_lossy(&out.records[0]).contains("Device.X_SVC.Item.1."));

        // ServiceRows emits ObjectCreation and ObjectDeletion notifications.
        for (k, v) in [
            ("Device.LocalAgent.Subscription.30.ID", "oc"),
            ("Device.LocalAgent.Subscription.30.Enable", "true"),
            ("Device.LocalAgent.Subscription.30.NotifType", "ObjectCreation"),
            ("Device.LocalAgent.Subscription.30.ReferenceList", "Device.X_SVC.Item."),
            ("Device.LocalAgent.Subscription.30.Recipient", "Device.LocalAgent.Controller.1"),
            ("Device.LocalAgent.Subscription.31.ID", "od"),
            ("Device.LocalAgent.Subscription.31.Enable", "true"),
            ("Device.LocalAgent.Subscription.31.NotifType", "ObjectDeletion"),
            ("Device.LocalAgent.Subscription.31.ReferenceList", "Device.X_SVC.Item."),
            ("Device.LocalAgent.Subscription.31.Recipient", "Device.LocalAgent.Controller.1"),
        ] {
            agent.model.values.insert(k.into(), v.into());
        }
        let out = agent.heard(&Hear::ServiceRows {
            created: vec![("Device.X_SVC.Item.2.".into(), [("Alias".into(), "two".into())].into())],
            deleted: vec!["Device.X_SVC.Item.1.".into()],
        });
        assert_eq!(out.records.len(), 2);
    }

    #[test]
    fn validate_command_checks_permissions_parses_ops_and_formats_results() {
        let mut agent = agent();
        agent.model.learn(crate::usp::defs());
        let row = format!("{SUBSCRIPTIONS}21.");
        for (name, value) in [
            ("ID", "val"),
            ("Enable", "true"),
            ("NotifType", "OperationComplete"),
            ("ReferenceList", VALIDATE),
            ("Recipient", "Device.LocalAgent.Controller.1"),
        ] {
            agent.model.values.insert(format!("{row}{name}"), value.into());
        }
        agent.link_up();
        let operate = |agent: &mut Agent, args: &[(&str, &str)]| {
            agent.record(&ask("self::acs", 7, |w| {
                w.str(1, VALIDATE).str(2, "k1").bool(3, true);
                for (k, v) in args {
                    w.entry(4, k, v);
                }
            }))
        };

        // Execute permission is required.
        agent.permit = crate::usp::roles::tests::permit("1 1 Device. r--- r--- r--- r---");
        let denied_out = operate(&mut agent, &[("Operations", "[]")]);
        assert!(denied_out.validations.is_empty());
        let failure = fields(dig(&denied_out.records[0], &[7, 2, 2, 2, 7, 1, 4])).unwrap();
        assert_eq!(get(&failure, 1), Some(Value::Fixed32(7006)));

        // Malformed JSON and unexpected arguments return OperationComplete error.
        agent.permit = Permit::full();
        let bad_json = operate(&mut agent, &[("Operations", "{bad")]);
        assert!(bad_json.validations.is_empty());
        assert_eq!(bad_json.records.len(), 2);
        let err_msg = fields(dig(&bad_json.records[1], &[7, 2, 2, 1, 8, 7, 5])).unwrap();
        assert_eq!(get(&err_msg, 1), Some(Value::Fixed32(7022)));
        let bad_arg = operate(&mut agent, &[("Operations", "[]"), ("Extra", "1")]);
        assert!(bad_arg.validations.is_empty());
        assert_eq!(bad_arg.records.len(), 2);

        // Restricted role allowed to execute Validate() but denied write on target fails locally.
        agent.permit = crate::usp::roles::tests::permit(
            "1 1 Device. r--- r--- r--- r---
             1 2 Device.LocalAgent.X_ISPX-CO_Validate() ---- ---- ---- r-xn",
        );
        let ops_json = r#"[{"Set":{"path":"Device.DeviceInfo.FriendlyName","value":"x"}}]"#;
        let refused = operate(&mut agent, &[("Operations", ops_json)]);
        assert!(refused.validations.is_empty(), "must not forward denied ops to core");
        assert_eq!(refused.records.len(), 2);
        let out_map = map(&fields(dig(&refused.records[1], &[7, 2, 2, 1, 8, 7, 4])).unwrap(), 1);
        assert!(out_map.contains(&("Valid", "false")));
        assert!(out_map.contains(&("Refusals.1.Reason", "permission_denied")));

        // Full role emits validation to core and formats success + refusal responses.
        agent.permit = Permit::full();
        let out = operate(&mut agent, &[("Operations", ops_json)]);
        assert_eq!(out.validations.len(), 1);
        let (vid, _, sent_ops) = &out.validations[0];
        assert_eq!(sent_ops.len(), 1);
        let (run, op_map) = agent.take_validation(*vid).unwrap();
        let ok = agent.validated(&run, &op_map, true, &["device".into()], true, &[]);
        let ok_map = map(&fields(dig(&ok.records[0], &[7, 2, 2, 1, 8, 7, 4])).unwrap(), 1);
        assert!(ok_map.contains(&("Valid", "true")));
        assert!(ok_map.contains(&("Managers", "device")));
        assert!(ok_map.contains(&("ReachabilityTrial", "true")));

        let refs = vec![
            Refusal { op: 0, path: "Device.A".into(), reason: Reason::BadValue, why: String::new() },
            Refusal { op: 0, path: "Device.B".into(), reason: Reason::Refused, why: "no".into() },
        ];
        let bad = agent.validated(&run, &[2], false, &[], false, &refs);
        let bad_map = map(&fields(dig(&bad.records[0], &[7, 2, 2, 1, 8, 7, 4])).unwrap(), 1);
        assert!(bad_map.contains(&("Valid", "false")));
        assert!(bad_map.contains(&("Refusals.1.Op", "2")));
        assert!(bad_map.contains(&("Refusals.1.Reason", "bad_value")));
        assert!(bad_map.contains(&("Refusals.2.Why", "no")));
    }

    #[test]
    fn replay_command_parses_inputs_and_filters_by_prefix_and_notify_role() {
        let mut agent = agent();
        agent.model.learn(crate::usp::defs());
        let row = format!("{SUBSCRIPTIONS}22.");
        for (name, value) in [
            ("ID", "rep"),
            ("Enable", "true"),
            ("NotifType", "OperationComplete"),
            ("ReferenceList", REPLAY_EVENTS),
            ("Recipient", "Device.LocalAgent.Controller.1"),
        ] {
            agent.model.values.insert(format!("{row}{name}"), value.into());
        }
        agent.link_up();
        let operate = |agent: &mut Agent, args: &[(&str, &str)]| {
            agent.record(&ask("self::acs", 7, |w| {
                w.str(1, REPLAY_EVENTS).str(2, "r1").bool(3, true);
                for (k, v) in args {
                    w.entry(4, k, v);
                }
            }))
        };

        // Execute permission is required.
        agent.permit = crate::usp::roles::tests::permit("1 1 Device. r--- r--- r--- r---");
        let denied_out = operate(&mut agent, &[]);
        assert!(denied_out.replays.is_empty());
        let failure = fields(dig(&denied_out.records[0], &[7, 2, 2, 2, 7, 1, 4])).unwrap();
        assert_eq!(get(&failure, 1), Some(Value::Fixed32(7006)));

        // Invalid timestamps, reversed window, and unknown arguments fail with OperationComplete error.
        agent.permit = Permit::full();
        for args in [
            vec![("Extra", "1")],
            vec![("Since", "not-a-time")],
            vec![("Until", "2024-02-30T00:00:00Z")],
            vec![("Since", "2026-01-02T00:00:00Z"), ("Until", "2026-01-01T00:00:00Z")],
        ] {
            let bad = operate(&mut agent, &args);
            assert!(bad.replays.is_empty(), "{args:?}");
            assert_eq!(bad.records.len(), 2, "{args:?}");
            let err_msg = fields(dig(&bad.records[1], &[7, 2, 2, 1, 8, 7, 5])).unwrap();
            assert_eq!(get(&err_msg, 1), Some(Value::Fixed32(7022)), "{args:?}");
        }

        // Valid replay queues a request and filters returned events by prefix and Notify permission.
        let out = operate(
            &mut agent,
            &[
                ("Since", "2026-01-01T00:00:00Z"),
                ("Until", "2026-12-31T23:59:59Z"),
                ("ReferenceList", "Device.PPP., Device.WiFi."),
            ],
        );
        assert_eq!(out.replays.len(), 1);
        let (rid, _, since, until) = &out.replays[0];
        assert_eq!(*since, Some(1_767_225_600));
        assert_eq!(*until, Some(1_798_761_599));
        let (run, refs) = agent.take_replay(*rid).unwrap();

        let events = vec![
            ReplayedEvent {
                seq: 1,
                first_time: 1_767_225_610,
                last_time: 1_767_225_620,
                count: 2,
                path: "Device.PPP.X_ISPX-CO_Fault!".into(),
                values: [("Reason".into(), "timeout".into())].into(),
            },
            ReplayedEvent {
                seq: 2,
                first_time: 1_767_225_630,
                last_time: 1_767_225_630,
                count: 1,
                path: "Device.WiFi.X_ISPX-CO_Fault!".into(),
                values: BTreeMap::new(),
            },
            ReplayedEvent {
                seq: 3,
                first_time: 1_767_225_640,
                last_time: 1_767_225_640,
                count: 1,
                path: "Device.DNS.X_ISPX-CO_Fault!".into(),
                values: BTreeMap::new(),
            },
        ];

        // Allow Notify only on Device.PPP. (not Device.WiFi.).
        agent.permit = crate::usp::roles::tests::permit(
            "1 1 Device. r--- r--- r--- r---
             1 2 Device.LocalAgent.X_ISPX-CO_ReplayEvents() ---- ---- ---- r-xn
             1 3 Device.PPP. ---- ---- ---- ---n",
        );
        let filtered = agent.replayed(&run, &refs, 1_767_225_600, &events);
        let out_map = map(&fields(dig(&filtered.records[0], &[7, 2, 2, 1, 8, 7, 4])).unwrap(), 1);
        assert!(out_map.contains(&("BufferStart", "2026-01-01T00:00:00Z")));
        assert!(out_map.contains(&("EventCount", "1")));
        assert!(out_map.contains(&("Truncated", "false")));
        let json = out_map.iter().find(|(k, _)| *k == "Events").unwrap().1;
        assert!(json.contains("Device.PPP.X_ISPX-CO_Fault!"), "{json}");
        assert!(!json.contains("Device.WiFi."), "{json}");
        assert!(!json.contains("Device.DNS."), "{json}");
    }

    #[test]
    fn scoped_subscriptions_hide_and_protect_other_controllers() {
        let mut a = Agent::new("os::gateway".into(), "self::acs".into(), "Device.LocalAgent.Controller.2.".into());
        a.model = crate::usp::model::tests::model();
        a.scope_subscriptions = true;
        a.permit = crate::usp::roles::tests::permit("1 1 Device.LocalAgent.Subscription. rwxn rwxn rwxn rwxn");
        // Add ISP row (Subscription.1.) and own row (Subscription.2.).
        a.model.update(&BTreeMap::from([
            (format!("{SUBSCRIPTIONS}1.ID"), Some("isp-boot".into())),
            (format!("{SUBSCRIPTIONS}1.Recipient"), Some("Device.LocalAgent.Controller.1".into())),
            (format!("{SUBSCRIPTIONS}2.ID"), Some("app-sub".into())),
            (format!("{SUBSCRIPTIONS}2.Recipient"), Some("Device.LocalAgent.Controller.2".into())),
        ]));

        // Get and GetInstances expose only Subscription.2.
        let g = a.record(&ask("self::acs", 1, |w| {
            w.str(1, SUBSCRIPTIONS);
        }));
        let g_txt = String::from_utf8_lossy(&g.records[0]);
        assert!(g_txt.contains("app-sub"), "{g_txt}");
        assert!(!g_txt.contains("isp-boot"), "{g_txt}");

        let gi = a.record(&ask("self::acs", 3, |w| {
            w.str(1, SUBSCRIPTIONS).bool(2, false);
        }));
        let gi_txt = String::from_utf8_lossy(&gi.records[0]);
        assert!(gi_txt.contains(&format!("{SUBSCRIPTIONS}2.")), "{gi_txt}");
        assert!(!gi_txt.contains(&format!("{SUBSCRIPTIONS}1.")), "{gi_txt}");

        // Set and Delete on ISP row Subscription.1. are denied (7006).
        let s_err = a.record(&set(&format!("{SUBSCRIPTIONS}1."), "ID", "hijack", false));
        assert_eq!(get(&fields(dig(&s_err.records[0], &[7, 2, 2, 3])).unwrap(), 1), Some(Value::Fixed32(DENIED)));
        let d_err = a.record(&ask("self::acs", 6, |w| {
            w.bool(1, false).str(2, &format!("{SUBSCRIPTIONS}1."));
        }));
        assert_eq!(get(&fields(dig(&d_err.records[0], &[7, 2, 2, 3])).unwrap(), 1), Some(Value::Fixed32(DENIED)));

        // Changing own row Recipient to another controller is denied (7006).
        let sr_err =
            a.record(&set(&format!("{SUBSCRIPTIONS}2."), "Recipient", "Device.LocalAgent.Controller.1", false));
        assert_eq!(get(&fields(dig(&sr_err.records[0], &[7, 2, 2, 3])).unwrap(), 1), Some(Value::Fixed32(DENIED)));

        // Add with another controller's Recipient is denied (7006).
        let add_for = |recipient: Option<&str>| {
            ask("self::acs", 5, |w| {
                w.bool(1, false).msg(2, |w| {
                    w.str(1, SUBSCRIPTIONS).msg(2, |w| {
                        w.str(1, "ID").str(2, "mine").bool(3, true);
                    });
                    if let Some(r) = recipient {
                        w.msg(2, |w| {
                            w.str(1, "Recipient").str(2, r).bool(3, true);
                        });
                    }
                });
            })
        };
        let a_err = a.record(&add_for(Some("Device.LocalAgent.Controller.1")));
        assert_eq!(get(&fields(dig(&a_err.records[0], &[7, 2, 2, 3])).unwrap(), 1), Some(Value::Fixed32(DENIED)));

        // Add without Recipient succeeds and forces Recipient to Controller.2.
        let a_ok = a.record(&add_for(None));
        assert_eq!(a_ok.commits.len(), 1);
        let [Op::Add { values, .. }] = a_ok.commits[0].1.as_slice() else { panic!("expected Add") };
        assert_eq!(values.get("Recipient").map(String::as_str), Some("Device.LocalAgent.Controller.2"));
    }

    #[test]
    fn any_bytes_are_safe_to_read() {
        let mut agent = agent();
        crate::usp::noise(50_000, |bytes| {
            agent.record(bytes);
        });
        // Real requests with a few bytes changed reach further in.
        for request in [
            set("Device.LocalAgent.Subscription.[ID==\"up\"].", "ID", "x", true),
            ask("self::acs", 2, |w| {
                w.str(1, "Device.LocalAgent.").bool(2, true).bool(5, true);
            }),
        ] {
            crate::usp::noise(50_000, |bytes| {
                let mut damaged = request.clone();
                for pair in bytes.as_chunks::<2>().0.iter().take(3) {
                    let at = usize::from(pair[0]) % damaged.len();
                    damaged[at] = pair[1];
                }
                agent.record(&damaged);
            });
        }
    }
}

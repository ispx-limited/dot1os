//! The core: starts the managers, carries the bus, and holds the state.
//!
//! One loop owns everything and never waits, for a manager or for the disk. Each
//! connection has a thread that reads and a thread that writes, and one more
//! thread saves. A manager that stops reading
//! fills its queue and is restarted, and nobody else notices.

mod log;
mod replay;
mod store;

use dot1os_bus::{Def, Gather, Hear, Kind, Layer, Op, Reason, Refusal, Say, receive, rows, send, template, under};
use dot1os_flash::Part;
use dot1os_flash::ubi::Ubi;
use log::Log;
use rustix::thread::{
    CapabilitiesSecureBits, CapabilitySet, CapabilitySets, capabilities, clear_ambient_capability_set,
    configure_capability_in_ambient_set, set_capabilities, set_capabilities_secure_bits,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, BufRead, BufReader};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Sender, SyncSender, channel, sync_channel};
use std::thread;
use std::time::{Duration, Instant};
use store::{Changes, Prepared, Store, op_for_path, save};
pub use store::{FirstRow, counts};

const QUEUE: usize = 256;
const LONGEST_PAUSE: Duration = Duration::from_secs(5);
/// A manager that ran this long was working, so its next restart is at once.
const SETTLED: Duration = Duration::from_secs(30);

/// How long the owner of a parameter has to say whether a change is right.
const ANSWER: Duration = Duration::from_secs(2);

/// How long a command may take, and how many may be on their way. One that fetches something
/// can ask for more, and gets an hour at most, so that it does not keep its place for ever.
const LONGEST_COMMAND: Duration = Duration::from_secs(300);
const LONGEST_ASKED: u32 = 3600;
const COMMANDS: usize = 16;

/// How long a dynamic service proxy may wait, and how many may be in flight.
const RESET_SUBSCRIBER: &str = "Device.X_ISPX-CO_ResetSubscriberSettings()";
const FACTORY_RESET: &str = "Device.FactoryReset()";
/// Delay before rebooting on factory reset so the USP OperateResp is delivered.
const GOODBYE: Duration = Duration::from_secs(3);
const PROXY_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_PROXIES: usize = 64;
const ERR_BUSY: u32 = 7003;
const ERR_INVALID_PATH: u32 = 7026;

/// The longest time between two tries, while the controller is reached with neither the old
/// configuration nor the new one.
const LONGEST_TRY: Duration = Duration::from_secs(600);

/// Something that only root may do, for a manager that is not root.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Right {
    /// Change ports, addresses, routes and the firewall.
    Network,
    /// Send and read packets as they are.
    Packets,
    /// Set the clock.
    Clock,
}

/// What of a manager may be the way to the controller.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Link {
    All(bool),
    Under(Vec<String>),
}

impl Default for Link {
    fn default() -> Link {
        Link::All(false)
    }
}

/// A manager and what it is granted, as its file says (decision 0024).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manager {
    pub name: String,
    /// What to start, with the name as its argument. Ours are all in one program.
    #[serde(default)]
    pub program: Option<PathBuf>,
    /// The setting that has to be there for it to run, or `NAME=value`.
    #[serde(default)]
    pub when: Option<String>,
    /// It may answer for parameters under these. No two managers may share one. Of a
    /// table that is only status it may own single rows, `Device.A.2.`.
    #[serde(default)]
    pub owns: Vec<String>,
    /// Fields that it adds to what another one owns, such as `Device.A.{i}.X_02D105_`.
    #[serde(default)]
    pub extends: Vec<String>,
    /// It may see values under these.
    #[serde(default)]
    pub reads: Vec<String>,
    /// Secret paths this manager is explicitly allowed to read (deny by default).
    #[serde(default)]
    pub reads_secrets: Vec<String>,
    /// Stopped while `Device.WiFi.DataElements.Network.X_ISPX-CO_Role` is `Agent`.
    #[serde(default)]
    pub agent_off: bool,
    #[serde(default)]
    pub commits: bool,
    /// It may register and serve dynamic USP Service subtrees (decision 0039).
    #[serde(default)]
    pub services: bool,
    /// What it owns may be the way to the controller, all of it or what is under these. A change to it that cuts the
    /// gateway off is undone.
    #[serde(default)]
    pub link: Link,
    /// It is asked before a change to what it owns is accepted.
    #[serde(default)]
    pub checks: bool,
    /// It receives scrubbed log lines emitted by core, managers and apps.
    #[serde(default)]
    pub logs: bool,
    /// The user it runs as, when the core is root.
    #[serde(default)]
    pub user: Option<u32>,
    /// What it may do beside what its user may.
    #[serde(default)]
    pub rights: Vec<Right>,
    /// It stays root. One of these two has to be said.
    #[serde(default)]
    pub root: bool,
    /// The settings that it is given. Nothing else of the environment is passed on.
    #[serde(default)]
    pub settings: Vec<String>,
    #[serde(skip)]
    pub environment: Vec<(String, String)>,
}

impl Manager {
    /// Reads the file of a manager. The text says what is wrong with it.
    pub fn read(text: &str) -> Result<Manager, String> {
        let manager = serde_json::from_str::<Manager>(text).map_err(|error| error.to_string())?;
        let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        if manager.name.is_empty() || !manager.name.bytes().all(plain) {
            return Err("the name must be small letters, digits and hyphens".into());
        }
        if manager.root == manager.user.is_some_and(|user| user != 0) {
            return Err("it must say either a user or root".into());
        }
        if manager.root && !manager.rights.is_empty() {
            return Err("root has every right already".into());
        }
        if manager
            .owns
            .iter()
            .chain(&manager.reads)
            .chain(&manager.reads_secrets)
            .any(|path| path.is_empty() || path.contains('{'))
        {
            return Err("what it owns and reads must be real paths".into());
        }
        // Only what a maker may add by the rules of TR-181, with a name that is long enough
        // to be somebody's.
        let added =
            |path: &String| path.rsplit('.').next().is_some_and(|name| name.starts_with("X_") && name.len() > 4);
        if !manager.extends.iter().all(added) {
            return Err("fields that it adds must begin with X_ and the maker's number".into());
        }
        Ok(manager)
    }

    fn may_own(&self, def: &Def) -> bool {
        // Rows of configuration come and go, so nobody can be given one of them.
        let row = |prefix| !def.writable && under(&def.path, &template(prefix));
        self.owns.iter().any(|prefix| under(&def.path, prefix) || row(prefix)) || self.adds(&def.path)
    }

    /// Whether it adds this field, by its path in the data model.
    fn adds(&self, path: &str) -> bool {
        self.extends.iter().any(|added| path.starts_with(added.as_str()))
    }

    fn is_link(&self, path: &str) -> bool {
        let named = match &self.link {
            Link::All(all) => *all,
            Link::Under(paths) => paths.iter().any(|prefix| under(path, prefix)),
        };
        named && self.may_publish(path)
    }

    fn may_publish(&self, path: &str) -> bool {
        self.owns.iter().any(|prefix| under(path, prefix)) || self.adds(&template(path))
    }

    fn may_read_secret(&self, path: &str) -> bool {
        self.may_publish(path) || self.reads_secrets.iter().any(|prefix| under(path, prefix))
    }
}

/// Leaves out each manager that wants what an earlier one has. A gateway starts without a
/// manager whose file is wrong, because one that does not start is worse.
fn that_fit(managers: Vec<Manager>) -> Vec<Manager> {
    let share = |a: &Manager, b: &Manager| {
        let owns = a.owns.iter().any(|one| b.owns.iter().any(|two| under(one, two) || under(two, one)));
        let adds = |one: &String, two: &String| one.starts_with(two.as_str()) || two.starts_with(one.as_str());
        a.name == b.name || owns || a.extends.iter().any(|one| b.extends.iter().any(|two| adds(one, two)))
    };
    let mut fit = Vec::<Manager>::new();
    for manager in managers {
        match fit.iter().find(|other| share(other, &manager)) {
            Some(other) => eprintln!("core: {} is left out, {} has what it wants", manager.name, other.name),
            None => fit.push(manager),
        }
    }
    fit
}

/// Maximum configuration size stored in a UBI volume, matching the raw flash log ceiling.
const MAX_UBI_STATE: usize = 4 * 1024 * 1024;

/// Splits `<mtd-partition>:<volume>` from a `ubi:` state spec.
fn parse_ubi_state(spec: &str) -> io::Result<(&str, &str)> {
    let (part, volume) = spec
        .split_once(':')
        .filter(|(part, volume)| !part.is_empty() && !volume.is_empty() && !volume.contains(':'))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid UBI state spec '{spec}': expected ubi:<partition>:<volume>"),
            )
        })?;
    Ok((part, volume))
}

/// Where the configuration is kept.
enum Keep {
    Folder(PathBuf),
    Flash(Box<Log<Part>>),
    Ubi { ubi: Box<Ubi>, volume: String },
}

impl Keep {
    /// `state` is a folder, `flash:<part>`, or `ubi:<part>:<volume>`.
    fn open(state: &str) -> io::Result<(Keep, Store)> {
        if let Some(spec) = state.strip_prefix("ubi:") {
            let (part, volume) = parse_ubi_state(spec)?;
            // Never call open_or_format_mtd here: the partition may hold kernel and rootfs.
            let ubi = Ubi::open_mtd(part)?;
            let _ = ubi.remove(&format!("~{volume}"));
            let _ = ubi.remove(&format!("!{volume}"));
            let saved = ubi.read_volume(volume, MAX_UBI_STATE)?;
            return Ok((Keep::Ubi { ubi: Box::new(ubi), volume: volume.into() }, Store::read(saved.as_deref())));
        }
        let Some(part) = state.strip_prefix("flash:") else {
            return Ok((Keep::Folder(state.into()), Store::open(Path::new(state))?));
        };
        let (log, saved) = Log::open(Part::open(part)?)?;
        Ok((Keep::Flash(Box::new(log)), Store::read(saved.as_deref())))
    }

    fn save(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Keep::Folder(folder) => save(folder, bytes),
            Keep::Flash(log) => log.save(bytes),
            Keep::Ubi { ubi, volume } => {
                if bytes.len() > MAX_UBI_STATE {
                    return Err(io::Error::other("the configuration is too large to save"));
                }
                ubi.write_atomic(volume, bytes)
            }
        }
    }
}

enum Event {
    Start(usize),
    Said(usize, Say),
    Gone(usize),
    Saved(bool),
    /// The owners had long enough to answer this check.
    Late(u64),
    /// This command took too long.
    Endless(u64),
    /// The controller had long enough to answer since this change.
    Unproven(u64),
    /// A dynamic service proxy waited too long for an answer.
    ProxyTimeout(u64),
    /// A log line emitted by core, a manager, or an app.
    Log {
        source: String,
        time: u64,
        line: String,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum AskedKind {
    #[default]
    Commit,
    Validate,
    ResetSubscriber,
    FactoryReset,
}

/// A commit, validation, or reset command that somebody asked for.
struct Asked {
    by: usize,
    id: u64,
    ops: Vec<Op>,
    owner: Option<String>,
    layer: Layer,
    kind: AskedKind,
    no_trial: bool,
}

/// What is on its way to the disk.
#[derive(Default)]
struct Saving {
    /// The manager that asked for it and its number for it. It may have died
    /// since, and rows that a new gateway starts with were asked for by nobody.
    asker: Option<(usize, u64)>,
    made: Option<Prepared>,
    owner: Option<String>,
    bytes: u64,
    kind: AskedKind,
}

/// A commit or dry-run validation that its owners are asked about.
struct Checking {
    number: u64,
    asker: (usize, u64),
    /// `Some` for a real commit or subscriber reset, `None` for a dry-run validation.
    made: Option<Prepared>,
    ops: Vec<Op>,
    waiting: BTreeSet<usize>,
    owner: Option<String>,
    kind: AskedKind,
    managers: Vec<String>,
    reachability_trial: bool,
    refusals: Vec<Refusal>,
}

/// A change that may have cut the gateway off, until the controller answers.
struct Trial {
    number: u64,
    /// The manager that speaks with the external controller (never an app).
    by: usize,
    /// The manager that made the change, so it also hears when undone.
    maker: usize,
    /// How long the controller has.
    time: Duration,
    paths: Vec<String>,
}

/// A command on its way.
struct Doing {
    number: u64,
    owner: usize,
    /// Who asked, and their number for it.
    asker: (usize, u64),
    path: String,
}

/// A live USP Service subtree registered by a manager (never persisted).
struct DynamicService {
    owner: usize,
    defs: Vec<Def>,
    creatable: Vec<String>,
}

/// A proxied live USP operation waiting for a dynamic service owner to reply.
struct Proxying {
    number: u64,
    owner: usize,
    prefix: String,
    asker: (usize, u64),
}

struct Running {
    stream: UnixStream,
    queue: SyncSender<Hear>,
    watches: Vec<String>,
}

struct Core {
    program: PathBuf,
    managers: Vec<Manager>,
    running: BTreeMap<usize, Running>,
    started: Vec<Option<Instant>>,
    failures: Vec<u32>,
    store: Store,
    events: Sender<Event>,
    asked: VecDeque<Asked>,
    checking: Option<Checking>,
    checks: u64,
    /// By a number of our own.
    doing: Vec<Doing>,
    commands: u64,
    trial: Option<Trial>,
    trials: u64,
    /// How long the controller has to answer after a change that may cut the gateway off.
    undo: Duration,
    /// Whether the rows of the model are still to come.
    first: bool,
    saving: Option<Saving>,
    disk: Sender<Vec<u8>>,
    /// The rows that everybody knows of.
    rows: BTreeSet<String>,
    /// Live dynamic USP Service subtrees, keyed by registered prefix.
    services: BTreeMap<String, DynamicService>,
    /// In-flight proxied requests to dynamic services.
    proxying: Vec<Proxying>,
    proxies: u64,
    /// Non-trivial secret values seen in config or defaults, scrubbed from log lines.
    secrets: BTreeSet<String>,
    /// Log lines buffered until a manager with `logs: true` sends `Say::Own`.
    early_logs: VecDeque<(String, u64, String)>,
    /// Bounded in-memory ring of recent typed events for replay queries.
    replay: replay::EventRing,
    /// Managers intentionally paused because the mesh role is `Agent`.
    agent_stopped: BTreeSet<usize>,
}

const MESH_ROLE_PATH: &str = "Device.WiFi.DataElements.Network.X_ISPX-CO_Role";

/// Runs until the process is stopped. `program` is started once for each
/// manager, with the manager's name as its only argument. `built` is when this system was made, on a machine whose
/// clock is ours to set.
pub fn run(
    program: PathBuf,
    state: &str,
    managers: Vec<Manager>,
    first: Vec<FirstRow>,
    undo: Duration,
    built: Option<Duration>,
) -> io::Result<()> {
    let managers = that_fit(managers);
    let (events, inbox) = channel();
    let count = managers.len();
    let (disk, work) = channel::<Vec<u8>>();
    let (mut keep, mut store) = Keep::open(state)?;
    if let Some(built) = built {
        begin_the_clock(built.max(store.last_commit()));
    }
    let has_model = !first.is_empty();
    store.model(first);
    let saved = events.clone();
    thread::spawn(move || {
        for bytes in work {
            let result = keep.save(&bytes);
            if let Err(error) = &result {
                let line = format!("core: cannot save the configuration: {error}");
                eprintln!("{line}");
                let _ = saved.send(Event::Log { source: "core".into(), time: dot1os_clock::read().as_secs(), line });
            }
            if saved.send(Event::Saved(result.is_ok())).is_err() {
                return;
            }
        }
    });
    let mut core = Core {
        program,
        store,
        running: BTreeMap::new(),
        started: vec![None; count],
        failures: vec![0; count],
        managers,
        events,
        asked: VecDeque::new(),
        checking: None,
        checks: 0,
        doing: Vec::new(),
        commands: 0,
        trial: None,
        trials: 0,
        undo,
        first: has_model,
        saving: None,
        disk,
        rows: BTreeSet::new(),
        services: BTreeMap::new(),
        proxying: Vec::new(),
        proxies: 0,
        secrets: BTreeSet::new(),
        early_logs: VecDeque::new(),
        replay: replay::EventRing::new(dot1os_clock::read().as_secs()),
        agent_stopped: BTreeSet::new(),
    };
    let agent_mode = core.is_agent_mode();
    for index in 0..count {
        if agent_mode && core.managers[index].agent_off {
            core.agent_stopped.insert(index);
            continue;
        }
        core.start(index);
    }
    while let Ok(event) = inbox.recv() {
        core.handle(event);
    }
    Ok(())
}

fn app_flash_budget_exceeded(store: &Store, owner: Option<&str>) -> bool {
    let Some(euid) = owner.and_then(|o| o.strip_prefix("app:")) else { return false };
    let vals = store.values(&["Device.SoftwareModules.ExecutionUnit.".into()]);
    vals.iter().any(|(k, v)| {
        k.ends_with(".EUID")
            && v.as_deref() == Some(euid)
            && k.strip_suffix("EUID").is_some_and(|row| {
                vals.get(&format!("{row}X_ISPX-CO_FlashBudgetExceeded")).and_then(|b| b.as_deref()) == Some("true")
            })
    })
}

/// Returns true when `path` belongs solely to an app's own `app::` USP Controller row.
fn is_app_controller_path(path: &str, old: &Changes, changes: &Changes) -> bool {
    const PREFIX: &str = "Device.LocalAgent.Controller.";
    let Some(rest) = path.strip_prefix(PREFIX) else { return false };
    let Some((num, _)) = rest.split_once('.') else { return false };
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let ep_key = format!("{PREFIX}{num}.EndpointID");
    let old_ep = old.get(&ep_key).and_then(|v| v.as_deref());
    let new_ep = changes.get(&ep_key);
    match old_ep {
        None => matches!(new_ep, Some(Some(e)) if e.starts_with("app::")),
        Some(old_e) if old_e.starts_with("app::") => match new_ep {
            None => true,
            Some(Some(e)) => e.starts_with("app::"),
            Some(None) => true,
        },
        Some(_) => false,
    }
}

fn may_cut_off(managers: &[Manager], old_controllers: &Changes, changes: &Changes) -> bool {
    changes.keys().any(|path| {
        !is_app_controller_path(path, old_controllers, changes) && managers.iter().any(|manager| manager.is_link(path))
    })
}

impl Core {
    fn handle(&mut self, event: Event) {
        match event {
            Event::Start(index) => self.start(index),
            Event::Said(index, say) => self.said(index, say),
            Event::Gone(index) => self.gone(index),
            Event::Saved(ok) => self.saved(ok),
            Event::Unproven(number) => self.unproven(number),
            Event::Endless(number) => self.done(number, BTreeMap::new(), Some("it took too long".into())),
            Event::ProxyTimeout(number) => {
                self.finish_proxy(number, 0, ERR_BUSY, "service timed out".into());
            }
            Event::Late(number) => {
                let late_dry_run = self.checking.as_ref().is_some_and(|c| c.number == number && c.made.is_none());
                if late_dry_run {
                    if let Some(checking) = self.checking.as_mut() {
                        let waiting: Vec<usize> = std::mem::take(&mut checking.waiting).into_iter().collect();
                        for idx in waiting {
                            checking.refusals.push(Refusal {
                                op: 0,
                                path: String::new(),
                                reason: Reason::NoAnswer,
                                why: format!("{} did not answer in time", self.managers[idx].name),
                            });
                        }
                    }
                    self.checked();
                } else if self.checking.as_ref().is_some_and(|checking| checking.number == number) {
                    self.refuse(Refusal { op: 0, path: String::new(), reason: Reason::NoAnswer, why: String::new() });
                }
            }
            Event::Log { source, time, line } => self.record_log(source, time, line),
        }
        self.save_next();
    }

    fn log_core(&mut self, line: String) {
        eprintln!("{line}");
        self.record_log("core".into(), dot1os_clock::read().as_secs(), line);
    }

    fn record_secrets(&mut self, changes: &Changes) {
        for (path, value) in changes {
            if let Some(val) = value
                && self.store.is_secret(path)
                && val.len() >= 4
            {
                self.secrets.insert(val.clone());
            }
        }
    }

    fn scrub(&self, text: &str) -> String {
        let mut out = text.to_string();
        for secret in &self.secrets {
            if !secret.is_empty() && out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), "[redacted]");
            }
        }
        out
    }

    fn record_log(&mut self, source: String, time: u64, line: String) {
        let line = self.scrub(&line);
        let consumers: Vec<usize> = self.running.keys().copied().filter(|i| self.managers[*i].logs).collect();
        if consumers.is_empty() {
            if self.early_logs.len() >= 128 {
                self.early_logs.pop_front();
            }
            self.early_logs.push_back((source, time, line));
            return;
        }
        for i in consumers {
            self.tell(i, Hear::Log { source: source.clone(), time, line: line.clone() });
        }
    }

    /// Sends the next thing to the disk, if it is free. A commit goes past its owners first.
    fn save_next(&mut self) {
        while self.saving.is_none() && self.checking.is_none() {
            if let Some(asked) = self.asked.pop_front() {
                if asked.kind == AskedKind::Validate {
                    match self.store.validate(&asked.ops, asked.layer) {
                        Ok(changes) => {
                            let old_controllers = self.store.values(&["Device.LocalAgent.Controller.".into()]);
                            let reachability_trial = may_cut_off(&self.managers, &old_controllers, &changes);
                            let mut owners: Vec<String> = self
                                .managers
                                .iter()
                                .filter(|m| changes.keys().any(|p| m.may_publish(p)))
                                .map(|m| m.name.clone())
                                .collect();
                            owners.sort();
                            owners.dedup();
                            self.check(
                                (asked.by, asked.id),
                                None,
                                asked.ops,
                                &changes,
                                None,
                                AskedKind::Validate,
                                owners,
                                reachability_trial,
                            );
                        }
                        Err(refusals) => {
                            self.tell(
                                asked.by,
                                Hear::Validated {
                                    id: asked.id,
                                    valid: false,
                                    managers: Vec::new(),
                                    reachability_trial: false,
                                    refusals,
                                },
                            );
                        }
                    }
                    continue;
                }
                if asked.kind == AskedKind::FactoryReset {
                    let bytes = Store::factory_reset_bytes();
                    let byte_len = bytes.len() as u64;
                    self.saving = Some(Saving {
                        asker: Some((asked.by, asked.id)),
                        made: None,
                        owner: None,
                        bytes: byte_len,
                        kind: AskedKind::FactoryReset,
                    });
                    let _ = self.disk.send(bytes);
                    continue;
                }
                // Only an external controller (or the sole commit manager in tests without `usp`) proves a rollback.
                let has_usp = self.managers.iter().any(|m| m.name == "usp");
                if asked.kind == AskedKind::Commit
                    && self.store.is_back()
                    && (!has_usp || self.managers[asked.by].name == "usp")
                {
                    self.proved();
                }
                let old_controllers = self.store.values(&["Device.LocalAgent.Controller.".into()]);
                if asked.no_trial && self.store.on_trial() {
                    self.proved();
                }
                let managers = &self.managers;
                if app_flash_budget_exceeded(&self.store, asked.owner.as_deref()) {
                    let refusal = Refusal {
                        op: 0,
                        path: String::new(),
                        reason: Reason::TooMany,
                        why: "daily flash write budget exceeded".into(),
                    };
                    self.tell(asked.by, Hear::Committed { id: asked.id, result: Err(refusal) });
                    continue;
                }
                match self.store.prepare(
                    &managers[asked.by].name,
                    asked.ops,
                    |changes| !asked.no_trial && may_cut_off(managers, &old_controllers, changes),
                    asked.owner.as_deref(),
                    asked.layer,
                ) {
                    Ok(made) => {
                        let changes = made.changes.clone();
                        self.check(
                            (asked.by, asked.id),
                            Some(made),
                            Vec::new(),
                            &changes,
                            asked.owner,
                            asked.kind,
                            Vec::new(),
                            false,
                        );
                    }
                    Err(refusal) => {
                        if asked.kind == AskedKind::ResetSubscriber {
                            let why = if refusal.why.is_empty() {
                                format!("{}: {}", refusal.path, refusal.reason.as_str())
                            } else {
                                refusal.why
                            };
                            self.tell(asked.by, Hear::Ran { id: asked.id, values: BTreeMap::new(), wrong: Some(why) });
                        } else {
                            self.tell(asked.by, Hear::Committed { id: asked.id, result: Err(refusal) });
                        }
                    }
                }
            } else if let Some(bytes) = self.store.unsaved() {
                self.saving = Some(Saving::default());
                let _ = self.disk.send(bytes);
            } else {
                return;
            }
        }
    }

    /// Asks each owner that wants to be asked about its part of a commit or dry-run validation.
    #[allow(clippy::too_many_arguments)]
    fn check(
        &mut self,
        asker: (usize, u64),
        made: Option<Prepared>,
        ops: Vec<Op>,
        changes: &Changes,
        owner: Option<String>,
        kind: AskedKind,
        managers: Vec<String>,
        reachability_trial: bool,
    ) {
        self.checks += 1;
        let number = self.checks;
        let mut waiting = BTreeSet::new();
        for index in 0..self.managers.len() {
            let manager = &self.managers[index];
            if !manager.checks || index == asker.0 {
                continue;
            }
            let values = changes.iter().filter(|(path, _)| manager.may_publish(path));
            let values = values.map(|(path, value)| (path.clone(), value.clone())).gather::<Changes>();
            if !values.is_empty() {
                waiting.insert(index);
                self.tell(index, Hear::Check { id: number, values });
            }
        }
        let asked = !waiting.is_empty();
        self.checking = Some(Checking {
            number,
            asker,
            made,
            ops,
            waiting,
            owner,
            kind,
            managers,
            reachability_trial,
            refusals: Vec::new(),
        });
        if asked {
            let events = self.events.clone();
            thread::spawn(move || {
                thread::sleep(ANSWER);
                let _ = events.send(Event::Late(number));
            });
        }
        self.checked();
    }

    /// Saves the commit or returns dry-run validation once every owner has answered.
    fn checked(&mut self) {
        if let Some(checking) = self.checking.take_if(|checking| checking.waiting.is_empty()) {
            let Some(mut made) = checking.made else {
                let valid = checking.refusals.is_empty();
                let (by, id) = checking.asker;
                self.tell(
                    by,
                    Hear::Validated {
                        id,
                        valid,
                        managers: if valid { checking.managers } else { Vec::new() },
                        reachability_trial: valid && checking.reachability_trial,
                        refusals: checking.refusals,
                    },
                );
                return;
            };
            let bytes = std::mem::take(&mut made.bytes);
            let byte_len = bytes.len() as u64;
            self.saving = Some(Saving {
                asker: Some(checking.asker),
                made: Some(made),
                owner: checking.owner,
                bytes: byte_len,
                kind: checking.kind,
            });
            let _ = self.disk.send(bytes);
        }
    }

    fn refuse(&mut self, refusal: Refusal) {
        if let Some(checking) = self.checking.take() {
            if checking.made.is_some() {
                self.store.settle(false);
            }
            let (by, id) = checking.asker;
            if checking.kind == AskedKind::ResetSubscriber {
                let why = if refusal.why.is_empty() {
                    format!("{}: {}", refusal.path, refusal.reason.as_str())
                } else {
                    refusal.why
                };
                self.tell(by, Hear::Ran { id, values: BTreeMap::new(), wrong: Some(why) });
            } else {
                self.tell(by, Hear::Committed { id, result: Err(refusal) });
            }
        }
    }

    fn saved(&mut self, ok: bool) {
        let done = self.saving.take().unwrap_or_default();
        if done.kind == AskedKind::FactoryReset {
            let machine = std::env::var("DOT1OS_MACHINE").is_ok_and(|v| v == "yes");
            if ok {
                self.trial = None;
                if !machine {
                    let changes = self.store.apply_factory_reset();
                    self.record_secrets(&changes);
                    self.spread(&changes);
                }
            }
            if let Some((by, id)) = done.asker {
                let wrong = (!ok).then(|| "factory reset could not be saved".into());
                self.tell(by, Hear::Ran { id, values: BTreeMap::new(), wrong });
            }
            if ok && machine {
                thread::spawn(|| {
                    thread::sleep(GOODBYE);
                    rustix::fs::sync();
                    let _ = rustix::system::reboot(rustix::system::RebootCommand::Restart);
                });
            }
            return;
        }
        self.store.settle(ok);
        let Some(mut made) = done.made else { return };
        if done.kind == AskedKind::ResetSubscriber {
            if ok {
                if !made.deleted.is_empty() {
                    made.changes.extend(self.store.withdraw(&made.deleted));
                }
                self.record_secrets(&made.changes);
                self.store.changed(&made.changes);
                self.spread(&made.changes);
            }
            if let Some((by, id)) = done.asker {
                let wrong = (!ok).then(|| "the change could not be saved".into());
                self.tell(by, Hear::Ran { id, values: BTreeMap::new(), wrong });
            }
            return;
        }
        if ok {
            if !made.deleted.is_empty() {
                made.changes.extend(self.store.withdraw(&made.deleted));
            }
            self.record_secrets(&made.changes);
            self.store.changed(&made.changes);
            if let Some(owner) = done.owner.filter(|o| o.starts_with("app:")) {
                for index in 0..self.managers.len() {
                    if self.managers[index].owns.iter().any(|p| p == "Device.SoftwareModules.") {
                        self.tell(index, Hear::AppCommit { owner: owner.clone(), bytes: done.bytes });
                    }
                }
            }
        }
        // The change goes out first, so whoever asked for it has seen it when
        // the answer arrives.
        let result = if ok {
            self.spread(&made.changes);
            Ok(made.touched)
        } else {
            Err(Refusal { op: 0, path: String::new(), reason: Reason::NotSaved, why: String::new() })
        };
        if let Some((by, id)) = done.asker {
            self.tell(by, Hear::Committed { id, result });
            if ok && self.store.on_trial() {
                let mut paths = self.trial.take().map(|trial| trial.paths).unwrap_or_default();
                paths.extend(made.changes.into_keys());
                let prover = self.managers.iter().position(|m| m.name == "usp").unwrap_or(by);
                self.try_out(prover, by, paths, self.undo);
            }
        }
    }

    /// Has it shown that the controller can be reached with this configuration.
    fn try_out(&mut self, by: usize, maker: usize, paths: Vec<String>, time: Duration) {
        self.trials += 1;
        let number = self.trials;
        self.trial = Some(Trial { number, by, maker, time, paths });
        self.tell(by, Hear::Prove { id: number });
        let events = self.events.clone();
        thread::spawn(move || {
            thread::sleep(time);
            let _ = events.send(Event::Unproven(number));
        });
    }

    /// The controller did not answer in time. It goes back to what worked, and if that does not
    /// work either, the fault is elsewhere, and both are tried in turn.
    fn unproven(&mut self, number: u64) {
        let Some(trial) = self.trial.take_if(|trial| trial.number == number) else { return };
        if self.saving.is_some() || self.checking.is_some() {
            // Something is on its way to the disk. After it there is a trial of its own, or this one goes on.
            return self.try_out(trial.by, trial.maker, trial.paths, Duration::from_secs(1));
        }
        let changes = self.store.swap();
        let which = if self.store.is_back() { "undone" } else { "tried again" };
        self.log_core(format!("core: the controller does not answer, so the last change is {which}"));
        self.spread(&changes);
        let time = if self.store.is_back() { trial.time } else { (trial.time * 2).min(LONGEST_TRY.max(self.undo)) };
        self.try_out(trial.by, trial.maker, trial.paths, time.max(self.undo));
    }

    /// The controller answered.
    fn proved(&mut self) {
        let undone = self.store.is_back();
        self.store.prove();
        if let Some(trial) = self.trial.take().filter(|_| undone) {
            self.store.keep_reverted(&trial.paths);
            let mut values = BTreeMap::new();
            values.insert("Paths".into(), trial.paths.join(","));
            self.replay.push(
                "core",
                dot1os_clock::read().as_secs(),
                "Device.LocalAgent.X_ISPX-CO_ChangeUndone!".into(),
                values,
            );
            self.tell(trial.by, Hear::Undone { paths: trial.paths.clone() });
            if trial.maker != trial.by {
                self.tell(trial.maker, Hear::Undone { paths: trial.paths });
            }
        }
    }

    fn start(&mut self, index: usize) {
        self.started[index] = Some(Instant::now());
        if let Err(error) = self.try_start(index) {
            self.log_core(format!("core: cannot start {}: {error}", self.managers[index].name));
            self.gone(index);
        }
    }

    fn try_start(&mut self, index: usize) -> io::Result<()> {
        let manager = &self.managers[index];
        let (ours, theirs) = UnixStream::pair()?;
        let mut command = Command::new(manager.program.as_ref().unwrap_or(&self.program));
        command.arg(&manager.name).env_clear().envs(manager.environment.iter().cloned());
        command.stdin(Stdio::from(OwnedFd::from(theirs)));
        command.stderr(Stdio::piped());
        let mut folder_err = None;
        if let Some(user) = manager.user.filter(|_| std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0)) {
            // One that needs it will say so. The others work without.
            if let Err(error) = own_folder(&manager.name, user) {
                folder_err = Some(format!("core: no folder for {}: {error}", manager.name));
            }
            command.uid(user).gid(user);
        }
        let mgr_name = manager.name.clone();
        let mut child = with_rights(&manager.rights, || command.spawn())?;
        if let Some(line) = folder_err {
            self.log_core(line);
        }

        if let Some(stderr) = child.stderr.take() {
            let log_events = self.events.clone();
            thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let mut line = line;
                    if line.len() > 1024 {
                        let mut end = 1024;
                        while !line.is_char_boundary(end) {
                            end -= 1;
                        }
                        line.truncate(end);
                    }
                    eprintln!("{line}");
                    let (source, text) = if mgr_name == "apps"
                        && let Some(rest) = line.strip_prefix("[app:")
                        && let Some((alias, msg)) = rest.split_once("] ")
                    {
                        (format!("app:{alias}"), msg.to_string())
                    } else {
                        (mgr_name.clone(), line)
                    };
                    let time = dot1os_clock::read().as_secs();
                    if log_events.send(Event::Log { source, time, line: text }).is_err() {
                        break;
                    }
                }
            });
        }

        let (queue, outbox) = sync_channel::<Hear>(QUEUE);
        let mut writer = ours.try_clone()?;
        thread::spawn(move || {
            for message in outbox {
                if send(&mut writer, &message).is_err() {
                    break;
                }
            }
            let _ = writer.shutdown(Shutdown::Both);
        });

        let mut reader = ours.try_clone()?;
        let events = self.events.clone();
        thread::spawn(move || {
            while let Ok(say) = receive(&mut reader) {
                if events.send(Event::Said(index, say)).is_err() {
                    break;
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            let _ = events.send(Event::Gone(index));
        });
        self.running.insert(index, Running { stream: ours, queue, watches: Vec::new() });
        Ok(())
    }

    /// Brings a manager back: at once the first time, then after a pause that
    /// grows while it keeps failing.
    fn gone(&mut self, index: usize) {
        self.running.remove(&index);
        // Its next life counts its commits from the start again, so nothing may
        // be answered that this one asked. What is being saved still counts.
        self.asked.retain(|asked| asked.by != index);
        if self.checking.as_ref().is_some_and(|checking| checking.asker.0 == index) {
            if let Some(checking) = self.checking.take()
                && checking.made.is_some()
            {
                self.store.settle(false);
            }
        } else if self.checking.as_ref().is_some_and(|checking| checking.waiting.contains(&index)) {
            if self.checking.as_ref().is_some_and(|checking| checking.made.is_none()) {
                if let Some(checking) = self.checking.as_mut() {
                    checking.waiting.remove(&index);
                    checking.refusals.push(Refusal {
                        op: 0,
                        path: String::new(),
                        reason: Reason::NoAnswer,
                        why: format!("{} stopped during check", self.managers[index].name),
                    });
                }
                self.checked();
            } else {
                self.refuse(Refusal { op: 0, path: String::new(), reason: Reason::NoAnswer, why: String::new() });
            }
        }
        if let Some(saving) = &mut self.saving {
            saving.asker = saving.asker.filter(|(by, _)| *by != index);
        }
        self.doing.retain(|doing| doing.asker.0 != index);
        while let Some(lost) = self.doing.iter().find(|doing| doing.owner == index) {
            let why = "what does it stopped before it was done";
            self.done(lost.number, BTreeMap::new(), Some(why.into()));
        }
        self.proxying.retain(|p| p.asker.0 != index);
        let gone_prefixes: Vec<String> =
            self.services.iter().filter(|(_, s)| s.owner == index).map(|(p, _)| p.clone()).collect();
        for prefix in gone_prefixes {
            self.drop_service(&prefix, "service disconnected");
        }
        while let Some(lost) = self.proxying.iter().find(|p| p.owner == index).map(|p| p.number) {
            self.finish_proxy(lost, 0, ERR_INVALID_PATH, "service disconnected".into());
        }
        if self.agent_stopped.contains(&index) {
            return;
        }
        if self.started[index].is_some_and(|at| at.elapsed() > SETTLED) {
            self.failures[index] = 0;
        }
        let pause = pause(self.failures[index]);
        self.failures[index] += 1;
        self.log_core(format!("core: {} stopped, starting it again in {pause:?}", self.managers[index].name));
        let events = self.events.clone();
        thread::spawn(move || {
            thread::sleep(pause);
            let _ = events.send(Event::Start(index));
        });
    }

    fn said(&mut self, index: usize, say: Say) {
        let manager = &self.managers[index];
        let name = manager.name.clone();
        match say {
            Say::Own { mut defs, first_rows } => {
                let others = || self.managers.iter().enumerate().filter(|(other, _)| *other != index);
                // A field that another one adds here is not the owner's of the table.
                defs.retain(|def| manager.may_own(def) && !others().any(|(_, other)| other.adds(&def.path)));
                defs.extend(counts(&defs));
                let mut changes = self.store.own(defs.clone());
                // These have been there all along, and only now does somebody answer for them.
                self.rows.extend(changes.keys().flat_map(|path| rows::above(path)).map(String::from));
                let all = self.rows.iter().cloned().chain([String::new()]).collect::<Vec<_>>();
                let tables = all.iter().flat_map(|row| self.store.tables_in(row)).collect::<Vec<_>>();
                changes.extend(self.count(tables));
                changes.extend(self.store.first_rows(&name, first_rows));
                self.secrets.extend(self.store.secret_values());
                self.record_secrets(&changes);
                for watcher in self.running.keys().copied().collect::<Vec<_>>() {
                    let watches = &self.running[&watcher].watches;
                    let watches = watches.iter().map(|prefix| template(prefix)).collect::<Vec<_>>();
                    let seen = |def: &&Def| watches.iter().any(|prefix| under(&def.path, prefix));
                    let new = defs.iter().filter(seen).cloned().collect::<Vec<_>>();
                    if !new.is_empty() {
                        self.tell(watcher, Hear::Known { defs: new });
                    }
                }
                self.spread(&changes);
                if self.first {
                    let old_controllers = self.store.values(&["Device.LocalAgent.Controller.".into()]);
                    if let Some(changes) =
                        self.store.first_checked(|changes| may_cut_off(&self.managers, &old_controllers, changes))
                    {
                        self.first = false;
                        self.record_secrets(&changes);
                        self.spread(&changes);
                        if self.store.on_trial()
                            && self.trial.is_none()
                            && let Some(usp) = self.managers.iter().position(|m| m.name == "usp")
                        {
                            self.try_out(usp, usp, changes.keys().cloned().collect(), self.undo);
                        }
                    }
                }
                if let Some(trial) = &self.trial
                    && trial.by == index
                {
                    self.tell(index, Hear::Prove { id: trial.number });
                }
                if self.managers[index].logs {
                    while let Some((source, time, line)) = self.early_logs.pop_front() {
                        let line = self.scrub(&line);
                        self.tell(index, Hear::Log { source, time, line });
                    }
                }
                if let Some(value) = self.store.remembered(&name) {
                    self.tell(index, Hear::Remembered { value: value.into() });
                }
            }
            Say::Publish { mut values } => {
                let mut refused = Vec::new();
                values.retain(|path, _| {
                    let granted = manager.may_publish(path);
                    if !granted {
                        refused.push(format!("core: {name} may not publish {path}"));
                    }
                    granted
                });
                for line in refused {
                    self.log_core(line);
                }
                let changes = self.store.publish(values);
                self.spread(&changes);
            }
            Say::Event { path, values } => {
                let static_ok = manager.may_publish(&path) && self.store.happens(&path, &values);
                let dynamic_ok = self.service_event_ok(index, &path, &values);
                if !static_ok && !dynamic_ok {
                    return self.log_core(format!("core: {name} may not say {path}"));
                }
                let mut scrubbed = BTreeMap::new();
                for (key, value) in &values {
                    scrubbed.insert(key.clone(), self.scrub(value));
                }
                self.replay.push(&name, dot1os_clock::read().as_secs(), path.clone(), scrubbed);
                for watcher in self.running.keys().copied().filter(|watcher| *watcher != index).collect::<Vec<_>>() {
                    if self.running[&watcher].watches.iter().any(|prefix| under(&path, prefix)) {
                        self.tell(watcher, Hear::Event { path: path.clone(), values: values.clone() });
                    }
                }
            }
            Say::Found { table, place } => {
                if !manager.owns.iter().any(|prefix| under(&table, prefix)) {
                    return self.log_core(format!("core: {name} may not find {table}"));
                }
                let (row, changes) = self.store.found(&name, &table, &place);
                self.spread(&changes);
                if let Some(row) = row {
                    self.tell(index, Hear::Place { table, place, row });
                }
            }
            Say::Withdraw { mut prefixes } => {
                prefixes.retain(|prefix| manager.may_publish(prefix));
                let changes = self.store.withdraw(&prefixes);
                self.spread(&changes);
            }
            Say::Watch { mut prefixes } => {
                prefixes.retain(|wanted| manager.reads.iter().any(|prefix| under(wanted, prefix)));
                let defs = self.store.known(&prefixes);
                let mut values = self.store.values(&prefixes);
                for (path, value) in &mut values {
                    let can_see = manager.may_read_secret(path);
                    *value = value.as_ref().map(|value| self.store.seen(path, value, can_see));
                }
                if let Some(running) = self.running.get_mut(&index) {
                    running.watches = prefixes;
                }
                self.tell(index, Hear::Known { defs });
                self.tell(index, Hear::Changed { values });
                let active: Vec<(String, Vec<Def>, Vec<String>)> = self
                    .services
                    .iter()
                    .filter(|(prefix, _)| {
                        self.running[&index].watches.iter().any(|w| under(prefix, w) || under(w, prefix))
                    })
                    .map(|(prefix, svc)| (prefix.clone(), svc.defs.clone(), svc.creatable.clone()))
                    .collect();
                for (prefix, defs, creatable) in active {
                    self.tell(index, Hear::Service { prefix, defs, creatable });
                }
                // One that was started again goes on with what it was asked.
                if let Some(number) = self.trial.as_ref().filter(|trial| trial.by == index).map(|trial| trial.number) {
                    self.tell(index, Hear::Prove { id: number });
                }
                if self.managers[index].commits {
                    let paths = self.store.undone();
                    if !paths.is_empty() {
                        self.tell(index, Hear::Undone { paths });
                    }
                }
            }
            Say::Commit { id, ops, owner, layer, no_trial } => {
                if !manager.commits {
                    self.log_core(format!("core: {name} may not commit"));
                    return self.cut(index);
                }
                self.asked.push_back(Asked { by: index, id, ops, owner, layer, kind: AskedKind::Commit, no_trial });
            }
            Say::Validate { id, ops, layer } => {
                if !manager.commits {
                    self.log_core(format!("core: {name} may not validate"));
                    return self.cut(index);
                }
                self.asked.push_back(Asked {
                    by: index,
                    id,
                    ops,
                    owner: None,
                    layer,
                    kind: AskedKind::Validate,
                    no_trial: false,
                });
            }
            Say::Replay { id, since, until } => {
                if !manager.commits {
                    self.log_core(format!("core: {name} may not replay events"));
                    return self.cut(index);
                }
                let (buffer_start, events) = self.replay.query(since, until);
                self.tell(index, Hear::Replayed { id, buffer_start, events });
            }
            Say::Run { id, path, values } => {
                if !manager.commits {
                    self.log_core(format!("core: {name} may not run commands"));
                    return self.cut(index);
                }
                if let Err(why) = self.run((index, id), path, values) {
                    self.tell(index, Hear::Ran { id, values: BTreeMap::new(), wrong: Some(why) });
                }
            }
            Say::Ran { id, values, wrong } => {
                if self.doing.iter().any(|doing| doing.number == id && doing.owner == index) {
                    self.done(id, values, wrong);
                }
            }
            Say::Proved { id } => {
                if self.trial.as_ref().is_some_and(|trial| trial.number == id && trial.by == index) {
                    self.proved();
                }
            }
            Say::Remember { value } => {
                self.store.remember(&name, value);
            }
            Say::Checked { id, wrong } => {
                let Some(checking) = self.checking.as_mut().filter(|checking| checking.number == id) else { return };
                if !checking.waiting.remove(&index) {
                    return;
                }
                if checking.made.is_none() {
                    if let Some((path, why)) = wrong {
                        let op = op_for_path(&checking.ops, &path);
                        checking.refusals.push(Refusal { op, path, reason: Reason::Refused, why });
                    }
                    self.checked();
                    return;
                }
                match wrong {
                    None => self.checked(),
                    Some((path, why)) => self.refuse(Refusal { op: 0, path, reason: Reason::Refused, why }),
                }
            }
            Say::Register { prefix, mut defs, mut creatable } => {
                if !manager.services {
                    self.log_core(format!("core: {name} may not register services"));
                    return;
                }
                if !self.can_register(&prefix) {
                    self.log_core(format!("core: {name} cannot register {prefix}"));
                    return;
                }
                defs.retain(|def| under(&def.path, &prefix));
                creatable.retain(|path| under(path, &prefix));
                self.services.insert(
                    prefix.clone(),
                    DynamicService { owner: index, defs: defs.clone(), creatable: creatable.clone() },
                );
                for watcher in self.running.keys().copied().collect::<Vec<_>>() {
                    let overlaps =
                        self.running[&watcher].watches.iter().any(|w| under(&prefix, w) || under(w, &prefix));
                    if overlaps {
                        self.tell(
                            watcher,
                            Hear::Service { prefix: prefix.clone(), defs: defs.clone(), creatable: creatable.clone() },
                        );
                    }
                }
            }
            Say::Deregister { prefix } => {
                if self.services.get(&prefix).is_some_and(|svc| svc.owner == index) {
                    self.drop_service(&prefix, "service disconnected");
                }
            }
            Say::ServiceRows { mut created, mut deleted } => {
                let owned =
                    |path: &str| self.services.iter().any(|(prefix, svc)| svc.owner == index && under(path, prefix));
                created.retain(|(path, _)| owned(path));
                deleted.retain(|path| owned(path));
                if created.is_empty() && deleted.is_empty() {
                    return;
                }
                for watcher in self.running.keys().copied().filter(|w| *w != index).collect::<Vec<_>>() {
                    let watches = &self.running[&watcher].watches;
                    let seen_c: Vec<_> =
                        created.iter().filter(|(p, _)| watches.iter().any(|w| under(p, w))).cloned().collect();
                    let seen_d: Vec<_> =
                        deleted.iter().filter(|p| watches.iter().any(|w| under(p, w))).cloned().collect();
                    if !seen_c.is_empty() || !seen_d.is_empty() {
                        self.tell(watcher, Hear::ServiceRows { created: seen_c, deleted: seen_d });
                    }
                }
            }
            Say::Proxy { id, prefix, msg_type, body } => {
                if !manager.commits {
                    self.log_core(format!("core: {name} may not proxy service requests"));
                    return self.cut(index);
                }
                self.start_proxy((index, id), prefix, msg_type, body);
            }
            Say::Proxied { id, msg_type, code, body } => {
                if self.proxying.iter().any(|p| p.number == id && p.owner == index) {
                    self.finish_proxy(id, msg_type, code, body);
                }
            }
        }
    }

    fn can_register(&self, prefix: &str) -> bool {
        if !prefix.starts_with("Device.")
            || !prefix.ends_with('.')
            || prefix == "Device."
            || prefix.contains('{')
            || prefix.contains('*')
        {
            return false;
        }
        let trimmed = prefix.trim_end_matches('.');
        let overlaps_static = self.managers.iter().any(|m| {
            m.owns.iter().any(|o| under(prefix, o) || under(o, prefix) || o == trimmed)
                || m.extends.iter().any(|e| prefix.starts_with(e.as_str()) || e.starts_with(prefix))
        });
        if overlaps_static {
            return false;
        }
        !self.services.keys().any(|existing| under(prefix, existing) || under(existing, prefix))
    }

    fn service_event_ok(&self, owner: usize, path: &str, values: &BTreeMap<String, String>) -> bool {
        let tmpl = template(path);
        self.services.iter().any(|(prefix, svc)| {
            svc.owner == owner
                && under(path, prefix)
                && svc.defs.iter().any(|def| {
                    def.path == tmpl
                        && matches!(&def.kind, Kind::Event(fields) if values.keys().all(|k| fields.contains(k)))
                })
        })
    }

    fn drop_service(&mut self, prefix: &str, message: &str) {
        if self.services.remove(prefix).is_none() {
            return;
        }
        while let Some(number) = self.proxying.iter().find(|p| p.prefix == prefix).map(|p| p.number) {
            self.finish_proxy(number, 0, ERR_INVALID_PATH, message.into());
        }
        for watcher in self.running.keys().copied().collect::<Vec<_>>() {
            let overlaps = self.running[&watcher].watches.iter().any(|w| under(prefix, w) || under(w, prefix));
            if overlaps {
                self.tell(watcher, Hear::ServiceGone { prefix: prefix.into() });
            }
        }
    }

    fn start_proxy(&mut self, asker: (usize, u64), prefix: String, msg_type: u64, body: String) {
        let Some(owner) = self.services.get(&prefix).map(|s| s.owner) else {
            self.tell(
                asker.0,
                Hear::Proxied {
                    id: asker.1,
                    msg_type: 0,
                    code: ERR_INVALID_PATH,
                    body: "service not registered".into(),
                },
            );
            return;
        };
        if !self.running.contains_key(&owner) {
            self.tell(
                asker.0,
                Hear::Proxied { id: asker.1, msg_type: 0, code: ERR_INVALID_PATH, body: "service disconnected".into() },
            );
            return;
        }
        if self.proxying.len() >= MAX_PROXIES {
            self.tell(
                asker.0,
                Hear::Proxied { id: asker.1, msg_type: 0, code: ERR_BUSY, body: "too many service requests".into() },
            );
            return;
        }
        self.proxies += 1;
        let number = self.proxies;
        self.proxying.push(Proxying { number, owner, prefix: prefix.clone(), asker });
        self.tell(owner, Hear::Proxy { id: number, prefix, msg_type, body });
        let events = self.events.clone();
        thread::spawn(move || {
            thread::sleep(PROXY_TIMEOUT);
            let _ = events.send(Event::ProxyTimeout(number));
        });
    }

    fn finish_proxy(&mut self, number: u64, msg_type: u64, code: u32, body: String) {
        let Some(at) = self.proxying.iter().position(|p| p.number == number) else { return };
        let Proxying { asker: (by, id), .. } = self.proxying.remove(at);
        self.tell(by, Hear::Proxied { id, msg_type, code, body });
    }

    /// Has the owner of a command do it, or says why not.
    fn run(&mut self, asker: (usize, u64), path: String, values: BTreeMap<String, String>) -> Result<(), String> {
        self.store.can_run(&path, &values)?;
        if path == RESET_SUBSCRIBER {
            self.asked.push_back(Asked {
                by: asker.0,
                id: asker.1,
                ops: vec![Op::ResetSubscriber],
                owner: None,
                layer: Layer::Provider,
                kind: AskedKind::ResetSubscriber,
                no_trial: true,
            });
            return Ok(());
        }
        if path == FACTORY_RESET {
            self.asked.push_back(Asked {
                by: asker.0,
                id: asker.1,
                ops: Vec::new(),
                owner: None,
                layer: Layer::Provider,
                kind: AskedKind::FactoryReset,
                no_trial: true,
            });
            return Ok(());
        }
        let owner = self.running.keys().copied().find(|index| self.managers[*index].may_publish(&path));
        let owner = owner.ok_or("what does it is not running")?;
        if self.doing.len() >= COMMANDS {
            return Err("there are too many commands at once".into());
        }
        self.commands += 1;
        let number = self.commands;
        self.doing.push(Doing { number, owner, asker, path: path.clone() });
        let path_of = path.clone();
        self.tell(owner, Hear::Run { id: number, path, values });
        let events = self.events.clone();
        let patience = self.patience(&path_of);
        thread::spawn(move || {
            thread::sleep(patience);
            let _ = events.send(Event::Endless(number));
        });
        Ok(())
    }

    /// How long this command may take before it is told as a failure.
    fn patience(&self, path: &str) -> Duration {
        match self.store.longest(path) {
            0 => LONGEST_COMMAND,
            asked => Duration::from_secs(asked.min(LONGEST_ASKED).into()),
        }
    }

    fn done(&mut self, number: u64, mut values: BTreeMap<String, String>, wrong: Option<String>) {
        let Some(at) = self.doing.iter().position(|doing| doing.number == number) else { return };
        let Doing { asker: (by, id), path, .. } = self.doing.remove(at);
        self.store.only_output(&path, &mut values);
        self.tell(by, Hear::Ran { id, values, wrong });
    }

    /// Counts the rows of these tables again.
    fn count(&mut self, tables: Vec<String>) -> Changes {
        let rows = &self.rows;
        let direct = |table: &str| {
            let all = rows.range(table.to_string()..).take_while(|row| row.starts_with(table));
            all.filter(|row| row[table.len()..].matches('.').count() == 1).count()
        };
        // One that was in a row that is gone is gone as well.
        let there = |table: &str| rows::above(table).last().is_none_or(|row| rows.contains(row));
        let counts = tables.into_iter().map(|table| {
            let count = there(&table).then(|| direct(&table));
            (table, count)
        });
        self.store.count(counts.collect::<Vec<_>>().into_iter())
    }

    /// Tells whoever watches, first the values and then which rows are new or gone.
    fn spread(&mut self, changes: &Changes) {
        self.spread_values(changes);
        let (mut new, mut gone) = (Vec::new(), Vec::new());
        for (path, value) in changes {
            for row in rows::above(path) {
                let there = value.is_some() || self.store.has_row(row);
                if there && !self.rows.contains(row) {
                    self.rows.insert(row.into());
                    new.push(row.to_string());
                } else if !there && self.rows.remove(row) {
                    gone.push(row.to_string());
                }
            }
        }
        if new.is_empty() && gone.is_empty() {
            return;
        }
        let mut tables = BTreeSet::new();
        for row in new.iter().chain(&gone) {
            tables.insert(row.trim_end_matches('.').rsplit_once('.').map_or("", |(table, _)| table).to_string() + ".");
            tables.extend(self.store.tables_in(row));
        }
        let counts = self.count(tables.into_iter().collect());
        self.spread_values(&counts);
        for index in self.running.keys().copied().collect::<Vec<_>>() {
            let watches = &self.running[&index].watches;
            let seen = |rows: &[String]| {
                let seen = |row: &&String| watches.iter().any(|prefix| under(row, prefix));
                rows.iter().filter(seen).cloned().collect::<Vec<_>>()
            };
            let (new, gone) = (seen(&new), seen(&gone));
            if !new.is_empty() || !gone.is_empty() {
                self.tell(index, Hear::Rows { new, gone });
            }
        }
    }

    fn is_agent_mode(&self) -> bool {
        self.store.values(&[MESH_ROLE_PATH.into()]).get(MESH_ROLE_PATH).and_then(|v| v.as_deref()) == Some("Agent")
    }

    fn sync_agent_mode(&mut self) {
        if self.is_agent_mode() {
            for index in 0..self.managers.len() {
                if self.managers[index].agent_off {
                    self.agent_stopped.insert(index);
                    if self.running.contains_key(&index) {
                        self.cut(index);
                    }
                }
            }
        } else {
            let resume: Vec<usize> = self.agent_stopped.iter().copied().collect();
            self.agent_stopped.clear();
            for index in resume {
                if !self.running.contains_key(&index) {
                    self.start(index);
                }
            }
        }
    }

    fn spread_values(&mut self, changes: &Changes) {
        let role_changed = changes.contains_key(MESH_ROLE_PATH);
        for index in self.running.keys().copied().collect::<Vec<_>>() {
            let (watches, manager) = (&self.running[&index].watches, &self.managers[index]);
            let seen = |path: &String, value: &String| self.store.seen(path, value, manager.may_read_secret(path));
            let values = changes
                .iter()
                .filter(|(path, _)| watches.iter().any(|prefix| under(path, prefix)))
                .map(|(path, value)| (path.clone(), value.as_ref().map(|value| seen(path, value))))
                .gather::<Changes>();
            if !values.is_empty() {
                self.tell(index, Hear::Changed { values });
            }
        }
        if role_changed {
            self.sync_agent_mode();
        }
    }

    fn tell(&mut self, index: usize, message: Hear) {
        let full = self.running.get(&index).is_some_and(|to| to.queue.try_send(message).is_err());
        if full {
            self.log_core(format!("core: {} is not listening", self.managers[index].name));
            self.cut(index);
        }
    }

    /// Ends a connection. Its reader then stops the process and reports it gone.
    fn cut(&mut self, index: usize) {
        if let Some(running) = self.running.remove(&index) {
            let _ = running.stream.shutdown(Shutdown::Both);
        }
    }
}

/// Most routers have no clock that runs without power, and would start in 1970. It is later than the
/// last thing that is known. That does not make it right, and nobody is told that it is.
fn begin_the_clock(least: Duration) {
    if dot1os_clock::read() < least
        && let Err(error) = dot1os_clock::jump(least)
    {
        eprintln!("core: the clock cannot be set: {error}");
    }
}

/// A folder in memory for the files of one manager, which no other user can look in.
fn own_folder(name: &str, user: u32) -> io::Result<()> {
    let folder = Path::new("/run/managers").join(name);
    std::fs::create_dir_all(&folder)?;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
    chown(&folder, Some(user), Some(user))
}

/// Starts something that keeps these rights when it changes its user. They are set on this
/// thread, inherited by what it starts, and taken back at once.
fn with_rights<T>(rights: &[Right], start: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    if rights.is_empty() || !rustix::process::geteuid().is_root() {
        return start();
    }
    let sets = rights.iter().map(|right| match right {
        Right::Network => CapabilitySet::NET_ADMIN,
        Right::Packets => CapabilitySet::NET_RAW,
        Right::Clock => CapabilitySet::SYS_TIME,
    });
    let sets = sets.collect::<Vec<_>>();
    let before = capabilities(None)?;
    let inheritable = sets.iter().fold(before.inheritable, |all, right| all | *right);
    set_capabilities(None, CapabilitySets { inheritable, ..before })?;
    let give = || {
        sets.iter().try_for_each(|right| configure_capability_in_ambient_set(*right, true))?;
        // Rights go with a change of user, unless this is set.
        set_capabilities_secure_bits(CapabilitiesSecureBits::NO_SETUID_FIXUP)?;
        start()
    };
    let started = give();
    set_capabilities_secure_bits(CapabilitiesSecureBits::empty())?;
    clear_ambient_capability_set()?;
    set_capabilities(None, before)?;
    started
}

fn pause(failures: u32) -> Duration {
    match failures {
        0 => Duration::ZERO,
        n => LONGEST_PAUSE.min(Duration::from_millis(50) * 2u32.saturating_pow(n)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot1os_bus::Kind;
    use std::sync::mpsc::Receiver;

    fn paths(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| path.to_string()).collect()
    }

    /// A core with two managers that are only queues, and a disk that is a queue.
    fn core(name: &str) -> (Core, [Receiver<Hear>; 2], Receiver<Vec<u8>>) {
        let directory = std::env::temp_dir().join(format!("dot1os-core-{}-{name}", std::process::id()));
        let manager = |name: &str, owns: &[&str], commits| Manager {
            name: name.into(),
            owns: paths(owns),
            reads: paths(&["Device."]),
            commits,
            ..Manager::default()
        };
        let (disk, written) = channel();
        let mut core = Core {
            program: PathBuf::new(),
            managers: vec![
                manager("one", &["Device.Name", "Device.Up", "Device.Port.1."], true),
                manager("two", &["Device.Port.2."], false),
            ],
            running: BTreeMap::new(),
            started: vec![None; 2],
            failures: vec![0; 2],
            store: Store::open(&directory).unwrap(),
            events: channel().0,
            asked: VecDeque::new(),
            checking: None,
            checks: 0,
            doing: Vec::new(),
            commands: 0,
            trial: None,
            trials: 0,
            undo: Duration::from_secs(90),
            first: false,
            saving: None,
            disk,
            rows: BTreeSet::new(),
            services: BTreeMap::new(),
            proxying: Vec::new(),
            proxies: 0,
            secrets: BTreeSet::new(),
            early_logs: VecDeque::new(),
            replay: replay::EventRing::new(0),
            agent_stopped: BTreeSet::new(),
        };
        let heard = [0, 1].map(|index| {
            let (queue, heard) = sync_channel(QUEUE);
            let watches = vec!["Device.".to_string()];
            core.running.insert(index, Running { stream: UnixStream::pair().unwrap().0, queue, watches });
            heard
        });
        (core, heard, written)
    }

    fn values(heard: &Receiver<Hear>) -> Vec<String> {
        let changed = |hear| if let Hear::Changed { values } = hear { Some(values) } else { None };
        heard.try_iter().filter_map(changed).flatten().map(|(path, value)| format!("{path}={value:?}")).collect()
    }

    #[test]
    fn a_slow_disk_holds_up_only_the_change_it_is_saving() {
        let (mut core, [one, two], written) = core("slow");
        let defs = vec![Def::config("Device.Name", Kind::Text { max: 9 }, "a"), Def::status("Device.Up", Kind::Uint)];
        core.handle(Event::Said(0, Say::Own { defs, first_rows: vec![] }));
        values(&one);
        values(&two);
        let set = |id, value: &str| {
            let ops = vec![Op::Set { path: "Device.Name".into(), value: value.into() }];
            Event::Said(0, Say::Commit { id, ops, owner: None, layer: Layer::Provider, no_trial: false })
        };
        core.handle(set(1, "b"));
        core.handle(set(2, "c"));
        core.handle(Event::Said(0, Say::Publish { values: [("Device.Up".into(), "5".into())].into() }));
        assert_eq!(values(&two), ["Device.Up=Some(\"5\")"], "status goes on while the disk is busy");
        assert_eq!(written.try_iter().count(), 1, "one save at a time");

        core.handle(Event::Saved(true));
        assert_eq!(values(&two), ["Device.Name=Some(\"b\")"]);
        core.handle(Event::Saved(false));
        assert_eq!(values(&two).len(), 0, "what is not saved is not said");
        let answers = one.try_iter().filter_map(|hear| {
            if let Hear::Committed { id, result } = hear { Some((id, result.is_ok())) } else { None }
        });
        assert_eq!(answers.collect::<Vec<_>>(), [(1, true), (2, false)]);
    }

    #[test]
    fn a_manager_answers_only_for_what_it_was_granted() {
        let (mut core, [_one, two], _written) = core("grants");
        let port = || vec![Def::status("Device.Port.{i}.Up", Kind::Uint)];
        let publish = |by, path: &str| Event::Said(by, Say::Publish { values: [(path.into(), "1".into())].into() });
        let own = |by, defs| Event::Said(by, Say::Own { defs, first_rows: vec![] });
        core.handle(own(0, [port(), vec![Def::status("Device.Up", Kind::Uint)]].concat()));
        core.handle(own(1, port()));
        for (by, path) in [(0, "Device.Port.1.Up"), (1, "Device.Port.2.Up"), (0, "Device.Port.2.Up"), (1, "Device.Up")]
        {
            core.handle(publish(by, path));
        }
        let said = values(&two).into_iter().filter(|value| !value.contains("NumberOf")).collect::<Vec<_>>();
        assert_eq!(said, ["Device.Port.1.Up=Some(\"1\")", "Device.Port.2.Up=Some(\"1\")"]);

        let two = &core.managers[1];
        assert!(!two.may_own(&Def::status("Device.Up", Kind::Uint)));
        assert!(!two.may_own(&Def::config("Device.Port.{i}.Name", Kind::Uint, "")), "a row of configuration");
        core.managers[0].owns = paths(&["Device.Port."]);
        let fit = that_fit(std::mem::take(&mut core.managers));
        assert_eq!(fit.iter().map(|manager| manager.name.as_str()).collect::<Vec<_>>(), ["one"], "the first one stays");
    }

    #[test]
    fn a_file_says_what_a_manager_is() {
        let good = r#"{"name": "led", "user": 200, "extends": ["Device.WiFi.Radio.{i}.X_02D105_"], "checks": true}"#;
        let manager = Manager::read(good).unwrap();
        assert!(manager.checks && !manager.commits && manager.program.is_none());
        assert!(manager.may_own(&Def::config("Device.WiFi.Radio.{i}.X_02D105_Colour", Kind::Uint, "0")));
        assert!(!manager.may_own(&Def::config("Device.WiFi.Radio.{i}.Channel", Kind::Uint, "0")));
        assert!(
            manager.may_publish("Device.WiFi.Radio.3.X_02D105_Heat")
                && !manager.may_publish("Device.WiFi.Radio.3.Channel")
        );
        for bad in [
            "",
            r#"{"name": "led"}"#,
            r#"{"name": "led", "user": 0}"#,
            r#"{"name": "led", "user": 5, "root": true}"#,
            r#"{"name": "../led", "user": 5}"#,
            r#"{"name": "led", "user": 5, "owns": [""]}"#,
            r#"{"name": "led", "user": 5, "extends": ["Device.WiFi.Radio.{i}."]}"#,
            r#"{"name": "led", "user": 5, "extends": ["Device.WiFi.Radio.{i}.X_"]}"#,
            r#"{"name": "led", "user": 5, "ownz": []}"#,
            r#"{"name": "led", "user": 5, "rights": ["everything"]}"#,
            r#"{"name": "led", "root": true, "rights": ["network"]}"#,
        ] {
            assert!(Manager::read(bad).is_err(), "{bad}");
        }
    }

    /// `two` owns a value and wants to be asked. `one` changes it.
    #[test]
    fn an_owner_is_asked_first() {
        let (mut core, [one, two], written) = core("asked");
        core.managers[1].owns = paths(&["Device.Speed"]);
        core.managers[1].checks = true;
        let own = Say::Own { defs: vec![Def::config("Device.Speed", Kind::Uint, "1")], first_rows: vec![] };
        core.handle(Event::Said(1, own));
        let set = |id, value: &str| {
            let ops = vec![Op::Set { path: "Device.Speed".into(), value: value.into() }];
            Event::Said(0, Say::Commit { id, ops, owner: None, layer: Layer::Provider, no_trial: false })
        };
        let asked = |heard: &Receiver<Hear>| {
            heard
                .try_iter()
                .find_map(|hear| if let Hear::Check { id, values } = hear { Some((id, values)) } else { None })
        };
        let answer = |heard: &Receiver<Hear>| {
            let one = heard
                .try_iter()
                .find_map(|hear| if let Hear::Committed { id, result } = hear { Some((id, result)) } else { None });
            one.map(|(id, result)| (id, result.map_err(|refusal| (refusal.reason, refusal.why)).map(|_| ())))
        };
        core.handle(set(1, "9"));
        core.handle(set(2, "3"));
        core.handle(set(3, "4"));
        let (check, values) = asked(&two).unwrap();
        assert_eq!(values["Device.Speed"].as_deref(), Some("9"));
        assert_eq!(written.try_iter().count(), 0, "nothing is saved before the answer");
        core.handle(Event::Said(0, Say::Checked { id: check, wrong: None }));
        assert_eq!(answer(&one), None, "only the owner is believed");
        core.handle(Event::Said(
            1,
            Say::Checked { id: check, wrong: Some(("Device.Speed".into(), "too fast".into())) },
        ));
        assert_eq!(answer(&one), Some((1, Err((Reason::Refused, "too fast".into())))));

        let (check, _) = asked(&two).expect("the next one follows");
        core.handle(Event::Said(1, Say::Checked { id: check, wrong: None }));
        assert_eq!(written.try_iter().count(), 1);
        core.handle(Event::Saved(true));
        assert_eq!(answer(&one), Some((2, Ok(()))));

        let (check, _) = asked(&two).unwrap();
        core.handle(Event::Late(check - 1));
        assert_eq!(answer(&one), None, "that was about another one");
        core.handle(Event::Late(check));
        assert_eq!(answer(&one), Some((3, Err((Reason::NoAnswer, String::new())))));
        assert_eq!(core.store.values(&["Device.".into()])["Device.Speed"].as_deref(), Some("3"));
    }

    /// `one` owns a password and a channel, and `two` may read both.
    #[test]
    fn a_secret_is_for_its_owner_and_others_see_what_is_in_use() {
        let (mut core, [one, two], _written) = core("secret");
        core.managers[0].owns = paths(&["Device.Password", "Device.Channel"]);
        let defs = vec![
            Def::config("Device.Password", Kind::Secret { max: 63 }, ""),
            Def::config("Device.Channel", Kind::Uint, "0"),
        ];
        core.handle(Event::Said(0, Say::Own { defs, first_rows: vec![] }));
        let set = |id, path: &str, value: &str| {
            let ops = vec![Op::Set { path: path.into(), value: value.into() }];
            Event::Said(0, Say::Commit { id, ops, owner: None, layer: Layer::Provider, no_trial: false })
        };
        core.handle(set(1, "Device.Password", "correct horse"));
        core.handle(Event::Saved(true));
        assert!(values(&one).contains(&"Device.Password=Some(\"correct horse\")".into()));
        assert!(!values(&two).iter().any(|value| value.contains("horse")));
        core.handle(Event::Said(1, Say::Watch { prefixes: paths(&["Device."]) }));
        assert_eq!(values(&two), ["Device.Channel=Some(\"0\")", "Device.Password=Some(\"\")"]);

        let publish = |value: &str| Say::Publish { values: [("Device.Channel".into(), value.into())].into() };
        core.handle(Event::Said(0, publish("36")));
        assert_eq!(values(&two), ["Device.Channel=Some(\"36\")"]);
        assert_eq!(values(&one), ["Device.Channel=Some(\"0\")"], "the owner still knows what was asked for");
        core.handle(set(2, "Device.Channel", "44"));
        core.handle(Event::Saved(true));
        assert_eq!(values(&two), ["Device.Channel=Some(\"44\")"]);
        core.handle(Event::Said(1, publish("1")));
        assert!(values(&two).is_empty(), "only its owner can say");
    }

    /// A port comes and goes, and people are added and deleted. `two` watches.
    #[test]
    fn whoever_watches_hears_of_rows_that_come_and_go() {
        let (mut core, [_one, two], _written) = core("rows");
        core.managers[0].owns = paths(&["Device.Person.", "Device.Port."]);
        let defs = vec![
            Def::config("Device.Person.{i}.Name", Kind::Text { max: 9 }, ""),
            Def::status("Device.Port.{i}.Up", Kind::Uint),
            Def::status("Device.Port.{i}.Peer.{i}.Name", Kind::Text { max: 9 }),
        ];
        let rows = |heard: &Receiver<Hear>| {
            let rows = heard
                .try_iter()
                .filter_map(|hear| if let Hear::Rows { new, gone } = hear { Some((new, gone)) } else { None });
            rows.collect::<Vec<_>>()
        };
        let person = |name: &str| Op::Add {
            table: "Device.Person.".into(),
            number: None,
            values: [("Name".to_string(), name.to_string())].into(),
        };
        let own = || Event::Said(0, Say::Own { defs: defs.clone(), first_rows: vec![person("old")] });
        core.handle(own());
        rows(&two);
        core.handle(own());
        assert_eq!(rows(&two), [], "its owner came back, and nothing is new");

        let publish = |path: &str| Event::Said(0, Say::Publish { values: [(path.to_string(), "1".into())].into() });
        core.handle(publish("Device.Port.3.Up"));
        assert_eq!(rows(&two), [(paths(&["Device.Port.3."]), vec![])]);
        core.handle(publish("Device.Port.3.Up"));
        core.handle(publish("Device.Port.3.Peer.7.Name"));
        assert_eq!(rows(&two), [(paths(&["Device.Port.3.Peer.7."]), vec![])]);
        core.handle(Event::Said(0, Say::Withdraw { prefixes: paths(&["Device.Port.3.Up"]) }));
        assert_eq!(rows(&two), [], "there is still something in it");
        let count = |core: &Core, table: &str| {
            let path = format!("Device.{table}NumberOfEntries");
            core.store.values(std::slice::from_ref(&path)).get(&path).cloned().flatten()
        };
        assert_eq!((count(&core, "Port").as_deref(), count(&core, "Port.3.Peer").as_deref()), (Some("1"), Some("1")));
        assert_eq!(count(&core, "Person").as_deref(), Some("1"));
        core.handle(Event::Said(0, Say::Withdraw { prefixes: paths(&["Device.Port.3."]) }));
        assert_eq!((count(&core, "Port").as_deref(), count(&core, "Port.3.Peer")), (Some("0"), None));
        assert_eq!(rows(&two), [(vec![], paths(&["Device.Port.3.", "Device.Port.3.Peer.7."]))]);

        core.handle(Event::Saved(true));
        core.handle(Event::Said(
            0,
            Say::Commit {
                id: 1,
                ops: vec![person("me"), Op::Delete { path: "Device.Person.1.".into() }],
                owner: None,
                layer: Layer::Provider,
                no_trial: false,
            },
        ));
        assert_eq!(rows(&two), [], "nothing before it is saved");
        core.handle(Event::Saved(true));
        assert_eq!(rows(&two), [(paths(&["Device.Person.2."]), paths(&["Device.Person.1."]))]);
    }

    #[test]
    fn a_command_goes_to_its_owner_and_back() {
        let (mut core, [one, two], _written) = core("commands");
        core.managers[0].owns = paths(&["Device.Lamp."]);
        core.managers[1].commits = true;
        let fields = |fields: &[&str]| fields.iter().map(|field| field.to_string()).collect::<Vec<_>>();
        let kind = |longest| Kind::Command {
            input: fields(&["Times", "Window.{i}.Start"]),
            output: fields(&["Seen.{i}.By"]),
            longest,
            sync: false,
        };
        let defs = vec![
            Def::status("Device.Lamp.Blink()", kind(0)),
            Def::status("Device.Lamp.Fetch()", kind(1800)),
            Def::status("Device.Lamp.Wait()", kind(u32::MAX)),
        ];
        core.handle(Event::Said(0, Say::Own { defs, first_rows: vec![] }));
        // One that fetches something says how long it may take, and nobody gets more than an hour.
        let patience =
            ["Blink()", "Fetch()", "Wait()"].map(|name| core.patience(&format!("Device.Lamp.{name}")).as_secs());
        assert_eq!(patience, [300, 1800, 3600]);
        let given = |name: &str| BTreeMap::from([(name.to_string(), "3".to_string())]);
        let run = |id, path: &str, name: &str| Event::Said(1, Say::Run { id, path: path.into(), values: given(name) });
        let ran = |heard: &Receiver<Hear>| {
            heard.try_iter().find_map(|hear| {
                if let Hear::Ran { id, values, wrong } = hear { Some((id, values, wrong)) } else { None }
            })
        };
        let asked = |heard: &Receiver<Hear>| {
            heard.try_iter().find_map(|hear| if let Hear::Run { id, .. } = hear { Some(id) } else { None })
        };
        core.handle(run(7, "Device.Lamp.Blink()", "Times"));
        let number = asked(&one).expect("its owner is asked");
        core.handle(Event::Said(1, Say::Ran { id: number, values: BTreeMap::new(), wrong: None }));
        assert_eq!(ran(&two), None, "only its owner can answer");
        let values = BTreeMap::from([("Seen.2.By".to_string(), "me".into()), ("Secret".to_string(), "x".into())]);
        core.handle(Event::Said(0, Say::Ran { id: number, values, wrong: None }));
        assert_eq!(ran(&two), Some((7, BTreeMap::from([("Seen.2.By".into(), "me".into())]), None)));
        for (path, name, why) in [
            ("Device.Lamp.Sing()", "Times", "there is no such command"),
            ("Device.Lamp.Blink()", "Colour", "it does not take Colour"),
            ("Device.Lamp.Blink()", "Window.2.End", "it does not take Window.2.End"),
        ] {
            core.handle(run(8, path, name));
            assert_eq!(ran(&two), Some((8, BTreeMap::new(), Some(why.into()))));
        }
        // It may take several of something, each with its number.
        core.handle(run(9, "Device.Lamp.Blink()", "Window.2.Start"));
        core.handle(Event::Gone(0));
        assert!(matches!(ran(&two), Some((9, _, Some(why))) if why.contains("stopped")));
        assert!(core.doing.is_empty());
    }

    /// Manager 1 speaks with the controller, and 0 has the way to it.
    fn on_trial(name: &str) -> (Core, [Receiver<Hear>; 2], Receiver<Vec<u8>>) {
        let (mut core, heard, written) = core(name);
        core.managers[0].owns = paths(&["Device.Wan."]);
        core.managers[0].link = Link::All(true);
        core.managers[1].commits = true;
        let defs = ["Device.Wan.Vlan", "Device.Wan.Name"].map(|path| Def::config(path, Kind::Text { max: 9 }, "1"));
        core.handle(Event::Said(0, Say::Own { defs: defs.into(), first_rows: vec![] }));
        (core, heard, written)
    }

    fn vlan(core: &mut Core, id: u64, value: &str) {
        let op = Op::Set { path: "Device.Wan.Vlan".into(), value: value.into() };
        core.handle(Event::Said(
            1,
            Say::Commit { id, ops: vec![op], owner: None, layer: Layer::Provider, no_trial: false },
        ));
        core.handle(Event::Saved(true));
    }

    fn is(core: &Core) -> String {
        core.store.values(&["Device.Wan.Vlan".into()])["Device.Wan.Vlan"].clone().unwrap()
    }

    fn asked(heard: &Receiver<Hear>) -> Option<u64> {
        heard.try_iter().filter_map(|hear| if let Hear::Prove { id } = hear { Some(id) } else { None }).last()
    }

    #[test]
    fn a_change_that_cuts_the_gateway_off_is_undone() {
        let (mut core, [one, two], _written) = on_trial("undo");
        vlan(&mut core, 1, "7");
        let first = asked(&two).expect("it has to be shown");
        assert_eq!(is(&core), "7", "it counts at once");
        core.handle(Event::Said(0, Say::Proved { id: first }));
        assert!(core.store.on_trial(), "only whoever asked can say so");
        core.handle(Event::Said(1, Say::Proved { id: first }));
        core.handle(Event::Unproven(first));
        assert_eq!((is(&core), core.store.on_trial()), ("7".into(), false), "it is good, and stays");

        core.handle(Event::Saved(true));
        vlan(&mut core, 2, "8");
        let second = asked(&two).unwrap();
        // Another change in the meantime, and neither is proven.
        vlan(&mut core, 3, "9");
        let third = asked(&two).unwrap();
        core.handle(Event::Unproven(second));
        assert_eq!(is(&core), "9", "that clock was for the one before");
        one.try_iter().for_each(drop);
        core.handle(Event::Unproven(third));
        assert_eq!(is(&core), "7", "back to what is known to work, past both");
        let told = one
            .try_iter()
            .any(|hear| matches!(hear, Hear::Changed { values } if values.values().any(|v| v.as_deref() == Some("7"))));
        assert!(told, "its owner puts it back");
        let back = asked(&two).unwrap();
        core.handle(Event::Said(1, Say::Proved { id: back }));
        let undone = two.try_iter().find_map(|hear| if let Hear::Undone { paths } = hear { Some(paths) } else { None });
        assert!(undone.is_some_and(|paths| paths.contains(&"Device.Wan.Vlan".to_string())));
        core.handle(Event::Unproven(back));
        assert_eq!(is(&core), "7");
    }

    #[test]
    fn if_neither_works_both_are_tried_in_turn() {
        let (mut core, [_one, two], _written) = on_trial("turns");
        vlan(&mut core, 1, "7");
        for wanted in ["1", "7", "1", "7"] {
            let id = asked(&two).unwrap();
            core.handle(Event::Unproven(id));
            core.handle(Event::Saved(true));
            assert_eq!(is(&core), wanted);
        }
        // The provider is back, and the new one was right.
        let id = asked(&two).unwrap();
        core.handle(Event::Said(1, Say::Proved { id }));
        assert_eq!((is(&core), core.store.on_trial()), ("7".into(), false));
        assert!(!two.try_iter().any(|hear| matches!(hear, Hear::Undone { .. })), "nothing was undone");
    }

    #[test]
    fn a_gateway_that_starts_in_the_middle_takes_what_works() {
        let (mut core, [_one, two], written) = on_trial("power");
        vlan(&mut core, 1, "7");
        assert!(asked(&two).is_some());
        let bytes = written.try_iter().last().unwrap();
        let mut store = Store::read(Some(&bytes));
        assert_eq!((store.undone(), store.on_trial()), (vec!["Device.Wan.Vlan".into()], false));
        // Once it went back, that is what is kept.
        core.handle(Event::Unproven(1));
        let bytes = written.try_iter().last().unwrap();
        assert!(!String::from_utf8(bytes.clone()).unwrap().contains("before"));
        assert_eq!(Store::read(Some(&bytes)).undone(), Vec::<String>::new());
        // What nobody needs to reach the controller is not on trial.
        let (mut core, [_one, two], _written) = on_trial("harmless");
        core.managers[0].link = Link::All(false);
        vlan(&mut core, 1, "7");
        assert!(asked(&two).is_none() && !core.store.on_trial());
    }

    #[test]
    fn dynamic_services_route_events_proxies_and_clean_up() {
        let (mut core, [one, two], _written) = core("dyn-svc");
        core.managers[1].services = true;
        core.managers[1].commits = true;
        let defs = vec![
            Def::config("Device.X_SVC.Interval", Kind::Uint, ""),
            Def::status("Device.X_SVC.Sample!", Kind::Event(vec!["Val".into()])),
        ];

        // Manager without `services: true` cannot register.
        core.handle(Event::Said(
            0,
            Say::Register { prefix: "Device.X_BAD.".into(), defs: defs.clone(), creatable: vec![] },
        ));
        assert!(core.services.is_empty());

        // Colliding with static manager's `owns` is rejected.
        core.handle(Event::Said(1, Say::Register { prefix: "Device.Name.".into(), defs: vec![], creatable: vec![] }));
        core.handle(Event::Said(1, Say::Register { prefix: "Device.Port.".into(), defs: vec![], creatable: vec![] }));
        assert!(core.services.is_empty());

        // Valid registration broadcasts Hear::Service to watchers.
        core.handle(Event::Said(
            1,
            Say::Register { prefix: "Device.X_SVC.".into(), defs, creatable: vec!["Device.X_SVC.Item.{i}.".into()] },
        ));
        assert!(one.try_iter().any(|h| matches!(h, Hear::Service { prefix, .. } if prefix == "Device.X_SVC.")));

        // Dynamic event with valid arg reaches watchers; unknown arg is dropped.
        core.handle(Event::Said(
            1,
            Say::Event { path: "Device.X_SVC.Sample!".into(), values: [("Val".into(), "42".into())].into() },
        ));
        core.handle(Event::Said(
            1,
            Say::Event { path: "Device.X_SVC.Sample!".into(), values: [("Bogus".into(), "1".into())].into() },
        ));
        let evts: Vec<_> = one.try_iter().filter(|h| matches!(h, Hear::Event { .. })).collect();
        assert_eq!(evts.len(), 1);

        // Proxy routes from requester (0) to owner (1) and back.
        core.handle(Event::Said(
            0,
            Say::Proxy { id: 9, prefix: "Device.X_SVC.".into(), msg_type: 1, body: "0a".into() },
        ));
        let pid = two
            .try_iter()
            .find_map(|h| if let Hear::Proxy { id, .. } = h { Some(id) } else { None })
            .expect("owner received proxy");
        core.handle(Event::Said(1, Say::Proxied { id: pid, msg_type: 2, code: 0, body: "0b".into() }));
        assert!(one.try_iter().any(|h| matches!(h, Hear::Proxied { id: 9, msg_type: 2, code: 0, .. })));

        // Proxy timeout fails in-flight request.
        core.handle(Event::Said(
            0,
            Say::Proxy { id: 10, prefix: "Device.X_SVC.".into(), msg_type: 1, body: "0a".into() },
        ));
        let pid2 = two.try_iter().find_map(|h| if let Hear::Proxy { id, .. } = h { Some(id) } else { None }).unwrap();
        core.handle(Event::ProxyTimeout(pid2));
        assert!(one.try_iter().any(|h| matches!(h, Hear::Proxied { id: 10, code: 7003, .. })));

        // Owner crash deregisters the service and broadcasts ServiceGone.
        core.handle(Event::Gone(1));
        assert!(core.services.is_empty());
        assert!(one.try_iter().any(|h| matches!(h, Hear::ServiceGone { prefix } if prefix == "Device.X_SVC.")));
    }

    #[test]
    fn app_commits_notify_apps_manager_and_respect_budget_flag() {
        let (mut core, [one, two], _written) = on_trial("app-budget");
        core.managers[1].owns = vec!["Device.SoftwareModules.".into()];
        let eu_defs = [
            Def::config("Device.SoftwareModules.ExecutionUnit.{i}.EUID", Kind::Text { max: 64 }, ""),
            Def::status("Device.SoftwareModules.ExecutionUnit.{i}.X_ISPX-CO_FlashBudgetExceeded", Kind::Bool),
        ];
        core.handle(Event::Said(1, Say::Own { defs: eu_defs.into(), first_rows: vec![] }));
        let add_eu = Op::Add {
            table: "Device.SoftwareModules.ExecutionUnit.".into(),
            number: None,
            values: [("EUID".into(), "u1".into())].into(),
        };
        core.handle(Event::Said(
            1,
            Say::Commit { id: 1, ops: vec![add_eu], owner: None, layer: Layer::Provider, no_trial: false },
        ));
        core.handle(Event::Saved(true));
        two.try_iter().for_each(drop);

        // App commit succeeds and sends Hear::AppCommit with non-zero byte count to apps manager.
        let op = Op::Set { path: "Device.Wan.Name".into(), value: "app-set".into() };
        core.handle(Event::Said(
            1,
            Say::Commit {
                id: 2,
                ops: vec![op.clone()],
                owner: Some("app:u1".into()),
                layer: Layer::Provider,
                no_trial: false,
            },
        ));
        core.handle(Event::Saved(true));
        let noted =
            two.try_iter().any(|h| matches!(h, Hear::AppCommit { owner, bytes } if owner == "app:u1" && bytes > 0));
        assert!(noted, "apps manager should receive AppCommit");

        // Once ExecutionUnit publishes X_ISPX-CO_FlashBudgetExceeded=true, app commits are refused.
        let flag =
            [("Device.SoftwareModules.ExecutionUnit.1.X_ISPX-CO_FlashBudgetExceeded".into(), "true".into())].into();
        core.handle(Event::Said(1, Say::Publish { values: flag }));
        two.try_iter().for_each(drop);
        core.handle(Event::Said(
            1,
            Say::Commit { id: 3, ops: vec![op], owner: Some("app:u1".into()), layer: Layer::Provider, no_trial: false },
        ));
        let got: Vec<_> = two.try_iter().collect();
        let refused = got.iter().any(|h| {
            matches!(h, Hear::Committed { id: 3, result: Err(r) } if r.reason == Reason::TooMany && r.why.contains("budget"))
        });
        let _ = one;
        assert!(
            refused,
            "budget-exceeded app commit must be refused: vals={:?} got={:?}",
            core.store.values(&["Device.SoftwareModules.ExecutionUnit.".into()]),
            got
        );
    }

    #[test]
    fn logs_are_scrubbed_and_delivered_only_to_log_consumers() {
        let (mut core, [one, two], _written) = core("logs");
        let defs = vec![Def::config("Device.Name", Kind::Secret { max: 64 }, "s3cr3t-pass")];
        core.handle(Event::Said(0, Say::Own { defs, first_rows: vec![] }));
        core.handle(Event::Log { source: "usp".into(), time: 100, line: "auth failed for s3cr3t-pass".into() });
        assert!(one.try_iter().all(|h| !matches!(h, Hear::Log { .. })));
        assert!(two.try_iter().all(|h| !matches!(h, Hear::Log { .. })));
        assert_eq!(core.early_logs.len(), 1);
        core.managers[1].logs = true;
        core.handle(Event::Said(1, Say::Own { defs: vec![], first_rows: vec![] }));
        let got: Vec<_> = two
            .try_iter()
            .filter_map(|h| if let Hear::Log { source, time, line } = h { Some((source, time, line)) } else { None })
            .collect();
        assert_eq!(got, vec![("usp".into(), 100, "auth failed for [redacted]".into())]);
        core.handle(Event::Log { source: "wifi".into(), time: 101, line: "ok s3cr3t-pass".into() });
        assert!(one.try_iter().all(|h| !matches!(h, Hear::Log { .. })));
        let got2: Vec<_> = two
            .try_iter()
            .filter_map(|h| if let Hear::Log { source, time, line } = h { Some((source, time, line)) } else { None })
            .collect();
        assert_eq!(got2, vec![("wifi".into(), 101, "ok [redacted]".into())]);
    }

    #[test]
    fn a_failing_manager_is_given_longer_each_time() {
        assert_eq!(pause(0), Duration::ZERO);
        assert_eq!(pause(1), Duration::from_millis(100));
        assert_eq!(pause(40), LONGEST_PAUSE);
    }

    #[test]
    fn dry_run_validation_checks_without_saving_announcing_or_proving_trials() {
        let (mut core, [one, two], written) = core("dry-run");
        core.managers[0].owns = paths(&["Device.Wan."]);
        core.managers[0].link = Link::All(true);
        core.managers[0].checks = true;
        core.managers[1].owns = paths(&["Device.Speed"]);
        core.managers[1].checks = true;
        core.managers[1].commits = true;
        core.managers.push(Manager {
            name: "three".into(),
            owns: paths(&["Device.Lamp"]),
            reads: paths(&["Device."]),
            checks: true,
            ..Manager::default()
        });
        core.started.push(None);
        core.failures.push(0);
        let (q3, three) = sync_channel(QUEUE);
        core.running
            .insert(2, Running { stream: UnixStream::pair().unwrap().0, queue: q3, watches: paths(&["Device."]) });
        core.handle(Event::Said(
            0,
            Say::Own { defs: vec![Def::config("Device.Wan.Vlan", Kind::Uint, "1")], first_rows: vec![] },
        ));
        core.handle(Event::Said(
            1,
            Say::Own { defs: vec![Def::config("Device.Speed", Kind::Uint, "10")], first_rows: vec![] },
        ));
        core.handle(Event::Said(
            2,
            Say::Own { defs: vec![Def::config("Device.Lamp", Kind::Uint, "0")], first_rows: vec![] },
        ));
        one.try_iter().for_each(drop);
        two.try_iter().for_each(drop);
        three.try_iter().for_each(drop);

        let validated = |heard: &Receiver<Hear>| {
            heard.try_iter().find_map(|h| {
                if let Hear::Validated { id, valid, managers, reachability_trial, refusals } = h {
                    Some((id, valid, managers, reachability_trial, refusals))
                } else {
                    None
                }
            })
        };
        let check_id = |heard: &Receiver<Hear>| {
            heard.try_iter().find_map(|h| if let Hear::Check { id, .. } = h { Some(id) } else { None })
        };

        // 1. Valid non-link dry-run (no reachability trial, no disk write, no Changed).
        core.handle(Event::Said(
            1,
            Say::Validate {
                id: 1,
                ops: vec![Op::Set { path: "Device.Speed".into(), value: "20".into() }],
                layer: Layer::Provider,
            },
        ));
        assert_eq!(validated(&two), Some((1, true, vec!["two".into()], false, vec![])));
        assert_eq!(written.try_iter().count(), 0);
        assert_eq!(values(&one), Vec::<String>::new());

        // 2. Valid link dry-run reports reachability_trial = true and waits for owner check.
        core.handle(Event::Said(
            1,
            Say::Validate {
                id: 2,
                ops: vec![Op::Set { path: "Device.Wan.Vlan".into(), value: "7".into() }],
                layer: Layer::Provider,
            },
        ));
        let cid = check_id(&one).expect("owner asked");
        core.handle(Event::Said(0, Say::Checked { id: cid, wrong: None }));
        assert_eq!(validated(&two), Some((2, true, vec!["one".into()], true, vec![])));
        assert_eq!(written.try_iter().count(), 0);
        assert_eq!(core.store.values(&["Device.Wan.Vlan".into()])["Device.Wan.Vlan"].as_deref(), Some("1"));

        // 3. Multi-manager Check refusals are all collected with mapped op indices.
        let ops = vec![
            Op::Set { path: "Device.Wan.Vlan".into(), value: "8".into() },
            Op::Set { path: "Device.Lamp".into(), value: "9".into() },
        ];
        core.handle(Event::Said(1, Say::Validate { id: 3, ops, layer: Layer::Provider }));
        let c1 = check_id(&one).expect("one asked");
        let c3 = check_id(&three).expect("three asked");
        assert_eq!(c1, c3);
        core.handle(Event::Said(
            0,
            Say::Checked { id: c1, wrong: Some(("Device.Wan.Vlan".into(), "bad vlan".into())) },
        ));
        assert_eq!(validated(&two), None, "waits for all checking managers");
        core.handle(Event::Said(2, Say::Checked { id: c3, wrong: Some(("Device.Lamp".into(), "bad lamp".into())) }));
        let (id, valid, managers, trial, refusals) = validated(&two).expect("validation completed");
        assert_eq!((id, valid, trial), (3, false, false));
        assert!(managers.is_empty());
        assert_eq!(refusals.len(), 2);
        assert_eq!((refusals[0].op, refusals[0].reason, refusals[0].why.as_str()), (0, Reason::Refused, "bad vlan"));
        assert_eq!((refusals[1].op, refusals[1].reason, refusals[1].why.as_str()), (1, Reason::Refused, "bad lamp"));

        // 4. Timeout returns Reason::NoAnswer.
        core.handle(Event::Said(
            1,
            Say::Validate {
                id: 4,
                ops: vec![Op::Set { path: "Device.Wan.Vlan".into(), value: "10".into() }],
                layer: Layer::Provider,
            },
        ));
        let c_late = check_id(&one).unwrap();
        core.handle(Event::Late(c_late));
        let (id, valid, _, _, refusals) = validated(&two).unwrap();
        assert_eq!((id, valid), (4, false));
        assert_eq!(refusals[0].reason, Reason::NoAnswer);
        assert!(refusals[0].why.contains("one"));

        // 5. Dry-run during an active rollback trial does not prove or disturb it.
        core.handle(Event::Said(
            1,
            Say::Commit {
                id: 5,
                ops: vec![Op::Set { path: "Device.Wan.Vlan".into(), value: "5".into() }],
                owner: None,
                layer: Layer::Provider,
                no_trial: false,
            },
        ));
        let c_real = check_id(&one).unwrap();
        core.handle(Event::Said(0, Say::Checked { id: c_real, wrong: None }));
        core.handle(Event::Saved(true));
        assert!(core.store.on_trial());
        core.handle(Event::Said(
            1,
            Say::Validate {
                id: 6,
                ops: vec![Op::Set { path: "Device.Speed".into(), value: "30".into() }],
                layer: Layer::Provider,
            },
        ));
        assert!(core.store.on_trial(), "dry-run must not prove an active trial");
        assert!(core.trial.is_some());
    }

    #[test]
    fn parse_ubi_state_accepts_only_part_and_volume() {
        assert_eq!(parse_ubi_state("ubi:config").unwrap(), ("ubi", "config"));
        assert_eq!(
            parse_ubi_state("NAND simulator partition 6:config").unwrap(),
            ("NAND simulator partition 6", "config")
        );
        for bad in ["", "ubi", "ubi:", ":config", "ubi:a:b"] {
            assert!(parse_ubi_state(bad).is_err(), "{bad} should fail");
        }
    }

    #[test]
    fn local_break_glass_commit_skips_reachability_trial() {
        let (mut core, _heard, _written) = on_trial("local-break-glass");

        // Regular commit on a link path starts a reachability trial.
        vlan(&mut core, 1, "10");
        assert!(core.store.on_trial(), "regular link commit should start a trial");

        // Break-glass local commit clears any pending trial and does not start a new one.
        let op = Op::Set { path: "Device.Wan.Vlan".into(), value: "20".into() };
        core.handle(Event::Said(
            1,
            Say::Commit { id: 2, ops: vec![op], owner: None, layer: Layer::Provider, no_trial: true },
        ));
        core.handle(Event::Saved(true));
        assert!(!core.store.on_trial(), "local break-glass commit must skip reachability trial");
        assert_eq!(is(&core), "20");

        // A subsequent fresh local break-glass commit on a link path also skips the trial.
        let op = Op::Set { path: "Device.Wan.Vlan".into(), value: "30".into() };
        core.handle(Event::Said(
            1,
            Say::Commit { id: 3, ops: vec![op], owner: None, layer: Layer::Provider, no_trial: true },
        ));
        core.handle(Event::Saved(true));
        core.handle(Event::Saved(true));
        assert!(!core.store.on_trial());
        assert_eq!(is(&core), "30");
    }

    #[test]
    fn runtime_state_saves_once_per_change_and_replays_on_own() {
        let (mut core, heard, written) = on_trial("runtime-replay");
        core.handle(Event::Said(0, Say::Remember { value: "Device.IP.Interface.2.=2001:db8:1:2::\n".into() }));
        let _first = written.recv_timeout(Duration::from_secs(1)).expect("first save");
        core.handle(Event::Saved(true));
        // Repeating the identical value triggers no second write.
        core.handle(Event::Said(0, Say::Remember { value: "Device.IP.Interface.2.=2001:db8:1:2::\n".into() }));
        assert!(written.try_recv().is_err(), "duplicate runtime value must not trigger write");
        // Re-registering the manager replays Hear::Remembered.
        core.handle(Event::Said(0, Say::Own { defs: Vec::new(), first_rows: Vec::new() }));
        let mut saw = false;
        while let Ok(msg) = heard[0].try_recv() {
            if matches!(msg, Hear::Remembered { ref value } if value == "Device.IP.Interface.2.=2001:db8:1:2::\n") {
                saw = true;
            }
        }
        assert!(saw, "expected Hear::Remembered on Say::Own");
    }

    #[test]
    fn reads_secrets_grants_explicit_secret_access_only() {
        let (mut core, [one, two], _written) = core("reads-secrets");
        core.managers[0].owns = paths(&["Device.WiFi.AccessPoint."]);
        let defs =
            vec![Def::config("Device.WiFi.AccessPoint.{i}.Security.KeyPassphrase", Kind::Secret { max: 63 }, "")];
        core.handle(Event::Said(0, Say::Own { defs, first_rows: vec![] }));
        let add = Op::Add {
            table: "Device.WiFi.AccessPoint.".into(),
            number: None,
            values: [("Security.KeyPassphrase".into(), "hunter2pass".into())].into(),
        };
        core.handle(Event::Said(
            0,
            Say::Commit { id: 1, ops: vec![add], owner: None, layer: Layer::Provider, no_trial: false },
        ));
        core.handle(Event::Saved(true));
        assert!(
            values(&one).contains(&"Device.WiFi.AccessPoint.1.Security.KeyPassphrase=Some(\"hunter2pass\")".into())
        );
        assert!(values(&two).contains(&"Device.WiFi.AccessPoint.1.Security.KeyPassphrase=Some(\"\")".into()));

        core.managers[1].reads_secrets = paths(&["Device.WiFi.AccessPoint."]);
        let set2 =
            Op::Set { path: "Device.WiFi.AccessPoint.1.Security.KeyPassphrase".into(), value: "rotatedpass".into() };
        core.handle(Event::Said(
            0,
            Say::Commit { id: 2, ops: vec![set2], owner: None, layer: Layer::Provider, no_trial: false },
        ));
        core.handle(Event::Saved(true));
        assert!(
            values(&two).contains(&"Device.WiFi.AccessPoint.1.Security.KeyPassphrase=Some(\"rotatedpass\")".into())
        );
    }

    #[test]
    fn agent_mode_stops_agent_off_managers_without_restart() {
        let (mut core, [_one, _two], _written) = core("agent-off");
        core.managers[0].owns = paths(&[MESH_ROLE_PATH]);
        core.managers[1].agent_off = true;
        let defs = vec![Def::config(MESH_ROLE_PATH, Kind::choice(&["Controller", "Agent", "Auto"]), "Controller")];
        core.handle(Event::Said(0, Say::Own { defs, first_rows: vec![] }));
        assert!(core.running.contains_key(&1));

        let op = Op::Set { path: MESH_ROLE_PATH.into(), value: "Agent".into() };
        core.handle(Event::Said(
            0,
            Say::Commit { id: 1, ops: vec![op], owner: None, layer: Layer::Provider, no_trial: false },
        ));
        core.handle(Event::Saved(true));
        assert!(!core.running.contains_key(&1));
        assert!(core.agent_stopped.contains(&1));

        // Event::Gone for an agent-stopped manager must not schedule a crash restart.
        core.handle(Event::Gone(1));
        assert!(core.agent_stopped.contains(&1));
        assert!(!core.running.contains_key(&1));

        // Switching back to Controller clears agent_stopped and resumes.
        let op2 = Op::Set { path: MESH_ROLE_PATH.into(), value: "Controller".into() };
        core.handle(Event::Said(
            0,
            Say::Commit { id: 2, ops: vec![op2], owner: None, layer: Layer::Provider, no_trial: false },
        ));
        core.handle(Event::Saved(true));
        assert!(!core.agent_stopped.contains(&1));
    }

    #[test]
    fn reset_subscriber_and_factory_reset_commands_execute_in_core() {
        let (mut core, [_one, two], written) = core("resets");
        core.managers[0].owns = paths(&["Device.DeviceInfo.", RESET_SUBSCRIBER, FACTORY_RESET]);
        core.managers[1].commits = true;
        let defs = vec![
            Def::config("Device.DeviceInfo.FriendlyName", Kind::Text { max: 32 }, "default"),
            Def::status(RESET_SUBSCRIBER, Kind::Command { input: vec![], output: vec![], longest: 0, sync: true }),
            Def::status(FACTORY_RESET, Kind::Command { input: vec![], output: vec![], longest: 0, sync: true }),
        ];
        core.store.model(vec![FirstRow {
            table: "Device.DeviceInfo.".into(),
            number: None,
            place: None,
            values: [("FriendlyName".into(), "isp-home".into())].into(),
        }]);
        core.handle(Event::Said(0, Say::Own { defs, first_rows: vec![] }));
        core.store.first().unwrap();
        let _ = core.store.unsaved();
        let _ = written.try_iter().count();

        // Subscriber overrides FriendlyName.
        core.handle(Event::Said(
            1,
            Say::Commit {
                id: 1,
                ops: vec![Op::Set { path: "Device.DeviceInfo.FriendlyName".into(), value: "sub-home".into() }],
                owner: None,
                layer: Layer::Subscriber,
                no_trial: false,
            },
        ));
        let _ = written.recv_timeout(Duration::from_secs(1)).unwrap();
        core.handle(Event::Saved(true));
        assert_eq!(
            core.store.values(&["Device.DeviceInfo.FriendlyName".into()])["Device.DeviceInfo.FriendlyName"].as_deref(),
            Some("sub-home")
        );
        two.try_iter().for_each(drop);

        // ResetSubscriberSettings() reverts to isp-home.
        core.handle(Event::Said(1, Say::Run { id: 10, path: RESET_SUBSCRIBER.into(), values: BTreeMap::new() }));
        let _ = written.recv_timeout(Duration::from_secs(1)).unwrap();
        core.handle(Event::Saved(true));
        let ran_reset = two.try_iter().any(|h| matches!(h, Hear::Ran { id: 10, wrong: None, .. }));
        assert!(ran_reset, "expected ResetSubscriberSettings() to succeed");
        assert_eq!(
            core.store.values(&["Device.DeviceInfo.FriendlyName".into()])["Device.DeviceInfo.FriendlyName"].as_deref(),
            Some("isp-home")
        );

        // Provider edits FriendlyName, then FactoryReset() wipes back to isp-home.
        core.handle(Event::Said(
            1,
            Say::Commit {
                id: 2,
                ops: vec![Op::Set { path: "Device.DeviceInfo.FriendlyName".into(), value: "prov-edit".into() }],
                owner: None,
                layer: Layer::Provider,
                no_trial: false,
            },
        ));
        let _ = written.recv_timeout(Duration::from_secs(1)).unwrap();
        core.handle(Event::Saved(true));
        two.try_iter().for_each(drop);

        core.handle(Event::Said(1, Say::Run { id: 11, path: FACTORY_RESET.into(), values: BTreeMap::new() }));
        let _ = written.recv_timeout(Duration::from_secs(1)).unwrap();
        core.handle(Event::Saved(true));
        let ran_factory = two.try_iter().any(|h| matches!(h, Hear::Ran { id: 11, wrong: None, .. }));
        assert!(ran_factory, "expected FactoryReset() to succeed");
        assert_eq!(
            core.store.values(&["Device.DeviceInfo.FriendlyName".into()])["Device.DeviceInfo.FriendlyName"].as_deref(),
            Some("isp-home")
        );
    }
}

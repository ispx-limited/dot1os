//! What the gateway should do and what it is doing.
//!
//! Configuration changes only through `commit`, which applies as a whole or
//! not at all, and is on disk before anyone hears of it.

use dot1os_bus::{Def, Gather, Kind, Layer, Op, Reason, Refusal, is_instance, rows, template, under};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

const COMMITS_KEPT: usize = 20;
const MAX_COMMIT_PATHS: usize = 32;
const MAX_COMMIT_HISTORY_BYTES: usize = 8 * 1024;
const OPS_IN_A_COMMIT: usize = 256;
const ROWS_IN_A_TABLE: usize = 64;
const MAX_APP_ROWS: usize = 64;
const MAX_APP_BYTES: usize = 64 * 1024;
const MAX_SUBSCRIBER_ROWS: usize = 128;
const MAX_SUBSCRIBER_OVERRIDES: usize = 256;
const MAX_SUBSCRIBER_BYTES: usize = 64 * 1024;
const MAX_RUNTIME_BYTES: usize = 4096;
const MAX_RUNTIME_TOTAL: usize = 32 * 1024;

pub type Changes = BTreeMap<String, Option<String>>;

/// Tracks rows created and prior values modified by one app so uninstall can revert cleanly.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct AppWrites {
    #[serde(default)]
    rows: BTreeSet<String>,
    #[serde(default)]
    prior: BTreeMap<String, Option<String>>,
}

/// Tracks subscriber-created rows and subscriber overrides over provider/image defaults.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct SubscriberLayer {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    rows: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    overrides: BTreeMap<String, Option<String>>,
}

impl SubscriberLayer {
    fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.overrides.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Commit {
    pub number: u64,
    pub unix_time: u64,
    pub author: String,
    /// Deduplicated paths touched by this commit (no values or secrets).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Legacy op list retained only for deserializing older saved configs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<Op>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Config {
    values: BTreeMap<String, String>,
    rows: BTreeSet<String>,
    /// Where the hardware is that a row stands for.
    #[serde(default)]
    places: BTreeMap<String, String>,
    /// The next instance number for each table. Numbers are not used twice, so
    /// a controller that remembers an old one never reaches a different row.
    next: BTreeMap<String, u32>,
    commits: VecDeque<Commit>,
    last_commit: u64,
    /// What came with the image. A gateway that has nothing saved has this from the start. Without it, it is from before
    /// this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    defaults: Option<Defaults>,
    /// The last one with which the controller was reached, while it is not known whether it can
    /// be with this one. A gateway that starts with both takes this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<Box<Config>>,
    /// Per-app provenance for rows created and prior parameter values modified by apps.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    app_writes: BTreeMap<String, AppWrites>,
    /// Subscriber-owned rows and overrides preserved across reboots, upgrades, and UI uninstalls.
    #[serde(default, skip_serializing_if = "SubscriberLayer::is_empty")]
    subscriber: SubscriberLayer,
    /// Small per-manager runtime state kept across restarts and never reverted by trials.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    runtime: BTreeMap<String, String>,
}

/// What an image brought, so that the next one can bring something else.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Defaults {
    /// Its rows. One of these that is not there was deleted by somebody, and does not come back.
    rows: BTreeSet<String>,
    /// The fields that nobody has set since, whatever is in them.
    untouched: BTreeSet<String>,
    /// Rows that an image took away again. They can come back with their number, such as when the gateway goes back to
    /// the image from before.
    #[serde(default)]
    dropped: BTreeSet<String>,
}

impl Config {
    /// Somebody decided about these, and the next image does not.
    fn touch(&mut self, op: &Op, layer: Layer) {
        if layer != Layer::Provider {
            return;
        }
        let Some(defaults) = &mut self.defaults else { return };
        match op {
            Op::Set { path, .. } => drop(defaults.untouched.remove(path)),
            Op::Delete { path } => defaults.untouched.retain(|field| !under(field, path)),
            Op::Add { .. } | Op::RevertOwner { .. } | Op::ResetSubscriber => {}
        }
    }

    /// Notes where the hardware of a row is, in the one before as well.
    fn stands_for(&mut self, row: &str, place: &str) {
        if self.rows.contains(row) {
            self.places.insert(row.into(), place.into());
        }
        if let Some(before) = &mut self.before {
            before.stands_for(row, place);
        }
    }
}

/// One of the rows that a gateway starts with, by its model or its provider, or the fields of an object that there is one of.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirstRow {
    pub table: String,
    /// The number that the row has on every gateway of this model. Numbers may have gaps, and
    /// say nothing about what is in the row.
    #[serde(default)]
    pub number: Option<u32>,
    /// For a part of the hardware: where it is, as Linux has it.
    #[serde(default)]
    pub place: Option<String>,
    #[serde(default)]
    pub values: BTreeMap<String, String>,
}

impl FirstRow {
    fn path(&self) -> Option<String> {
        self.number.map(|number| format!("{}{number}.", self.table))
    }
}

pub struct Store {
    config: Config,
    /// A commit on its way to the disk.
    waiting: Option<Config>,
    unsaved: bool,
    defs: BTreeMap<String, Def>,
    status: BTreeMap<String, String>,
    /// What is in use, where that is not what the configuration asks for.
    in_use: BTreeMap<String, String>,
    /// How many rows each table has.
    counts: BTreeMap<String, String>,
    /// What the model says, which stays true of its hardware for as long as it lives.
    model: Vec<FirstRow>,
    /// Whether it went back to the configuration before, and `before` is the one that failed.
    back: bool,
    /// What was undone because the gateway started in the middle of a trial.
    undone: Vec<String>,
}

impl Store {
    pub fn open(directory: &Path) -> io::Result<Store> {
        fs::create_dir_all(directory)?;
        let mut config = Config::default();
        for name in ["config.json", "config.previous.json"] {
            match fs::read(directory.join(name)) {
                Ok(text) => match serde_json::from_slice(&text) {
                    Ok(found) => {
                        config = found;
                        break;
                    }
                    Err(error) => eprintln!("core: {name} is damaged: {error}"),
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(Store {
            config,
            waiting: None,
            unsaved: false,
            defs: BTreeMap::new(),
            status: BTreeMap::new(),
            in_use: BTreeMap::new(),
            counts: BTreeMap::new(),
            model: Vec::new(),
            back: false,
            undone: Vec::new(),
        }
        .settled())
    }

    /// The same from what was saved as one piece. A gateway that cannot read its
    /// configuration starts with none, because one that does not start is worse.
    pub fn read(saved: Option<&[u8]>) -> Store {
        let config = saved.map(serde_json::from_slice).transpose().unwrap_or_else(|error| {
            eprintln!("core: the configuration cannot be read: {error}");
            None
        });
        let config = config.unwrap_or_default();
        Store {
            config,
            waiting: None,
            unsaved: false,
            defs: BTreeMap::new(),
            status: BTreeMap::new(),
            in_use: BTreeMap::new(),
            counts: BTreeMap::new(),
            model: Vec::new(),
            back: false,
            undone: Vec::new(),
        }
        .settled()
    }

    /// A gateway that stopped in the middle of a trial starts with what is known to work.
    fn settled(mut self) -> Store {
        if self.config == Config::default() {
            self.config.defaults = Some(Defaults::default());
        }
        if self.config.before.is_some() {
            self.undone = self.swap().into_keys().collect();
            self.prove();
            let undone = self.undone.clone();
            self.keep_reverted(&undone);
        }
        migrate_legacy_endpoints(&mut self.config);
        self
    }

    /// Marks paths reverted by a failed reachability trial as decided so subsequent boots do not re-apply them.
    pub fn keep_reverted(&mut self, paths: &[String]) {
        let Some(defaults) = &mut self.config.defaults else { return };
        let mut changed = false;
        for path in paths {
            changed |= defaults.untouched.remove(path);
            if let Some(row) = parent_row(path)
                && self.config.rows.contains(&row)
            {
                changed |= defaults.rows.remove(&row);
            }
        }
        if changed {
            self.unsaved = true;
        }
    }

    /// When the last commit was made, by the clock as it was then.
    pub fn last_commit(&self) -> Duration {
        Duration::from_secs(self.config.commits.iter().map(|commit| commit.unix_time).max().unwrap_or(0))
    }

    /// What was undone at the start, once.
    pub fn undone(&mut self) -> Vec<String> {
        std::mem::take(&mut self.undone)
    }

    /// Whether the controller has still to be reached with this configuration.
    pub fn on_trial(&self) -> bool {
        self.config.before.is_some()
    }

    /// Whether this is the older one, because the newer one did not reach the controller.
    pub fn is_back(&self) -> bool {
        self.back
    }

    /// Goes from the one on trial to the one before it, or the other way round, and returns
    /// what is different.
    pub fn swap(&mut self) -> Changes {
        let Some(other) = self.config.before.take() else { return Changes::new() };
        let mut other = *other;
        // Numbers are not used twice, whatever becomes of the rows.
        for (table, next) in &self.config.next {
            let own = other.next.entry(table.clone()).or_insert(1);
            *own = (*own).max(*next);
        }
        (other.commits, other.last_commit) = (std::mem::take(&mut self.config.commits), self.config.last_commit);
        other.runtime = std::mem::take(&mut self.config.runtime);
        let one = |path: &String| (path.clone(), other.values.get(path).cloned());
        let mut changes = Vec::new();
        for path in self.config.values.keys().filter(|path| self.config.values.get(*path) != other.values.get(*path)) {
            changes.push(one(path));
        }
        changes.extend(other.values.keys().filter(|path| !self.config.values.contains_key(*path)).map(one));
        let left = std::mem::replace(&mut self.config, other);
        self.config.before = Some(Box::new(left));
        // What went back is kept, and after that only what is proven.
        self.unsaved |= !self.back;
        self.back = !self.back;
        let changes = changes.into_iter().gather();
        self.changed(&changes);
        changes
    }

    /// The controller was reached. What is in use is good, and the other one is forgotten.
    pub fn prove(&mut self) {
        if self.config.before.take().is_none() {
            return;
        }
        if std::mem::take(&mut self.back) {
            self.config.last_commit += 1;
            let (number, unix_time) = (self.config.last_commit, now());
            self.config.commits.push_back(Commit {
                number,
                unix_time,
                author: "the undo".into(),
                paths: Vec::new(),
                ops: Vec::new(),
            });
            trim_commits(&mut self.config.commits);
        }
        self.unsaved = true;
    }

    /// The bytes to keep. One that failed is not among them.
    fn encoded(&self, config: &Config) -> Vec<u8> {
        if self.back { encode(&Config { before: None, ..config.clone() }) } else { encode(config) }
    }

    /// Returns the small runtime-state record persisted for `owner`.
    pub fn remembered(&self, owner: &str) -> Option<&str> {
        self.config.runtime.get(owner).map(String::as_str)
    }

    /// Stores a small runtime-state record for `owner`, marking flash dirty only when it changes.
    pub fn remember(&mut self, owner: &str, value: String) -> bool {
        if value.len() > MAX_RUNTIME_BYTES {
            eprintln!("core: {owner} runtime state exceeds {MAX_RUNTIME_BYTES} bytes");
            return false;
        }
        let current = self.config.runtime.get(owner).map(String::as_str).unwrap_or("");
        if current == value {
            return false;
        }
        let total: usize =
            self.config.runtime.iter().filter(|(k, _)| k.as_str() != owner).map(|(k, v)| k.len() + v.len()).sum();
        if !value.is_empty() && total + owner.len() + value.len() > MAX_RUNTIME_TOTAL {
            eprintln!("core: runtime state total exceeds {MAX_RUNTIME_TOTAL} bytes");
            return false;
        }
        if value.is_empty() {
            self.config.runtime.remove(owner);
            if let Some(waiting) = &mut self.waiting {
                waiting.runtime.remove(owner);
            }
        } else {
            self.config.runtime.insert(owner.into(), value.clone());
            if let Some(waiting) = &mut self.waiting {
                waiting.runtime.insert(owner.into(), value);
            }
        }
        self.unsaved = true;
        true
    }

    /// Takes over the parameters a manager answers for, and returns the
    /// configuration it now has. Whether it may is checked before this.
    pub fn own(&mut self, defs: Vec<Def>) -> Changes {
        let mut changes = Changes::new();
        for def in defs {
            if def.writable {
                for path in self.instances(&def.path) {
                    let saved = self.config.values.get(&path).filter(|v| def.kind.accepts(v));
                    changes.insert(path, Some(saved.unwrap_or(&def.default).clone()));
                }
            }
            self.defs.insert(def.path.clone(), def);
        }
        changes
    }

    /// Adds the rows a new gateway starts with. Does nothing to a table that
    /// has ever had a row, so one that was deleted stays deleted.
    ///
    /// They count at once and are saved when there is time. If the power goes
    /// first, they are made again.
    pub fn first_rows(&mut self, owner: &str, rows: Vec<Op>) -> Changes {
        let new = rows
            .into_iter()
            .filter(|op| matches!(op, Op::Add { table, .. } if !self.config.next.contains_key(table)))
            .collect::<Vec<_>>();
        if new.is_empty() {
            return Changes::new();
        }
        self.add_quietly(owner, new)
    }

    /// Adds rows that nobody asked for. They count at once and are saved when there is time.
    fn add_quietly(&mut self, author: &str, rows: Vec<Op>) -> Changes {
        match self.next(&self.config, author, rows.clone(), false, None, Layer::Provider) {
            Ok((mut config, _, mut changes, deleted)) => {
                // Whichever of the two it will be, the hardware is the same.
                if let Some(before) = config.before.take() {
                    let same = self
                        .next(&before, author, rows.clone(), false, None, Layer::Provider)
                        .map(|(before, _, _, _)| before);
                    config.before = Some(same.map_or(before, Box::new));
                }
                self.config = config;
                self.unsaved = true;
                // A commit that is being saved was made without them.
                if let Some(waiting) = &self.waiting {
                    self.waiting = self
                        .next(waiting, author, rows, false, None, Layer::Provider)
                        .ok()
                        .map(|(config, _, _, _)| config);
                }
                if !deleted.is_empty() {
                    changes.extend(self.withdraw(&deleted));
                }
                changes
            }
            Err(refusal) => {
                eprintln!("core: rows of {author} are refused: {refusal:?}");
                Changes::new()
            }
        }
    }

    /// Takes in what the model says.
    pub fn model(&mut self, rows: Vec<FirstRow>) {
        self.model = rows;
    }

    /// The number for a part of the hardware: what the model gives it, or else the lowest that
    /// is free and is not kept for a part which has not been found yet.
    fn number(&self, table: &str, about: Option<&FirstRow>) -> u32 {
        let there = |number: u32| self.config.rows.contains(&format!("{table}{number}."));
        let kept = |number: u32| self.model.iter().any(|row| row.table == table && row.number == Some(number));
        let given = about.and_then(|row| row.number).filter(|number| *number > 0 && !there(*number));
        given.or_else(|| (1..).find(|number| !there(*number) && !kept(*number))).unwrap_or(u32::MAX)
    }

    /// The row for a part of the hardware, which is made when it is seen for the first time.
    pub fn found(&mut self, author: &str, table: &str, place: &str) -> (Option<String>, Changes) {
        let known = |config: &Config| {
            let mut places = config.places.iter();
            places.find(|(row, at)| table_of(row) == table && *at == place).map(|(row, _)| row.clone())
        };
        if !self.is_hardware(table) {
            return (None, Changes::new());
        }
        if let Some(row) = known(&self.config) {
            return (Some(row), Changes::new());
        }
        let about = self.model.iter().find(|row| row.table == table && row.place.as_deref() == Some(place)).cloned();
        let number = self.number(table, about.as_ref());
        let mut values = about.map(|row| row.values).unwrap_or_default();
        let field = self.place_field(table).unwrap_or_default();
        values.entry(field).or_insert_with(|| format!("cpe-{place}").chars().take(64).collect());
        let changes = self.add_quietly(author, vec![Op::Add { table: table.into(), number: Some(number), values }]);
        let row = format!("{table}{number}.");
        let fields = self.fields(&row);
        for config in [Some(&mut self.config), self.waiting.as_mut()].into_iter().flatten() {
            if let Some(defaults) = &mut config.defaults {
                defaults.untouched.extend(fields.iter().cloned());
            }
        }
        for config in [Some(&mut self.config), self.waiting.as_mut()].into_iter().flatten() {
            config.stands_for(&row, place);
        }
        (known(&self.config), changes)
    }

    /// Whether the rows of this table stand for parts of the hardware.
    fn is_hardware(&self, table: &str) -> bool {
        self.place_field(table).is_some()
    }

    /// The field that says where the hardware of a row is. Most tables call it `Alias`.
    fn place_field(&self, table: &str) -> Option<String> {
        let row = format!("{}{{i}}.", template(table));
        let names = self.columns(table).into_iter().filter(|def| def.kind == Kind::Place);
        names.filter_map(|def| def.path.strip_prefix(&row)).find(|name| !name.contains('.')).map(String::from)
    }

    /// Whether only the hardware or the model decides about this.
    fn is_fixed(&self, op: &Op) -> bool {
        match op {
            Op::Add { table, number, .. } => number.is_some() || self.is_hardware(table),
            Op::Delete { path } => self.is_hardware(&table_of(path)),
            Op::Set { path, .. } => self.defs.get(&template(path)).is_some_and(|def| def.kind == Kind::Place),
            Op::RevertOwner { .. } | Op::ResetSubscriber => false,
        }
    }

    /// Brings what comes with the image, all or none of it. It waits until every table is there, because managers start
    /// in any order. `None` is not yet.
    ///
    /// A gateway that is new gets everything. On one that is in use a field that nobody has set follows the image, and so does
    /// a row that nobody has changed, also when it is no longer in the image. What somebody set or deleted stays as it is.
    #[cfg(test)]
    pub fn first(&mut self) -> Option<Changes> {
        self.first_checked(|_| false)
    }

    /// Like `first`, but starts a reachability trial when an already-managed gateway receives
    /// image-default changes that `may_cut_off` flags as able to break controller connectivity.
    pub fn first_checked(&mut self, may_cut_off: impl FnOnce(&Changes) -> bool) -> Option<Changes> {
        let known = |row: &FirstRow| {
            let columns = self.columns(&row.table);
            let field = |name: &String| columns.iter().any(|def| def.path.ends_with(&format!("{{i}}.{name}")));
            self.is_single(row) || !columns.is_empty() && row.values.keys().all(field)
        };
        if !self.model.iter().all(known) {
            return None;
        }
        let (hardware, others): (Vec<_>, Vec<_>) =
            self.model.clone().into_iter().partition(|row| self.is_hardware(&row.table));
        let mut changes = Changes::new();
        let mut parts = Vec::new();
        for row in hardware {
            match &row.place {
                Some(place) => {
                    let (at, new) = self.found("the model", &row.table, place);
                    changes.extend(new);
                    parts.extend(at.map(|at| (at, row.values)));
                }
                None => eprintln!("core: a row of the model for {} does not say its place", row.table),
            }
        }
        let (single, rows): (Vec<_>, Vec<_>) = others.into_iter().partition(|row| self.is_single(row));
        let single = single.into_iter().flat_map(|FirstRow { table, values, .. }| {
            values.into_iter().map(move |(name, value)| (format!("{table}{name}"), value))
        });
        let single = single.collect::<BTreeMap<_, _>>();

        let was = self.config.defaults.clone();
        let mut now = was.clone().unwrap_or_default();
        if was.is_none() {
            // From before this was kept, so nobody knows what was changed, and all of it counts as if it was. It gets no
            // more rows in a table that it uses, because it may have its own way to do the same.
            let had = |row: &&FirstRow| self.config.next.contains_key(&row.table);
            now.rows = rows.iter().filter(had).filter_map(FirstRow::path).collect();
        }
        let mut ops = Vec::new();
        let mut sub_updates: BTreeMap<String, Option<String>> = BTreeMap::new();
        for row in &rows {
            let Some(path) = row.path() else {
                // One without a number is for a gateway that is new.
                if was.as_ref().is_some_and(|was| was.rows.is_empty()) && !self.config.next.contains_key(&row.table) {
                    ops.push(Op::Add { table: row.table.clone(), number: None, values: row.values.clone() });
                }
                continue;
            };
            if self.config.rows.contains(&path) {
                ops.extend(self.follow(&path, &row.values, &now, &mut sub_updates));
            } else if !now.rows.contains(&path)
                && (now.dropped.remove(&path)
                    || self.config.next.get(&row.table).is_none_or(|next| row.number >= Some(*next)))
            {
                ops.push(Op::Add { table: row.table.clone(), number: row.number, values: row.values.clone() });
                now.untouched.extend(self.fields(&path));
                now.rows.insert(path);
            }
        }
        for (path, values) in &parts {
            ops.extend(self.follow(path, values, &now, &mut sub_updates));
        }
        for (path, value) in &single {
            let current = self.config.values.get(path);
            if let Some(existing_prior) = self.config.subscriber.overrides.get(path) {
                if now.untouched.contains(path) || existing_prior.is_none() {
                    now.untouched.insert(path.clone());
                    if existing_prior.as_deref() != Some(value.as_str()) {
                        sub_updates.insert(path.clone(), Some(value.clone()));
                    }
                }
                continue;
            }
            if current.is_none() || now.untouched.contains(path) {
                now.untouched.insert(path.clone());
                if current != Some(value) {
                    ops.push(Op::Set { path: path.clone(), value: value.clone() });
                }
            }
        }
        // What is no longer in the image. A single value goes back to what it is without one.
        for path in now.untouched.iter().filter(|path| parent_row(path).is_none() && !single.contains_key(*path)) {
            let first = self.defs.get(path).map(|def| &def.default);
            if let Some(value) = first {
                if let Some(existing_prior) = self.config.subscriber.overrides.get(path) {
                    if existing_prior.as_deref() != Some(value.as_str()) {
                        sub_updates.insert(path.clone(), Some(value.clone()));
                    }
                } else if self.config.values.get(path) != Some(value) {
                    ops.push(Op::Set { path: path.clone(), value: value.clone() });
                }
            }
        }
        let stay = rows.iter().filter_map(FirstRow::path).collect::<BTreeSet<_>>();
        let gone = self.no_longer(&now, &stay, &ops);
        now.rows.retain(|row| !gone.contains(row));
        now.dropped.extend(gone.iter().cloned());
        now.untouched.retain(|path| !gone.iter().any(|row| under(path, row)));
        // One that is inside another goes with it.
        let outer = |row: &&String| !gone.iter().any(|other| other != *row && under(row, other));
        ops.extend(gone.iter().filter(outer).map(|path| Op::Delete { path: path.clone() }));

        let had_external_controller =
            self.config.rows.iter().any(|row| is_external_controller(row, &self.config.values));
        let prior =
            (had_external_controller && !ops.is_empty() && self.config.before.is_none()).then(|| self.config.clone());
        let mut trial_started = false;
        if !ops.is_empty() {
            let last = self.config.last_commit;
            changes.extend(self.add_quietly("the image", ops));
            if self.config.last_commit == last {
                // It was refused, and says why. Nothing is noted of what is not there.
                return Some(changes);
            }
            if let Some(prior) = prior
                && may_cut_off(&changes)
            {
                self.config.before = Some(Box::new(prior));
                trial_started = true;
            }
        }
        if !sub_updates.is_empty() {
            for config in [Some(&mut self.config), self.waiting.as_mut()].into_iter().flatten() {
                for (path, val) in &sub_updates {
                    if config.subscriber.overrides.contains_key(path) {
                        config.subscriber.overrides.insert(path.clone(), val.clone());
                    }
                }
            }
            self.unsaved = true;
        }
        if was.as_ref() != Some(&now) {
            for config in [Some(&mut self.config), self.waiting.as_mut()].into_iter().flatten() {
                config.defaults = Some(now.clone());
            }
            self.unsaved = true;
        }
        if trial_started {
            self.unsaved = true;
        }
        Some(changes)
    }

    /// The fields of a row that can be set, but for the one that says which hardware it is.
    fn fields(&self, row: &str) -> Vec<String> {
        let object = template(row);
        let names = self.defs.range(object.clone()..).map_while(|(path, def)| Some((path.strip_prefix(&object)?, def)));
        let own = names.filter(|(name, def)| def.writable && def.kind != Kind::Place && !name.contains("{i}"));
        own.map(|(name, _)| format!("{row}{name}")).collect()
    }

    /// What there is to set so that a row is as the image has it, where nobody has set it.
    fn follow(
        &self,
        row: &str,
        values: &BTreeMap<String, String>,
        now: &Defaults,
        sub_updates: &mut BTreeMap<String, Option<String>>,
    ) -> Vec<Op> {
        let wanted = |path: String| {
            if !now.untouched.contains(&path) {
                return None;
            }
            let first = || self.defs.get(&template(&path)).map(|def| &def.default);
            let value = values.get(&path[row.len()..]).or_else(first)?.clone();
            if let Some(existing_prior) = self.config.subscriber.overrides.get(&path) {
                if existing_prior.as_deref() != Some(value.as_str()) {
                    sub_updates.insert(path, Some(value));
                }
                return None;
            }
            (self.config.values.get(&path) != Some(&value)).then_some(Op::Set { path, value })
        };
        self.fields(row).into_iter().filter_map(wanted).collect()
    }

    /// The rows of earlier images that are not in this one, that nobody has changed, and that nothing which stays points at.
    fn no_longer(&self, now: &Defaults, stay: &BTreeSet<String>, ops: &[Op]) -> BTreeSet<String> {
        let untouched = |row: &String| {
            let inside = |path: &&String| under(path, row);
            if self.config.subscriber.rows.iter().any(|r| under(r, row))
                || self.config.subscriber.overrides.keys().any(|p| under(p, row))
            {
                return false;
            }
            // Whatever is in it goes with it, so that has to be from an image as well.
            self.config.rows.iter().filter(inside).all(|one| now.rows.contains(one) && !stay.contains(one))
                && self.config.values.keys().filter(inside).all(|path| {
                    now.untouched.contains(path) || self.defs.get(&template(path)).is_none_or(|def| !def.writable)
                })
        };
        let there = |row: &&String| self.config.rows.contains(*row) && !stay.contains(*row);
        let mut gone = now.rows.iter().filter(there).filter(|row| untouched(row)).cloned().collect::<BTreeSet<_>>();
        if gone.is_empty() {
            return gone;
        }
        // Never orphan a managed gateway by dropping the last enabled external controller.
        const CONTROLLERS: &str = "Device.LocalAgent.Controller.";
        let existing_external: Vec<String> =
            self.config.rows.iter().filter(|row| is_external_controller(row, &self.config.values)).cloned().collect();
        if !existing_external.is_empty() {
            let has_remaining_external = existing_external.iter().any(|row| !gone.contains(row))
                || ops.iter().any(|op| matches!(op, Op::Add { table, values, .. } if table == CONTROLLERS && is_external_controller_fields(values)));
            if !has_remaining_external {
                gone.retain(|row| !existing_external.iter().any(|ctrl| under(row, ctrl)));
            }
        }
        // Never lock out future OTA upgrades by dropping the last enabled signing key.
        const IMAGE_KEYS: &str = "Device.DeviceInfo.X_ISPX-CO_ImageKey.";
        let existing_keys: Vec<String> =
            self.config.rows.iter().filter(|row| is_enabled_image_key(row, &self.config.values)).cloned().collect();
        if !existing_keys.is_empty() {
            let has_remaining_key = existing_keys.iter().any(|row| !gone.contains(row))
                || ops.iter().any(|op| matches!(op, Op::Add { table, values, .. } if table == IMAGE_KEYS && is_enabled_image_key_fields(values)));
            if !has_remaining_key {
                gone.retain(|row| !existing_keys.iter().any(|k| under(row, k)));
            }
        }
        // How it will be, to see what still points where.
        let mut values = self.config.values.clone();
        for op in ops {
            match op {
                Op::Set { path, value } => drop(values.insert(path.clone(), value.clone())),
                Op::Add { table, number: Some(number), values: own } => {
                    values.extend(own.iter().map(|(name, value)| (format!("{table}{number}.{name}"), value.clone())));
                }
                _ => {}
            }
        }
        loop {
            let left = values.iter().filter(|(path, _)| !gone.iter().any(|row| under(path, row)));
            let pointed = left.flat_map(|(path, value)| {
                let kind = self.defs.get(&template(path)).map(|def| &def.kind);
                let to = kind.map(|kind| kind.points_at(value)).unwrap_or_default();
                to.into_iter().filter_map(|to| rows::follow(&values, to)).collect::<Vec<_>>()
            });
            let pointed = pointed.collect::<BTreeSet<_>>();
            let before = gone.len();
            gone.retain(|row| !pointed.iter().any(|to| under(to, row) || under(row, to)));
            // One that stays may point at another.
            if gone.len() == before {
                return gone;
            }
        }
    }

    /// Whether these are fields that are in no table, and which exist.
    fn is_single(&self, row: &FirstRow) -> bool {
        let there = |name| self.defs.contains_key(&format!("{}{name}", row.table));
        self.columns(&row.table).is_empty() && !row.values.is_empty() && row.values.keys().all(there)
    }

    /// Records what a manager reports, and returns what is new in it.
    pub fn publish(&mut self, values: BTreeMap<String, String>) -> Changes {
        let mut changes = Changes::new();
        for (path, value) in values {
            let def = self.defs.get(&template(&path)).filter(|def| def.kind.accepts(&value));
            let known = match def {
                Some(def) if def.writable => {
                    let there = parent_row(&path).is_none_or(|row| self.config.rows.contains(&row));
                    there.then_some(&mut self.in_use)
                }
                Some(_) => Some(&mut self.status),
                None => None,
            };
            match known {
                None => eprintln!("core: {path} is not there, or its value is wrong"),
                Some(known) if known.get(&path) == Some(&value) => {}
                Some(known) => {
                    known.insert(path.clone(), value.clone());
                    changes.insert(path, Some(value));
                }
            }
        }
        changes
    }

    /// Notes how many rows these tables have, and returns what is new in it. A table that is
    /// gone, with the row that it was in, is `None`.
    pub fn count(&mut self, tables: impl Iterator<Item = (String, Option<usize>)>) -> Changes {
        let mut changes = Changes::new();
        for (table, count) in tables {
            let (path, count) = (rows::count_of(&table), count.map(|count| count.to_string()));
            if self.counts.get(&path) != count.as_ref() {
                match &count {
                    Some(count) => self.counts.insert(path.clone(), count.clone()),
                    None => self.counts.remove(&path),
                };
                changes.insert(path, count);
            }
        }
        changes
    }

    /// The tables that are directly in this row, or in none if it is empty.
    pub fn tables_in(&self, row: &str) -> Vec<String> {
        let start = template(row);
        let below = self.defs.range(start.clone()..).map(|(path, _)| path).take_while(|path| path.starts_with(&start));
        let tables = below.filter_map(|path| {
            let (table, _) = path.strip_prefix(&start)?.split_once("{i}.")?;
            Some(format!("{row}{table}"))
        });
        tables.gather::<BTreeSet<_>>().into_iter().collect()
    }

    /// Whether there is anything in this row.
    pub fn has_row(&self, row: &str) -> bool {
        let status = self.status.range(row.to_string()..).next().is_some_and(|(path, _)| path.starts_with(row));
        status || self.config.rows.contains(row)
    }

    /// Whether this is an event of the data model, with fields that it has.
    pub fn happens(&self, path: &str, values: &BTreeMap<String, String>) -> bool {
        self.defs.get(&template(path)).is_some_and(|def| match &def.kind {
            Kind::Event(fields) => values.keys().all(|name| fields.contains(name)),
            _ => false,
        })
    }

    /// Whether this command can be done with these fields. If not, why.
    pub fn can_run(&self, path: &str, values: &BTreeMap<String, String>) -> Result<(), String> {
        let Some(Kind::Command { input, .. }) = self.defs.get(&template(path)).map(|def| &def.kind) else {
            return Err("there is no such command".into());
        };
        // `{i}` belongs to the definitions.
        if path.contains('{') || rows::above(path).any(|row| !self.has_row(row)) {
            return Err("there is no such row".into());
        }
        match values.keys().find(|name| !input.contains(&template(name))) {
            Some(name) => Err(format!("it does not take {name}")),
            None => Ok(()),
        }
    }

    /// How many seconds a command asked to be given, or 0 if it did not say.
    pub fn longest(&self, path: &str) -> u32 {
        match self.defs.get(&template(path)).map(|def| &def.kind) {
            Some(Kind::Command { longest, .. }) => *longest,
            _ => 0,
        }
    }

    /// Takes out what a command does not say that it gives.
    pub fn only_output(&self, path: &str, values: &mut BTreeMap<String, String>) {
        if let Some(Kind::Command { output, .. }) = self.defs.get(&template(path)).map(|def| &def.kind) {
            values.retain(|name, _| output.contains(&template(name)));
        }
    }

    /// Whether `path` holds a secret value that must never be exposed in logs or to other managers.
    pub fn is_secret(&self, path: &str) -> bool {
        self.defs.get(&template(path)).is_some_and(|def| matches!(def.kind, Kind::Secret { .. }))
    }

    /// All non-trivial secret values currently held in config or defaults (length >= 4).
    pub fn secret_values(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (path, val) in &self.config.values {
            if self.is_secret(path) && val.len() >= 4 {
                out.push(val.clone());
            }
        }
        for def in self.defs.values() {
            if matches!(def.kind, Kind::Secret { .. }) && def.default.len() >= 4 {
                out.push(def.default.clone());
            }
        }
        out
    }

    /// What one manager is told of a value: its owner what was asked for, and others what is
    /// in use, and nothing of a secret.
    pub fn seen(&self, path: &str, value: &str, owner: bool) -> String {
        let secret = || self.is_secret(path);
        match self.in_use.get(path) {
            Some(_) if owner => {
                let first = || self.defs.get(&template(path)).map(|def| def.default.clone());
                self.config.values.get(path).cloned().or_else(first).unwrap_or_default()
            }
            _ if owner => value.into(),
            _ if secret() => String::new(),
            Some(in_use) => in_use.clone(),
            None => value.into(),
        }
    }

    /// What was in use before a change says nothing about it.
    pub fn changed(&mut self, changes: &Changes) {
        self.in_use.retain(|path, _| !changes.contains_key(path));
    }

    /// Takes away status under these, and returns what is gone.
    pub fn withdraw(&mut self, prefixes: &[String]) -> Changes {
        let gone = self.status.keys().filter(|path| prefixes.iter().any(|prefix| under(path, prefix)));
        let gone = gone.cloned().collect::<Vec<_>>();
        gone.iter().for_each(|path| drop(self.status.remove(path)));
        gone.into_iter().map(|path| (path, None)).gather()
    }

    /// Empty serialized configuration written for `Device.FactoryReset()`.
    pub fn factory_reset_bytes() -> Vec<u8> {
        encode(&Config::default())
    }

    /// Resets in-memory configuration back to `first.json` defaults for non-reboot environments.
    pub fn apply_factory_reset(&mut self) -> Changes {
        let old_values = self.config.values.clone();
        let old_rows = self.config.rows.clone();
        self.config = Config { defaults: Some(Defaults::default()), ..Config::default() };
        self.waiting = None;
        self.in_use.clear();
        self.back = false;
        self.undone.clear();
        self.unsaved = false;
        let _ = self.first_checked(|_| false);
        let mut diff = Changes::new();
        for path in old_values.keys() {
            if !self.config.values.contains_key(path) {
                diff.insert(path.clone(), None);
            }
        }
        for (path, value) in &self.config.values {
            if old_values.get(path) != Some(value) {
                diff.insert(path.clone(), Some(value.clone()));
            }
        }
        let gone_rows: Vec<String> = old_rows.into_iter().filter(|r| !self.config.rows.contains(r)).collect();
        if !gone_rows.is_empty() {
            diff.extend(self.withdraw(&gone_rows));
        }
        diff
    }

    /// Makes a commit, but does not take it into use. The bytes must be on disk
    /// first, and `settle` says how that went. One at a time.
    ///
    /// `may_cut_off` says whether the changes could keep the gateway from its controller. Then
    /// it is on trial, and the last one that is proven is kept beside it.
    pub fn prepare(
        &mut self,
        author: &str,
        ops: Vec<Op>,
        may_cut_off: impl Fn(&Changes) -> bool,
        owner: Option<&str>,
        layer: Layer,
    ) -> Result<Prepared, Refusal> {
        let (mut config, touched, changes, deleted) = self.next(&self.config, author, ops, true, owner, layer)?;
        if config.before.is_none() && may_cut_off(&changes) {
            config.before =
                Some(Box::new(Config { commits: VecDeque::new(), runtime: BTreeMap::new(), ..self.config.clone() }));
        }
        let bytes = encode(&config);
        self.waiting = Some(config);
        Ok(Prepared { touched, changes, deleted, bytes })
    }

    pub fn settle(&mut self, saved: bool) {
        if let Some(config) = self.waiting.take().filter(|_| saved) {
            self.config = config;
        }
    }

    /// The configuration, if there is something in it that is not on disk.
    pub fn unsaved(&mut self) -> Option<Vec<u8>> {
        std::mem::take(&mut self.unsaved).then(|| self.encoded(&self.config))
    }

    /// Whether a subscriber-layer commit may delete `path` (decision 0042).
    fn subscriber_may_delete(config: &Config, path: &str, owner: Option<&str>) -> bool {
        config.subscriber.rows.contains(path)
            || owner.is_some_and(|app| config.app_writes.get(app).is_some_and(|w| w.rows.contains(path)))
    }

    /// The configuration that `ops` make of `config`.
    fn next(
        &self,
        config: &Config,
        author: &str,
        ops: Vec<Op>,
        strict: bool,
        owner: Option<&str>,
        layer: Layer,
    ) -> Result<(Config, Vec<String>, Changes, Vec<String>), Refusal> {
        if ops.len() > OPS_IN_A_COMMIT {
            return Err(Refusal {
                op: OPS_IN_A_COMMIT,
                path: String::new(),
                reason: Reason::TooMany,
                why: String::new(),
            });
        }
        let mut next = config.clone();
        let mut changes = Changes::new();
        let mut touched = Vec::with_capacity(ops.len());
        let mut deleted_rows = BTreeSet::new();
        for (index, op) in ops.iter().enumerate() {
            if strict && self.is_fixed(op) {
                let (Op::Set { path, .. } | Op::Delete { path } | Op::Add { table: path, .. }) = op else {
                    unreachable!()
                };
                let (path, why) = (path.clone(), String::new());
                return Err(Refusal { op: index, path, reason: Reason::NotWritable, why });
            }
            if strict
                && layer == Layer::Subscriber
                && let Op::Delete { path } = op
                && next.rows.contains(path)
                && !Self::subscriber_may_delete(&next, path, owner)
            {
                return Err(Refusal {
                    op: index,
                    path: path.clone(),
                    reason: Reason::PermissionDenied,
                    why: "subscribers may not delete provider-owned rows".into(),
                });
            }
            let old_val = if let Op::Set { path, .. } = op { next.values.get(path).cloned() } else { None };
            let path = self
                .apply(&mut next, op, &mut changes, &mut deleted_rows)
                .map_err(|(path, reason)| Refusal { op: index, path, reason, why: String::new() })?;
            if strict {
                next.touch(op, layer);
                self.track_owner(&mut next, op, &path, old_val, owner, layer);
            }
            touched.push(path);
        }
        if strict && let Some(app_owner) = owner {
            self.check_app_budget(&next, app_owner).map_err(|why| Refusal {
                op: 0,
                path: String::new(),
                reason: Reason::TooMany,
                why,
            })?;
        }
        if strict && layer == Layer::Subscriber {
            Self::check_subscriber_budget(config, &next).map_err(|why| Refusal {
                op: 0,
                path: String::new(),
                reason: Reason::TooMany,
                why,
            })?;
        }
        // Rows that come with the gateway may point at a port that has not been found yet.
        if strict {
            self.point_at_rows(&next, &ops, &changes, &deleted_rows)?;
        }
        next.last_commit += 1;
        let mut paths = Vec::new();
        for path in &touched {
            if path.is_empty() || paths.contains(path) {
                continue;
            }
            paths.push(path.clone());
            if paths.len() >= MAX_COMMIT_PATHS {
                break;
            }
        }
        next.commits.push_back(Commit {
            number: next.last_commit,
            unix_time: now(),
            author: author.into(),
            paths,
            ops: Vec::new(),
        });
        trim_commits(&mut next.commits);
        Ok((next, touched, changes, deleted_rows.into_iter().collect()))
    }

    fn track_owner(
        &self,
        next: &mut Config,
        op: &Op,
        touched: &str,
        old_val: Option<String>,
        owner: Option<&str>,
        layer: Layer,
    ) {
        let is_app_subscription = |p: &str| owner.is_some() && p.starts_with("Device.LocalAgent.Subscription.");
        match op {
            Op::Add { .. } => {
                if layer == Layer::Subscriber && !is_app_subscription(touched) {
                    next.subscriber.rows.insert(touched.to_string());
                } else if let Some(app_owner) = owner {
                    next.app_writes.entry(app_owner.to_string()).or_default().rows.insert(touched.to_string());
                }
            }
            Op::Set { path, .. } => {
                for (name, w) in &mut next.app_writes {
                    if owner != Some(name.as_str()) {
                        w.prior.remove(path);
                    }
                }
                match layer {
                    Layer::Provider => {
                        next.subscriber.overrides.remove(path);
                        if let Some(app_owner) = owner {
                            let w = next.app_writes.entry(app_owner.to_string()).or_default();
                            if !w.rows.iter().any(|r| under(path, r)) {
                                w.prior.entry(path.clone()).or_insert(old_val);
                            }
                        }
                    }
                    Layer::Subscriber => {
                        if next.subscriber.rows.iter().any(|r| under(path, r)) {
                            // Owned by the subscriber row itself.
                        } else if is_app_subscription(path) {
                            if let Some(app_owner) = owner {
                                let w = next.app_writes.entry(app_owner.to_string()).or_default();
                                if !w.rows.iter().any(|r| under(path, r)) {
                                    w.prior.entry(path.clone()).or_insert(old_val);
                                }
                            }
                        } else {
                            next.subscriber.overrides.entry(path.clone()).or_insert(old_val);
                        }
                    }
                }
            }
            Op::Delete { path } => {
                next.subscriber.rows.retain(|r| !under(r, path));
                next.subscriber.overrides.retain(|p, _| !under(p, path));
                for w in next.app_writes.values_mut() {
                    w.rows.retain(|r| !under(r, path));
                    w.prior.retain(|p, _| !under(p, path));
                }
                next.app_writes.retain(|_, w| !w.rows.is_empty() || !w.prior.is_empty());
            }
            Op::ResetSubscriber => {
                for w in next.app_writes.values_mut() {
                    w.rows.retain(|r| next.rows.contains(r));
                    w.prior.retain(|p, _| parent_row(p).is_none_or(|r| next.rows.contains(&r)));
                }
                next.app_writes.retain(|_, w| !w.rows.is_empty() || !w.prior.is_empty());
            }
            Op::RevertOwner { .. } => {}
        }
    }

    fn check_app_budget(&self, config: &Config, owner: &str) -> Result<(), String> {
        let Some(w) = config.app_writes.get(owner) else { return Ok(()) };
        if w.rows.len() > MAX_APP_ROWS {
            return Err(format!("app row limit ({MAX_APP_ROWS}) exceeded"));
        }
        let bytes: usize = config
            .values
            .iter()
            .filter(|(p, _)| w.prior.contains_key(*p) || w.rows.iter().any(|r| under(p, r)))
            .map(|(p, v)| p.len() + v.len())
            .sum();
        if bytes > MAX_APP_BYTES {
            return Err(format!("app storage limit ({MAX_APP_BYTES} bytes) exceeded"));
        }
        Ok(())
    }

    fn subscriber_usage(config: &Config) -> (usize, usize, usize) {
        let rows = config.subscriber.rows.len();
        let overrides = config.subscriber.overrides.len();
        let value_bytes: usize = config
            .values
            .iter()
            .filter(|(p, _)| {
                config.subscriber.overrides.contains_key(*p) || config.subscriber.rows.iter().any(|r| under(p, r))
            })
            .map(|(p, v)| p.len() + v.len())
            .sum();
        let override_bytes: usize =
            config.subscriber.overrides.iter().map(|(p, prior)| p.len() + prior.as_deref().map_or(0, str::len)).sum();
        (rows, overrides, value_bytes + override_bytes)
    }

    fn check_subscriber_budget(before: &Config, after: &Config) -> Result<(), String> {
        let (before_rows, before_overrides, before_bytes) = Self::subscriber_usage(before);
        let (rows, overrides, bytes) = Self::subscriber_usage(after);
        if rows > MAX_SUBSCRIBER_ROWS && rows > before_rows {
            return Err(format!("subscriber row limit ({MAX_SUBSCRIBER_ROWS}) exceeded"));
        }
        if overrides > MAX_SUBSCRIBER_OVERRIDES && overrides > before_overrides {
            return Err(format!("subscriber override limit ({MAX_SUBSCRIBER_OVERRIDES}) exceeded"));
        }
        if bytes > MAX_SUBSCRIBER_BYTES && bytes > before_bytes {
            return Err(format!("subscriber storage limit ({MAX_SUBSCRIBER_BYTES} bytes) exceeded"));
        }
        Ok(())
    }

    /// Validates a proposed commit without modifying the store, saving, or starting a trial.
    pub fn validate(&self, ops: &[Op], layer: Layer) -> Result<Changes, Vec<Refusal>> {
        if ops.len() > OPS_IN_A_COMMIT {
            return Err(vec![Refusal {
                op: OPS_IN_A_COMMIT,
                path: String::new(),
                reason: Reason::TooMany,
                why: String::new(),
            }]);
        }
        let mut next = self.config.clone();
        let mut changes = Changes::new();
        let mut deleted_rows = BTreeSet::new();
        let mut op_by_path = BTreeMap::new();
        let mut refusals = Vec::new();
        for (index, op) in ops.iter().enumerate() {
            if matches!(op, Op::RevertOwner { .. }) {
                refusals.push(Refusal {
                    op: index,
                    path: String::new(),
                    reason: Reason::NotWritable,
                    why: "RevertOwner cannot be validated".into(),
                });
                continue;
            }
            if matches!(op, Op::ResetSubscriber) {
                refusals.push(Refusal {
                    op: index,
                    path: String::new(),
                    reason: Reason::NotWritable,
                    why: "ResetSubscriber cannot be validated".into(),
                });
                continue;
            }
            if self.is_fixed(op) {
                let (Op::Set { path, .. } | Op::Delete { path } | Op::Add { table: path, .. }) = op else {
                    unreachable!()
                };
                refusals.push(Refusal {
                    op: index,
                    path: path.clone(),
                    reason: Reason::NotWritable,
                    why: String::new(),
                });
                continue;
            }
            if layer == Layer::Subscriber
                && let Op::Delete { path } = op
                && next.rows.contains(path)
                && !Self::subscriber_may_delete(&next, path, None)
            {
                refusals.push(Refusal {
                    op: index,
                    path: path.clone(),
                    reason: Reason::PermissionDenied,
                    why: "subscribers may not delete provider-owned rows".into(),
                });
                continue;
            }
            let old_val = if let Op::Set { path, .. } = op { next.values.get(path).cloned() } else { None };
            match self.apply(&mut next, op, &mut changes, &mut deleted_rows) {
                Ok(touched) => {
                    if layer == Layer::Subscriber {
                        self.track_owner(&mut next, op, &touched, old_val, None, layer);
                    }
                    op_by_path.insert(touched, index);
                }
                Err((path, reason)) => refusals.push(Refusal { op: index, path, reason, why: String::new() }),
            }
        }
        if layer == Layer::Subscriber
            && let Err(why) = Self::check_subscriber_budget(&self.config, &next)
        {
            refusals.push(Refusal { op: 0, path: String::new(), reason: Reason::TooMany, why });
        }
        self.check_references(&next, ops, &changes, &deleted_rows, &op_by_path, &mut refusals);
        if refusals.is_empty() { Ok(changes) } else { Err(refusals) }
    }

    /// A commit may not leave a value that points at nothing: neither one that it sets, nor
    /// one that pointed at a row which it deletes. What was wrong before is not its fault,
    /// such as a port that has gone.
    fn point_at_rows(
        &self,
        next: &Config,
        ops: &[Op],
        changes: &Changes,
        deleted_rows: &BTreeSet<String>,
    ) -> Result<(), Refusal> {
        let mut refusals = Vec::new();
        self.check_references(next, ops, changes, deleted_rows, &BTreeMap::new(), &mut refusals);
        refusals.into_iter().next().map_or(Ok(()), Err)
    }

    fn check_references(
        &self,
        next: &Config,
        ops: &[Op],
        changes: &Changes,
        deleted_rows: &BTreeSet<String>,
        op_by_path: &BTreeMap<String, usize>,
        refusals: &mut Vec<Refusal>,
    ) {
        let push = |refusals: &mut Vec<Refusal>, path: &str, reason| {
            let op = op_by_path
                .iter()
                .find(|(at, _)| under(path, at) || at.as_str() == path)
                .map(|(_, idx)| *idx)
                .unwrap_or_else(|| op_for_path(ops, path));
            refusals.push(Refusal { op, path: path.into(), reason, why: String::new() });
        };
        let points = |path: &str, value: &str| -> Vec<String> {
            let kind = self.defs.get(&template(path)).map(|def| &def.kind);
            kind.map(|kind| kind.points_at(value).into_iter().map(String::from).collect()).unwrap_or_default()
        };
        // Every row that there would be, with a value in each, so that one can be found by its name.
        let mut there = self.status.clone();
        there.extend(next.values.clone());
        for (path, value) in changes.iter().filter_map(|(path, value)| Some((path, value.as_ref()?))) {
            if points(path, value).iter().any(|to| rows::follow(&there, to).is_none()) {
                push(refusals, path, Reason::NoSuchRow);
            }
        }
        // A name has to be the only one, or it names nothing.
        for (path, name) in changes.iter().filter_map(|(path, value)| Some((path, value.as_ref()?))) {
            let Some(row) = path.strip_suffix("Alias").filter(|_| !name.is_empty()) else { continue };
            let others = rows::rows(&next.values, &table_of(row)).into_iter().filter(|other| other != row);
            if others.into_iter().any(|other| next.values.get(&format!("{other}Alias")) == Some(name)) {
                push(refusals, path, Reason::Taken);
            }
        }
        if !deleted_rows.is_empty() {
            // What pointed at one of them before, and still wants to.
            let mut before = self.status.clone();
            before.extend(self.config.values.clone());
            for (path, value) in &next.values {
                let to = points(path, value)
                    .iter()
                    .filter_map(|to| rows::follow(&before, to))
                    .find(|row| deleted_rows.iter().any(|gone| under(row, gone)));
                if let Some(row) = to {
                    let op = ops
                        .iter()
                        .position(|op| matches!(op, Op::Delete { path: at } if under(&row, at)))
                        .unwrap_or_else(|| op_for_path(ops, &row));
                    refusals.push(Refusal { op, path: row, reason: Reason::InUse, why: String::new() });
                }
            }
        }
    }

    fn apply(
        &self,
        config: &mut Config,
        op: &Op,
        changes: &mut Changes,
        deleted_rows: &mut BTreeSet<String>,
    ) -> Result<String, (String, Reason)> {
        match op {
            Op::Set { path, value } => {
                self.set(config, path, value, changes)?;
                Ok(path.clone())
            }
            Op::Add { table, number, values } => {
                let no = |reason| (table.clone(), reason);
                // A table inside a row that is called by its name. The row may be one that this
                // commit makes, whose number nobody knows yet.
                let table = &match table.contains('[').then(|| rows::expand(&config.values, table)).as_deref() {
                    None => table.clone(),
                    Some([one]) => one.clone(),
                    Some(_) => return Err(no(Reason::UnknownPath)),
                };
                let columns = self.columns(table);
                if columns.is_empty() {
                    return Err(no(Reason::UnknownPath));
                }
                if !columns.iter().any(|def| def.writable) {
                    return Err(no(Reason::NotWritable));
                }
                // The rows of a table inside another table need their parent.
                if let Some(parent) = parent_row(table)
                    && !config.rows.contains(&parent)
                {
                    return Err(no(Reason::UnknownPath));
                }
                let direct = config.rows.iter().filter(|row| table_of(row) == *table).count();
                if direct >= ROWS_IN_A_TABLE {
                    return Err(no(Reason::TooMany));
                }
                let number = number.or_else(|| config.next.get(table).copied()).unwrap_or(1);
                let row = format!("{table}{number}.");
                if number == 0 || config.rows.contains(&row) {
                    return Err((row, Reason::Taken));
                }
                for (name, value) in values {
                    self.check_set(config, Some(&row), &format!("{row}{name}"), value)?;
                }
                let next = config.next.entry(table.clone()).or_insert(1);
                *next = number.saturating_add(1).max(*next);
                config.rows.insert(row.clone());
                for def in columns.iter().filter(|def| def.writable) {
                    let name = &def.path[template(&row).len()..];
                    if !name.contains("{i}") {
                        let path = format!("{row}{name}");
                        config.values.insert(path.clone(), def.default.clone());
                        changes.insert(path, Some(def.default.clone()));
                    }
                }
                for (name, value) in values {
                    self.set(config, &format!("{row}{name}"), value, changes)?;
                }
                Ok(row)
            }
            Op::Delete { path } => {
                if !config.rows.contains(path) {
                    return Err((path.clone(), Reason::UnknownPath));
                }
                deleted_rows.insert(path.clone());
                config.rows.retain(|row| !under(row, path));
                let gone = config.values.keys().filter(|p| under(p, path)).cloned().collect::<Vec<_>>();
                for value in gone {
                    config.values.remove(&value);
                    changes.insert(value, None);
                }
                Ok(path.clone())
            }
            Op::RevertOwner { owner } => {
                let Some(writes) = config.app_writes.remove(owner) else {
                    return Ok(owner.clone());
                };
                let mut rows: Vec<String> = writes.rows.into_iter().collect();
                rows.sort_by(|a, b| b.matches('.').count().cmp(&a.matches('.').count()).then_with(|| b.cmp(a)));
                for row in rows {
                    if !config.rows.contains(&row) {
                        continue;
                    }
                    deleted_rows.insert(row.clone());
                    config.rows.retain(|r| !under(r, &row));
                    let gone = config.values.keys().filter(|p| under(p, &row)).cloned().collect::<Vec<_>>();
                    for value in gone {
                        config.values.remove(&value);
                        changes.insert(value, None);
                    }
                }
                for (path, prior) in writes.prior {
                    if parent_row(&path).is_some_and(|r| !config.rows.contains(&r)) {
                        continue;
                    }
                    let Some(def) = self.defs.get(&template(&path)).filter(|d| d.writable) else { continue };
                    let target = prior.unwrap_or_else(|| def.default.clone());
                    if def.kind.accepts(&target) {
                        config.values.insert(path.clone(), target.clone());
                        changes.insert(path, Some(target));
                    }
                }
                Ok(owner.clone())
            }
            Op::ResetSubscriber => {
                let sub = std::mem::take(&mut config.subscriber);
                let mut rows: Vec<String> = sub.rows.into_iter().collect();
                rows.sort_by(|a, b| b.matches('.').count().cmp(&a.matches('.').count()).then_with(|| b.cmp(a)));
                for row in rows {
                    if !config.rows.contains(&row) {
                        continue;
                    }
                    deleted_rows.insert(row.clone());
                    config.rows.retain(|r| !under(r, &row));
                    let gone = config.values.keys().filter(|p| under(p, &row)).cloned().collect::<Vec<_>>();
                    for value in gone {
                        config.values.remove(&value);
                        changes.insert(value, None);
                    }
                }
                for (path, prior) in sub.overrides {
                    if parent_row(&path).is_some_and(|r| !config.rows.contains(&r)) {
                        continue;
                    }
                    let Some(def) = self.defs.get(&template(&path)).filter(|d| d.writable) else { continue };
                    let target = prior.unwrap_or_else(|| def.default.clone());
                    if def.kind.accepts(&target) && config.values.get(&path) != Some(&target) {
                        config.values.insert(path.clone(), target.clone());
                        changes.insert(path, Some(target));
                    }
                }
                Ok(String::new())
            }
        }
    }

    fn check_set(
        &self,
        config: &Config,
        extra_row: Option<&str>,
        path: &str,
        value: &str,
    ) -> Result<(), (String, Reason)> {
        let no = |reason| (path.to_string(), reason);
        // `{i}` belongs to the definitions. In a real path it is a mistake.
        let known = Some(path).filter(|path| !path.contains('{'));
        let def = known.and_then(|path| self.defs.get(&template(path))).ok_or(no(Reason::UnknownPath))?;
        if parent_row(path)
            .is_some_and(|row| def.writable && !config.rows.contains(&row) && extra_row != Some(row.as_str()))
        {
            return Err(no(Reason::UnknownPath));
        }
        if !def.writable {
            return Err(no(Reason::NotWritable));
        }
        if !def.kind.accepts(value) {
            return Err(no(Reason::BadValue));
        }
        Ok(())
    }

    fn set(&self, config: &mut Config, path: &str, value: &str, changes: &mut Changes) -> Result<(), (String, Reason)> {
        self.check_set(config, None, path, value)?;
        config.values.insert(path.into(), value.into());
        changes.insert(path.into(), Some(value.into()));
        Ok(())
    }

    pub fn known(&self, prefixes: &[String]) -> Vec<Def> {
        let prefixes = prefixes.iter().map(|prefix| template(prefix)).collect::<Vec<_>>();
        self.defs.values().filter(|def| prefixes.iter().any(|prefix| under(&def.path, prefix))).cloned().collect()
    }

    pub fn values(&self, prefixes: &[String]) -> Changes {
        let status = self.status.iter().chain(&self.counts);
        let mut all: Changes = status.map(|(p, v)| (p.clone(), Some(v.clone()))).gather();
        for def in self.defs.values().filter(|def| def.writable) {
            for path in self.instances(&def.path) {
                let saved = self.config.values.get(&path).filter(|v| def.kind.accepts(v));
                all.insert(path, Some(saved.unwrap_or(&def.default).clone()));
            }
        }
        all.retain(|path, _| prefixes.iter().any(|p| under(path, p)));
        all
    }

    fn columns(&self, table: &str) -> Vec<&Def> {
        let row = format!("{}{{i}}.", template(table));
        self.defs.range(row.clone()..).map(|(_, def)| def).take_while(|def| def.path.starts_with(&row)).collect()
    }

    /// The real paths of a writable parameter: itself, or one in each row.
    fn instances(&self, path: &str) -> Vec<String> {
        let Some(at) = path.rfind("{i}.") else {
            return vec![path.into()];
        };
        let (row, name) = path.split_at(at + 4);
        self.config.rows.iter().filter(|r| template(r) == row).map(|r| format!("{r}{name}")).collect()
    }
}

/// Finds which operation in a commit relates to `path`.
pub(crate) fn op_for_path(ops: &[Op], path: &str) -> usize {
    let about = |op: &Op| match op {
        Op::Set { path: at, .. } | Op::Delete { path: at } => under(path, at) || at == path,
        Op::Add { table, .. } => under(path, table),
        Op::RevertOwner { .. } | Op::ResetSubscriber => true,
    };
    ops.iter().position(about).unwrap_or(0)
}

/// The number of rows of each table that these are in. Nobody has to say them.
pub fn counts(defs: &[Def]) -> Vec<Def> {
    let tables = defs.iter().flat_map(|def| def.path.match_indices("{i}.").map(|(at, _)| &def.path[..at]));
    let tables = tables.gather::<BTreeSet<_>>().into_iter();
    tables.map(|table| Def::status(&rows::count_of(table), Kind::Uint)).collect()
}

/// A commit that is ready to be saved.
pub struct Prepared {
    pub touched: Vec<String>,
    pub changes: Changes,
    pub deleted: Vec<String>,
    pub bytes: Vec<u8>,
}

fn trim_commits(commits: &mut VecDeque<Commit>) {
    while commits.len() > COMMITS_KEPT {
        commits.pop_front();
    }
    while commits.len() > 1 && serde_json::to_vec(commits).is_ok_and(|bytes| bytes.len() > MAX_COMMIT_HISTORY_BYTES) {
        commits.pop_front();
    }
    if commits.len() == 1
        && serde_json::to_vec(commits).is_ok_and(|bytes| bytes.len() > MAX_COMMIT_HISTORY_BYTES)
        && let Some(only) = commits.back_mut()
    {
        only.paths.clear();
        only.ops.clear();
    }
}

fn now() -> u64 {
    dot1os_clock::read().as_secs()
}

fn encode(config: &Config) -> Vec<u8> {
    serde_json::to_vec(config).expect("text and numbers can always be written as JSON")
}

/// Puts a configuration on disk. It is written beside the old one and moved
/// over it, so a power cut leaves either the old one or the new one.
pub fn save(directory: &Path, bytes: &[u8]) -> io::Result<()> {
    let current = directory.join("config.json");
    let new = directory.join("config.new.json");
    let mut file = File::create(&new)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    if current.exists() {
        fs::copy(&current, directory.join("config.previous.json"))?;
    }
    fs::rename(&new, &current)?;
    File::open(directory)?.sync_all()
}

/// The row a path is in, if it is in one: `Device.A.2.` for `Device.A.2.B.C`.
fn parent_row(path: &str) -> Option<String> {
    let parts = path.split('.').collect::<Vec<_>>();
    let at = parts.iter().rposition(|part| is_instance(part))?;
    Some(parts[..=at].join(".") + ".")
}

fn table_of(row: &str) -> String {
    let trimmed = row.trim_end_matches('.');
    trimmed.rfind('.').map_or(String::new(), |at| trimmed[..=at].into())
}

fn is_external_controller_fields(values: &BTreeMap<String, String>) -> bool {
    values.get("Enable").is_none_or(|v| v != "false")
        && !values.get("EndpointID").is_some_and(|ep| ep.starts_with("app::"))
}

fn is_external_controller(row: &str, values: &BTreeMap<String, String>) -> bool {
    table_of(row) == "Device.LocalAgent.Controller."
        && values.get(&format!("{row}Enable")).is_none_or(|v| v != "false")
        && !values.get(&format!("{row}EndpointID")).is_some_and(|ep| ep.starts_with("app::"))
}

fn is_enabled_image_key_fields(values: &BTreeMap<String, String>) -> bool {
    values.get("Enable").is_none_or(|v| v != "false") && values.get("Key").is_some_and(|k| !k.is_empty())
}

fn is_enabled_image_key(row: &str, values: &BTreeMap<String, String>) -> bool {
    table_of(row) == "Device.DeviceInfo.X_ISPX-CO_ImageKey."
        && values.get(&format!("{row}Enable")).is_none_or(|v| v != "false")
        && values.get(&format!("{row}Key")).is_some_and(|k| !k.is_empty())
}

/// Migrates pre-TR-181-2.22 `Device.WiFi.EndPoint.{i}.LowerLayers` rows to `SSIDReference`
/// backed by a dedicated `Device.WiFi.SSID.{j}.` row, and rewrites matching bridge port refs.
fn migrate_legacy_endpoints(config: &mut Config) -> bool {
    const EP_TABLE: &str = "Device.WiFi.EndPoint.";
    const SSID_TABLE: &str = "Device.WiFi.SSID.";
    const BRIDGE_PREFIX: &str = "Device.Bridging.Bridge.";

    let legacy_eps: Vec<(String, String)> = config
        .rows
        .iter()
        .filter(|row| {
            row.strip_prefix(EP_TABLE)
                .and_then(|rest| rest.strip_suffix('.'))
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        })
        .filter_map(|ep_row| {
            let has_ref = config.values.get(&format!("{ep_row}SSIDReference")).is_some_and(|v| !v.is_empty());
            let lower = config.values.get(&format!("{ep_row}LowerLayers")).filter(|v| !v.is_empty())?.clone();
            (!has_ref).then(|| (ep_row.clone(), lower))
        })
        .collect();
    if legacy_eps.is_empty() {
        return false;
    }

    let max_existing = config
        .rows
        .iter()
        .filter_map(|row| row.strip_prefix(SSID_TABLE)?.strip_suffix('.')?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    let mut next_ssid = config.next.get(SSID_TABLE).copied().unwrap_or(1).max(max_existing + 1);

    for (ep_row, radio_ref) in legacy_eps {
        let j = next_ssid;
        next_ssid += 1;
        let ssid_row = format!("{SSID_TABLE}{j}.");
        let ssid_ref = format!("{SSID_TABLE}{j}");
        config.rows.insert(ssid_row.clone());
        config.values.insert(format!("{ssid_row}Alias"), format!("backhaul-sta-{j}"));
        config.values.insert(format!("{ssid_row}Enable"), "true".into());
        config.values.insert(format!("{ssid_row}LowerLayers"), radio_ref);
        config.values.insert(format!("{ssid_row}SSID"), String::new());
        config.values.insert(format!("{ep_row}SSIDReference"), ssid_ref.clone());
        config.values.remove(&format!("{ep_row}LowerLayers"));

        let ep_no_dot = ep_row.trim_end_matches('.');
        for (key, value) in &mut config.values {
            if key.starts_with(BRIDGE_PREFIX)
                && key.ends_with(".LowerLayers")
                && (value == &ep_row || value == ep_no_dot)
            {
                *value = ssid_ref.clone();
            }
        }
    }
    config.next.insert(SSID_TABLE.into(), next_ssid);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot1os_bus::Kind;
    use std::path::PathBuf;

    const TABLE: &str = "Device.LocalAgent.Subscription.";

    fn directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("dot1os-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        path
    }

    fn open(path: &Path) -> Store {
        let mut store = Store::open(path).unwrap();
        store.own(vec![
            Def::config("Device.LocalAgent.Subscription.{i}.ID", Kind::Text { max: 64 }, ""),
            Def::config("Device.LocalAgent.Subscription.{i}.Enable", Kind::Bool, "false"),
        ]);
        store.own(vec![
            Def::config("Device.DeviceInfo.FriendlyName", Kind::Text { max: 8 }, "home"),
            Def::status("Device.DeviceInfo.UpTime", Kind::Uint),
        ]);
        store
    }

    /// A commit with nothing else going on.
    fn commit(path: &Path, store: &mut Store, ops: Vec<Op>) -> Result<(Vec<String>, Changes), Refusal> {
        let made = store.prepare("test", ops, |_| false, None, Layer::Provider)?;
        let saved = save(path, &made.bytes).is_ok();
        store.settle(saved);
        assert!(saved);
        Ok((made.touched, made.changes))
    }

    fn set(path: &str, value: &str) -> Op {
        Op::Set { path: path.into(), value: value.into() }
    }

    fn add(id: &str) -> Op {
        Op::Add { table: TABLE.into(), number: None, values: [("ID".to_string(), id.to_string())].into() }
    }

    #[test]
    fn a_commit_applies_as_a_whole_or_not_at_all() {
        let path = directory("whole");
        let mut store = open(&path);
        let before = store.values(&["Device.".into()]);
        let refusal = commit(
            &path,
            &mut store,
            vec![set("Device.DeviceInfo.FriendlyName", "attic"), set("Device.DeviceInfo.UpTime", "1")],
        )
        .unwrap_err();
        assert_eq!((refusal.op, refusal.reason), (1, Reason::NotWritable));
        assert_eq!(store.values(&["Device.".into()]), before);
        assert_eq!(store.config.last_commit, 0);
    }

    #[test]
    fn a_commit_survives_a_restart() {
        let path = directory("restart");
        let mut store = open(&path);
        commit(&path, &mut store, vec![set("Device.DeviceInfo.FriendlyName", "attic"), add("a")]).unwrap();
        let store = open(&path);
        let values = store.values(&["Device.".into()]);
        assert_eq!(values["Device.DeviceInfo.FriendlyName"].as_deref(), Some("attic"));
        assert_eq!(values["Device.LocalAgent.Subscription.1.ID"].as_deref(), Some("a"));
        assert_eq!(values["Device.LocalAgent.Subscription.1.Enable"].as_deref(), Some("false"));
        assert_eq!(store.config.commits.back().unwrap().author, "test");
        // The clock begins with this after a restart.
        assert!((dot1os_clock::read().as_secs() - store.last_commit().as_secs()) < 60);
    }

    #[test]
    fn a_damaged_file_falls_back_to_the_one_before() {
        let path = directory("damaged");
        let mut store = open(&path);
        commit(&path, &mut store, vec![set("Device.DeviceInfo.FriendlyName", "one")]).unwrap();
        commit(&path, &mut store, vec![set("Device.DeviceInfo.FriendlyName", "two")]).unwrap();
        fs::write(path.join("config.json"), "{\"values\":").unwrap();
        let values = open(&path).values(&["Device.".into()]);
        assert_eq!(values["Device.DeviceInfo.FriendlyName"].as_deref(), Some("one"));
    }

    #[test]
    fn a_change_is_made_only_when_it_is_saved() {
        let path = directory("unsaved");
        let mut store = open(&path);
        let name = |store: &Store| store.values(&["Device.DeviceInfo.FriendlyName".into()]).into_values().next();
        for (saved, after) in [(false, "home"), (true, "x")] {
            store
                .prepare("test", vec![set("Device.DeviceInfo.FriendlyName", "x")], |_| false, None, Layer::Provider)
                .unwrap_or_else(|_| panic!());
            assert_eq!(name(&store), Some(Some("home".into())));
            store.settle(saved);
            assert_eq!(name(&store), Some(Some(after.into())));
        }
        fs::remove_dir_all(&path).unwrap();
        assert!(save(&path, b"{}").is_err());
    }

    #[test]
    fn first_rows_are_not_lost_under_a_commit() {
        let mut store = open(&directory("under"));
        store
            .prepare("test", vec![set("Device.DeviceInfo.FriendlyName", "x")], |_| false, None, Layer::Provider)
            .unwrap_or_else(|_| panic!());
        store.first_rows("usp", vec![add("boot")]);
        store.settle(true);
        let values = store.values(&["Device.".into()]);
        assert_eq!(values["Device.LocalAgent.Subscription.1.ID"].as_deref(), Some("boot"));
        assert_eq!(values["Device.DeviceInfo.FriendlyName"].as_deref(), Some("x"));
        assert!(store.unsaved().is_some() && store.unsaved().is_none());
    }

    #[test]
    fn a_row_number_is_never_used_twice() {
        let path = directory("rows");
        let mut store = open(&path);
        let (rows, _) = commit(&path, &mut store, vec![add("a"), add("b")]).unwrap();
        assert_eq!(rows, ["Device.LocalAgent.Subscription.1.", "Device.LocalAgent.Subscription.2."]);
        let (_, changes) = commit(&path, &mut store, vec![Op::Delete { path: rows[1].clone() }]).unwrap();
        assert_eq!(changes["Device.LocalAgent.Subscription.2.ID"], None);
        assert_eq!(commit(&path, &mut store, vec![add("c")]).unwrap().0, ["Device.LocalAgent.Subscription.3."]);
        let missing = set("Device.LocalAgent.Subscription.2.ID", "z");
        assert_eq!(commit(&path, &mut store, vec![missing]).unwrap_err().reason, Reason::UnknownPath);
    }

    #[test]
    fn a_path_must_be_a_real_one() {
        let folder = directory("real");
        let mut store = open(&folder);
        for path in ["Device.LocalAgent.Subscription.{i}.ID", "Device.LocalAgent.Subscription.01.ID", "Device.", ""] {
            assert_eq!(
                commit(&folder, &mut store, vec![set(path, "x")]).unwrap_err().reason,
                Reason::UnknownPath,
                "{path}"
            );
        }
    }

    #[test]
    fn first_rows_come_once() {
        let path = directory("first");
        let mut store = open(&path);
        assert!(!store.first_rows("usp", vec![add("boot")]).is_empty());
        commit(&path, &mut store, vec![Op::Delete { path: format!("{TABLE}1.") }]).unwrap();
        assert!(store.first_rows("usp", vec![add("boot")]).is_empty());
    }

    fn lamps() -> Vec<Def> {
        vec![
            Def::config("Device.Lamp.{i}.Alias", Kind::Place, ""),
            Def::config("Device.Lamp.{i}.Colour", Kind::Text { max: 8 }, "white"),
            Def::config("Device.Person.{i}.Alias", Kind::Text { max: 8 }, ""),
            Def::config("Device.Person.{i}.Lamp", Kind::row(&["Device.Lamp."]), ""),
        ]
    }

    /// The model has its lamps at 2 and 5, and a person at 7 who has the second one.
    const MODEL: &str = r#"[
        {"table": "Device.Lamp.", "number": 5, "place": "high", "values": {"Alias": "cpe-TOP", "Colour": "blue"}},
        {"table": "Device.Lamp.", "number": 2, "place": "low"},
        {"table": "Device.Person.", "number": 7, "values": {"Alias": "me", "Lamp": "Device.Lamp.5"}},
        {"table": "Device.Person.", "values": {"Alias": "you"}}]"#;

    /// They start in any order, and before or after the model is looked at.
    #[test]
    fn a_model_says_which_number_its_rows_have() {
        let orders = [["low", "extra", "high", "other"], ["other", "high", "extra", "low"]];
        for (round, (order, early)) in
            orders.into_iter().flat_map(|order| [(order, 0), (order, 2), (order, 4)]).enumerate()
        {
            let path = directory(&format!("model-{round}"));
            let mut store = Store::open(&path).unwrap();
            store.model(serde_json::from_str(MODEL).unwrap());
            store.own(lamps());
            let mut rows = BTreeMap::new();
            for (at, place) in order.into_iter().enumerate() {
                if at == early {
                    store.first();
                }
                rows.insert(place, store.found("lamps", "Device.Lamp.", place).0.unwrap());
            }
            store.first();
            assert_eq!(
                (rows["low"].as_str(), rows["high"].as_str()),
                ("Device.Lamp.2.", "Device.Lamp.5."),
                "{order:?}"
            );
            let others = BTreeSet::from([rows["extra"].as_str(), rows["other"].as_str()]);
            assert_eq!(others, ["Device.Lamp.1.", "Device.Lamp.3."].into());
            let values = store.values(&["Device.".into()]);
            let value = |path: &str| values[&format!("Device.{path}")].clone().unwrap();
            assert_eq!((value("Lamp.5.Alias"), value("Lamp.5.Colour")), ("cpe-TOP".into(), "blue".into()));
            assert_eq!((value("Lamp.2.Alias"), value("Lamp.2.Colour")), ("cpe-low".into(), "white".into()));
            assert_eq!((value("Person.7.Lamp"), value("Person.8.Alias")), ("Device.Lamp.5".into(), "you".into()));

            // The same after a restart, whichever is there, and with a model that has changed.
            commit(&path, &mut store, vec![set("Device.Lamp.5.Colour", "green")]).unwrap();
            let mut store = Store::open(&path).unwrap();
            store.model(serde_json::from_str(&MODEL.replace("\"number\": 5", "\"number\": 9")).unwrap());
            store.own(lamps());
            store.first();
            assert_eq!(store.found("lamps", "Device.Lamp.", "high").0.as_deref(), Some("Device.Lamp.5."));
            let values = store.values(&["Device.".into()]);
            assert_eq!(values["Device.Lamp.5.Colour"].as_deref(), Some("green"));
            assert_eq!(rows::rows(&store.config.values, "Device.Person.").len(), 2);
        }
    }

    /// A gateway that was in use before its hardware had rows gets them, and nothing else.
    #[test]
    fn hardware_gets_rows_on_a_gateway_that_is_in_use() {
        let path = directory("in-use");
        let mut store = Store::open(&path).unwrap();
        store.config.defaults = None;
        store.own(lamps());
        let person = Op::Add { table: "Device.Person.".into(), number: None, values: BTreeMap::new() };
        commit(&path, &mut store, vec![person]).unwrap();
        store.model(serde_json::from_str(MODEL).unwrap());
        store.first();
        let count = |table: &str| rows::rows(&store.config.values, table).len();
        assert_eq!((count("Device.Lamp."), count("Device.Person.")), (2, 1));
    }

    /// A gateway with this image, after a start. The commits are what a controller did before the next image.
    fn with_image(path: &Path, image: &str) -> Store {
        let mut store = open(path);
        store.own(lamps());
        store.model(serde_json::from_str(image).unwrap());
        store.first().expect("every table is there");
        save(path, &encode(&store.config)).unwrap();
        store
    }

    fn all(store: &Store) -> BTreeMap<String, String> {
        let values =
            store.values(&["Device.Lamp.".into(), "Device.Person.".into(), "Device.DeviceInfo.FriendlyName".into()]);
        values.into_iter().map(|(path, value)| (path["Device.".len()..].into(), value.unwrap())).collect()
    }

    const ONE: &str = r#"[
        {"table": "Device.Lamp.", "number": 5, "place": "high", "values": {"Alias": "cpe-TOP", "Colour": "blue"}},
        {"table": "Device.Person.", "number": 1, "values": {"Alias": "me", "Lamp": "Device.Lamp.5"}},
        {"table": "Device.Person.", "number": 2, "values": {"Alias": "you"}},
        {"table": "Device.DeviceInfo.", "values": {"FriendlyName": "attic"}}]"#;
    const TWO: &str = r#"[
        {"table": "Device.Lamp.", "number": 5, "place": "high", "values": {"Alias": "cpe-TOP", "Colour": "red"}},
        {"table": "Device.Person.", "number": 1, "values": {"Alias": "us"}},
        {"table": "Device.Person.", "number": 3, "values": {"Alias": "they"}},
        {"table": "Device.DeviceInfo.", "values": {"FriendlyName": "cellar"}}]"#;

    #[test]
    fn what_nobody_changed_follows_the_image() {
        let path = directory("follows");
        let store = with_image(&path, ONE);
        assert_eq!(all(&store)["Person.1.Lamp"], "Device.Lamp.5");
        let first = all(&store);
        let store = with_image(&path, TWO);
        let now = all(&store);
        let fields = ["Lamp.5.Colour", "Person.1.Alias", "Person.1.Lamp", "Person.3.Alias", "DeviceInfo.FriendlyName"];
        assert_eq!(fields.map(|field| now[field].as_str()), ["red", "us", "", "they", "cellar"]);
        assert!(!now.contains_key("Person.2.Alias"), "it is not in the image any more");
        let commits = store.config.last_commit;
        assert_eq!(with_image(&path, TWO).config.last_commit, commits, "nothing is new, so nothing is written");
        // Back to the image from before, as after an upgrade that was not proven good.
        assert_eq!(all(&with_image(&path, ONE)), first);
        // And without any of it.
        let left = all(&with_image(&path, r#"[{"table": "Device.Person.", "number": 9, "values": {}}]"#));
        assert_eq!((left["DeviceInfo.FriendlyName"].as_str(), left.contains_key("Person.1.Alias")), ("home", false));
        assert_eq!(left["Lamp.5.Colour"], "blue", "hardware stays, and what the image says no more of it is as it was");
    }

    /// A manager has rows of its own for a gateway that is new, and says so before every table is there.
    #[test]
    fn a_gateway_is_new_until_it_has_its_image() {
        let mut store = open(&directory("new"));
        store.own(lamps());
        assert!(!store.first_rows("usp", vec![add("boot")]).is_empty());
        let image = ONE.replacen(
            '[',
            r#"[{"table": "Device.LocalAgent.Subscription.", "number": 2, "values": {"ID": "ours"}},"#,
            1,
        );
        store.model(serde_json::from_str(&image).unwrap());
        store.first().unwrap();
        let ids = store.values(&[TABLE.into()]);
        assert_eq!([1, 2].map(|row| ids[&format!("{TABLE}{row}.ID")].clone().unwrap()), ["boot", "ours"]);
        assert_eq!(all(&store)["Lamp.5.Colour"], "blue");
        let untouched = &store.config.defaults.as_ref().unwrap().untouched;
        assert!(untouched.contains("Device.Lamp.5.Colour") && !untouched.contains("Device.Lamp.5.Alias"));
        assert!(!untouched.contains(&format!("{TABLE}1.ID")), "that one is the manager's");
    }

    #[test]
    fn what_somebody_set_or_deleted_stays() {
        let path = directory("stays");
        let mut store = with_image(&path, ONE);
        let (own, gone) =
            (Op::Add { table: "Device.Person.".into(), number: None, values: BTreeMap::new() }, "Device.Person.1.");
        // The same value as before is a decision as well.
        let sets = [
            set("Device.Lamp.5.Colour", "blue"),
            set("Device.Person.2.Alias", "her"),
            set("Device.DeviceInfo.FriendlyName", "x"),
        ];
        commit(&path, &mut store, sets.into_iter().chain([own, Op::Delete { path: gone.into() }]).collect()).unwrap();
        let now = all(&with_image(&path, TWO));
        assert_eq!((now["Lamp.5.Colour"].as_str(), now["DeviceInfo.FriendlyName"].as_str()), ("blue", "x"));
        assert_eq!(now["Person.2.Alias"], "her", "it is not in the image, but somebody changed it");
        assert!(!now.contains_key("Person.1.Alias"), "what was deleted does not come back");
        assert_eq!(now["Person.3.Alias"], "", "that number has a row of the controller, and it stays the controller's");
    }

    #[test]
    fn a_row_that_something_points_at_stays() {
        let path = directory("pointed");
        let image = r#"[{"table": "Device.LocalAgent.Subscription.", "number": 1, "values": {"ID": "a"}},
            {"table": "Device.Friend.", "number": 1, "values": {"Of": "Device.LocalAgent.Subscription.1"}}]"#;
        let friends = || vec![Def::config("Device.Friend.{i}.Of", Kind::row(&["Device.LocalAgent.Subscription."]), "")];
        let start = |image: &str| {
            let mut store = open(&path);
            store.own(friends());
            store.model(serde_json::from_str(image).unwrap());
            store.first().unwrap();
            save(&path, &encode(&store.config)).unwrap();
            store
        };
        let mut store = start(image);
        let add = Op::Add {
            table: "Device.Friend.".into(),
            number: None,
            values: [("Of".to_string(), "Device.LocalAgent.Subscription.1".to_string())].into(),
        };
        commit(&path, &mut store, vec![add]).unwrap();
        let rows = |store: &Store| store.config.rows.iter().cloned().collect::<Vec<_>>();
        let left = rows(&start("[]"));
        assert_eq!(left, ["Device.Friend.2.", "Device.LocalAgent.Subscription.1."], "the controller's row needs it");
    }

    #[test]
    fn an_image_without_controllers_keeps_the_last_controller_and_its_dependencies() {
        let path = directory("keep-controller");
        let defs = || {
            vec![
                Def::config("Device.MQTT.Client.{i}.Alias", Kind::Text { max: 32 }, ""),
                Def::config("Device.LocalAgent.ControllerTrust.Role.{i}.Alias", Kind::Text { max: 32 }, ""),
                Def::config(
                    "Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}.Targets",
                    Kind::Text { max: 64 },
                    "",
                ),
                Def::config("Device.LocalAgent.Controller.{i}.EndpointID", Kind::Text { max: 64 }, ""),
                Def::config(
                    "Device.LocalAgent.Controller.{i}.AssignedRole",
                    Kind::row(&["Device.LocalAgent.ControllerTrust.Role."]),
                    "",
                ),
                Def::config(
                    "Device.LocalAgent.Controller.{i}.MTP.{i}.MQTT.Reference",
                    Kind::row(&["Device.MQTT.Client."]),
                    "",
                ),
            ]
        };
        let start = |image: &str| {
            let mut store = open(&path);
            store.own(lamps());
            store.own(defs());
            store.model(serde_json::from_str(image).unwrap());
            store.first().unwrap();
            save(&path, &encode(&store.config)).unwrap();
            store
        };
        let image1 = r#"[
            {"table": "Device.MQTT.Client.", "number": 1, "values": {"Alias": "b1"}},
            {"table": "Device.LocalAgent.ControllerTrust.Role.", "number": 1, "values": {"Alias": "r1"}},
            {"table": "Device.LocalAgent.ControllerTrust.Role.1.Permission.", "number": 1, "values": {"Targets": "Device."}},
            {"table": "Device.LocalAgent.Controller.", "number": 1, "values": {"EndpointID": "self::c1", "AssignedRole": "Device.LocalAgent.ControllerTrust.Role.1"}},
            {"table": "Device.LocalAgent.Controller.1.MTP.", "number": 1, "values": {"MQTT.Reference": "Device.MQTT.Client.1"}},
            {"table": "Device.Person.", "number": 1, "values": {"Alias": "gone"}}
        ]"#;
        let _ = start(image1);

        let kept = start("[]").config.rows.into_iter().collect::<Vec<_>>();
        assert_eq!(
            kept,
            [
                "Device.LocalAgent.Controller.1.",
                "Device.LocalAgent.Controller.1.MTP.1.",
                "Device.LocalAgent.ControllerTrust.Role.1.",
                "Device.LocalAgent.ControllerTrust.Role.1.Permission.1.",
                "Device.MQTT.Client.1.",
            ]
        );

        let image3 = r#"[
            {"table": "Device.MQTT.Client.", "number": 2, "values": {"Alias": "b2"}},
            {"table": "Device.LocalAgent.Controller.", "number": 2, "values": {"EndpointID": "self::c2"}},
            {"table": "Device.LocalAgent.Controller.2.MTP.", "number": 1, "values": {"MQTT.Reference": "Device.MQTT.Client.2"}}
        ]"#;
        let replaced = start(image3).config.rows.into_iter().collect::<Vec<_>>();
        assert_eq!(
            replaced,
            ["Device.LocalAgent.Controller.2.", "Device.LocalAgent.Controller.2.MTP.1.", "Device.MQTT.Client.2.",]
        );
    }

    #[test]
    fn app_controller_does_not_allow_dropping_the_last_external_controller() {
        let path = directory("app-ctrl-guard");
        let defs = || {
            vec![
                Def::config("Device.MQTT.Client.{i}.Alias", Kind::Text { max: 32 }, ""),
                Def::config("Device.LocalAgent.Controller.{i}.Enable", Kind::Bool, "true"),
                Def::config("Device.LocalAgent.Controller.{i}.EndpointID", Kind::Text { max: 64 }, ""),
                Def::config(
                    "Device.LocalAgent.Controller.{i}.MTP.{i}.MQTT.Reference",
                    Kind::row(&["Device.MQTT.Client."]),
                    "",
                ),
            ]
        };
        let start = |image: &str| {
            let mut store = open(&path);
            store.own(defs());
            store.model(serde_json::from_str(image).unwrap());
            store.first().unwrap();
            save(&path, &encode(&store.config)).unwrap();
            store
        };
        let image1 = r#"[
            {"table": "Device.MQTT.Client.", "number": 1, "values": {"Alias": "b1"}},
            {"table": "Device.LocalAgent.Controller.", "number": 1, "values": {"Enable": "true", "EndpointID": "self::herder"}},
            {"table": "Device.LocalAgent.Controller.1.MTP.", "number": 1, "values": {"MQTT.Reference": "Device.MQTT.Client.1"}}
        ]"#;
        let mut store = start(image1);
        let add_app = Op::Add {
            table: "Device.LocalAgent.Controller.".into(),
            number: None,
            values: [("Enable".into(), "true".into()), ("EndpointID".into(), "app::dot1os-ui".into())].into(),
        };
        commit(&path, &mut store, vec![add_app]).unwrap();
        let kept = start("[]").config.rows.into_iter().collect::<Vec<_>>();
        assert_eq!(
            kept,
            [
                "Device.LocalAgent.Controller.1.",
                "Device.LocalAgent.Controller.1.MTP.1.",
                "Device.LocalAgent.Controller.2.",
                "Device.MQTT.Client.1.",
            ]
        );
    }

    #[test]
    fn an_image_without_keys_keeps_the_last_enabled_signing_key() {
        let path = directory("keep-key");
        let defs = || {
            vec![
                Def::config("Device.DeviceInfo.X_ISPX-CO_ImageKey.{i}.Enable", Kind::Bool, "true"),
                Def::config("Device.DeviceInfo.X_ISPX-CO_ImageKey.{i}.Alias", Kind::Text { max: 32 }, ""),
                Def::config("Device.DeviceInfo.X_ISPX-CO_ImageKey.{i}.Key", Kind::Text { max: 128 }, ""),
            ]
        };
        let start = |image: &str| {
            let mut store = open(&path);
            store.own(defs());
            store.model(serde_json::from_str(image).unwrap());
            store.first().unwrap();
            save(&path, &encode(&store.config)).unwrap();
            store
        };
        let image1 = r#"[
            {"table": "Device.DeviceInfo.X_ISPX-CO_ImageKey.", "number": 1, "values": {"Enable": "true", "Alias": "k1", "Key": "abc"}}
        ]"#;
        let _ = start(image1);
        assert_eq!(
            start("[]").config.rows.into_iter().collect::<Vec<_>>(),
            ["Device.DeviceInfo.X_ISPX-CO_ImageKey.1."]
        );
        let image2 = r#"[
            {"table": "Device.DeviceInfo.X_ISPX-CO_ImageKey.", "number": 2, "values": {"Enable": "true", "Alias": "k2", "Key": "def"}}
        ]"#;
        assert_eq!(
            start(image2).config.rows.into_iter().collect::<Vec<_>>(),
            ["Device.DeviceInfo.X_ISPX-CO_ImageKey.2."]
        );
    }

    #[test]
    fn first_checked_trials_link_changes_and_keeps_reverted_defaults() {
        let path = directory("first-trial");
        let defs = || {
            vec![
                Def::config("Device.MQTT.Client.{i}.BrokerAddress", Kind::Text { max: 64 }, ""),
                Def::config("Device.LocalAgent.Controller.{i}.Enable", Kind::Bool, "true"),
                Def::config("Device.LocalAgent.Controller.{i}.EndpointID", Kind::Text { max: 64 }, ""),
            ]
        };
        let load = |image: &str| {
            let mut store = open(&path);
            store.own(defs());
            store.model(serde_json::from_str(image).unwrap());
            store.first_checked(|changes| changes.keys().any(|p| p.starts_with("Device.MQTT.Client.")));
            save(&path, &encode(&store.config)).unwrap();
            store
        };
        let good = r#"[
            {"table": "Device.MQTT.Client.", "number": 1, "values": {"BrokerAddress": "good.example"}},
            {"table": "Device.LocalAgent.Controller.", "number": 1, "values": {"Enable": "true", "EndpointID": "self::c1"}}
        ]"#;
        let bad = r#"[
            {"table": "Device.MQTT.Client.", "number": 1, "values": {"BrokerAddress": "bad.example"}},
            {"table": "Device.LocalAgent.Controller.", "number": 1, "values": {"Enable": "true", "EndpointID": "self::c1"}}
        ]"#;
        let store = load(good);
        assert!(!store.on_trial(), "initial provisioning has no prior controller to protect");

        // In-boot failed trial: swap -> prove -> keep_reverted stops the next boot from re-breaking it.
        let mut store = load(bad);
        assert!(store.on_trial());
        assert_eq!(
            store.config.values.get("Device.MQTT.Client.1.BrokerAddress").map(String::as_str),
            Some("bad.example")
        );
        let reverted: Vec<String> = store.swap().into_keys().collect();
        assert_eq!(
            store.config.values.get("Device.MQTT.Client.1.BrokerAddress").map(String::as_str),
            Some("good.example")
        );
        store.prove();
        store.keep_reverted(&reverted);
        save(&path, &encode(&store.config)).unwrap();
        let next = load(bad);
        assert!(!next.on_trial());
        assert_eq!(
            next.config.values.get("Device.MQTT.Client.1.BrokerAddress").map(String::as_str),
            Some("good.example")
        );

        // Mid-trial reboot path: settled() rolls back `before` and marks reverted paths touched.
        let path = directory("first-trial-reboot");
        let load_r = |image: &str| {
            let mut store = open(&path);
            store.own(defs());
            store.model(serde_json::from_str(image).unwrap());
            store.first_checked(|changes| changes.keys().any(|p| p.starts_with("Device.MQTT.Client.")));
            save(&path, &encode(&store.config)).unwrap();
            store
        };
        let _ = load_r(good);
        let mid_trial = load_r(bad);
        assert!(mid_trial.on_trial());
        // Simulate reboot before proving.
        let rebooted = load_r(bad);
        assert!(!rebooted.on_trial());
        assert_eq!(
            rebooted.config.values.get("Device.MQTT.Client.1.BrokerAddress").map(String::as_str),
            Some("good.example")
        );
    }

    /// Everything that it has stays, and it gets what it never had.
    #[test]
    fn a_gateway_from_before_keeps_all_that_it_has() {
        let path = directory("before");
        let mut store = with_image(&path, ONE);
        store.config.defaults = None;
        store.config.values.remove("Device.DeviceInfo.FriendlyName");
        save(&path, &encode(&store.config)).unwrap();
        let was = all(&store);
        let store = with_image(&path, TWO);
        let mut now = all(&store);
        assert_eq!(
            now.insert("DeviceInfo.FriendlyName".into(), "home".into()).as_deref(),
            Some("cellar"),
            "it never had one"
        );
        assert_eq!(now, was);
        // From then on it is known what is new.
        let next = all(&with_image(&path, &TWO.replace("cellar", "garden")));
        assert_eq!(next["DeviceInfo.FriendlyName"], "garden");
    }

    #[test]
    fn hardware_has_rows_that_nobody_can_add_or_delete() {
        let path = directory("hardware");
        let mut store = Store::open(&path).unwrap();
        store.own(lamps());
        store.found("lamps", "Device.Lamp.", "left");
        assert_eq!(store.found("lamps", "Device.Person.", "x").0, None, "people are not hardware");
        let add = |table: &str, number| Op::Add { table: table.into(), number, values: BTreeMap::new() };
        for op in [
            add("Device.Lamp.", None),
            add("Device.Person.", Some(4)),
            Op::Delete { path: "Device.Lamp.1.".into() },
            set("Device.Lamp.1.Alias", "x"),
        ] {
            assert_eq!(commit(&path, &mut store, vec![op]).unwrap_err().reason, Reason::NotWritable);
        }
    }

    /// A lamp stands on a shelf, which is configuration, or on a floor, which is status.
    #[test]
    fn a_value_points_at_a_row_that_exists() {
        let path = directory("point");
        let mut store = Store::open(&path).unwrap();
        let on = Kind::row(&["Device.Shelf.", "Device.Floor."]);
        store.own(vec![
            Def::config("Device.Shelf.{i}.Name", Kind::Text { max: 9 }, ""),
            Def::status("Device.Floor.{i}.Name", Kind::Text { max: 9 }),
            Def::config("Device.Lamp.{i}.On", Kind::List { of: Box::new(on), most: 4 }, ""),
        ]);
        let add = |table: &str, values: &[(&str, &str)]| Op::Add {
            table: table.into(),
            number: None,
            values: values.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(),
        };
        let delete = |row: &str| Op::Delete { path: row.into() };
        let floor = || BTreeMap::from([("Device.Floor.1.Name".to_string(), "hall".to_string())]);
        let try_to = |store: &mut Store, ops| {
            commit(&path, store, ops).map(|_| ()).map_err(|refusal| (refusal.op, refusal.path, refusal.reason))
        };

        let lamp = || add("Device.Lamp.", &[("On", "Device.Shelf.1,Device.Floor.1")]);
        let wrong = |op: usize, path: &str, reason| Err((op, path.to_string(), reason));
        assert_eq!(try_to(&mut store, vec![lamp()]), wrong(0, "Device.Lamp.1.On", Reason::NoSuchRow));
        store.publish(floor());
        // Both are made in one commit, and the order does not matter.
        assert_eq!(try_to(&mut store, vec![lamp(), add("Device.Shelf.", &[])]), Ok(()));
        assert_eq!(try_to(&mut store, vec![delete("Device.Shelf.1.")]), wrong(0, "Device.Shelf.1.", Reason::InUse));
        assert_eq!(store.withdraw(&["Device.Floor.1.".into()]), [("Device.Floor.1.Name".to_string(), None)].into());
        assert_eq!(
            try_to(&mut store, vec![add("Device.Shelf.", &[("Name", "new")])]),
            Ok(()),
            "a floor that went stops nobody"
        );
        assert_eq!(
            try_to(&mut store, vec![set("Device.Lamp.1.On", "Device.Floor.1")]),
            wrong(0, "Device.Lamp.1.On", Reason::NoSuchRow)
        );
        assert_eq!(try_to(&mut store, vec![delete("Device.Lamp.1."), delete("Device.Shelf.1.")]), Ok(()));
        // Rows that call each other by name, all new.
        store.own(vec![
            Def::config("Device.Shelf.{i}.Alias", Kind::Text { max: 9 }, ""),
            Def::config("Device.Shelf.{i}.Book.{i}.Name", Kind::Text { max: 9 }, ""),
        ]);
        let shelf = || add("Device.Shelf.", &[("Alias", "top")]);
        let book = |of: &str| add(&format!("Device.Shelf.[Alias==\"{of}\"].Book."), &[("Name", "one")]);
        let lamp = || add("Device.Lamp.", &[("On", "Device.Shelf.[Alias==\"top\"]")]);
        assert_eq!(try_to(&mut store, vec![lamp(), shelf(), book("top")]), Ok(()));
        assert_eq!(store.values(&["Device.Shelf.3.Book.1.Name".into()]).len(), 1);
        assert_eq!(try_to(&mut store, vec![book("low")]).unwrap_err().2, Reason::UnknownPath);
        assert_eq!(try_to(&mut store, vec![shelf()]).unwrap_err().2, Reason::Taken);
        assert_eq!(try_to(&mut store, vec![delete("Device.Shelf.3.")]).unwrap_err().2, Reason::InUse);
        assert_eq!(try_to(&mut store, vec![delete("Device.Lamp.2."), delete("Device.Shelf.3.")]), Ok(()));
        let left = store.values(&["Device.".into()]).into_keys().collect::<Vec<_>>();
        assert_eq!(left, ["Device.Shelf.2.Alias", "Device.Shelf.2.Name"]);
    }

    #[test]
    fn a_table_has_a_limit() {
        let path = directory("limit");
        let mut store = open(&path);
        commit(&path, &mut store, (0..ROWS_IN_A_TABLE).map(|_| add("a")).collect()).unwrap();
        assert_eq!(commit(&path, &mut store, vec![add("a")]).unwrap_err().reason, Reason::TooMany);
    }

    #[test]
    fn only_status_of_the_right_kind_is_published() {
        let path = directory("owner");
        let mut store = open(&path);
        let up = |v: &str| BTreeMap::from([("Device.DeviceInfo.UpTime".to_string(), v.to_string())]);
        let name = BTreeMap::from([("Device.DeviceInfo.FriendlyName".to_string(), "x".to_string())]);
        store.publish(name);
        let configured = store.values(&["Device.DeviceInfo.FriendlyName".into()]);
        assert_eq!(
            configured["Device.DeviceInfo.FriendlyName"].as_deref(),
            Some("home"),
            "configuration changes by a commit"
        );
        assert!(store.publish(up("soon")).is_empty());
        assert_eq!(store.publish(up("5")).len(), 1);
        assert!(store.publish(up("5")).is_empty(), "nothing new");
    }

    #[test]
    fn app_writes_revert_without_overwriting_controller_changes() {
        let path = directory("app-revert");
        let mut store = open(&path);
        // Set initial values as a controller.
        commit(&path, &mut store, vec![set("Device.DeviceInfo.FriendlyName", "orig")]).unwrap();
        let app_commit = |store: &mut Store, ops: Vec<Op>, owner: Option<&str>| -> Result<(), Refusal> {
            let made = store.prepare("app", ops, |_| false, owner, Layer::Provider)?;
            save(&path, &made.bytes).unwrap();
            store.settle(true);
            Ok(())
        };
        // App creates a row and modifies FriendlyName.
        app_commit(&mut store, vec![add("owned"), set("Device.DeviceInfo.FriendlyName", "by-app")], Some("app:1"))
            .unwrap();
        assert_eq!(
            store.values(&["Device.DeviceInfo.FriendlyName".into()])["Device.DeviceInfo.FriendlyName"].as_deref(),
            Some("by-app")
        );
        assert!(store.has_row("Device.LocalAgent.Subscription.1."));
        // Revert deletes app row and restores FriendlyName.
        app_commit(&mut store, vec![Op::RevertOwner { owner: "app:1".into() }], None).unwrap();
        assert!(!store.has_row("Device.LocalAgent.Subscription.1."));
        assert_eq!(
            store.values(&["Device.DeviceInfo.FriendlyName".into()])["Device.DeviceInfo.FriendlyName"].as_deref(),
            Some("orig")
        );

        // If a controller overwrites FriendlyName after the app, revert keeps the controller's value.
        app_commit(&mut store, vec![add("owned2"), set("Device.DeviceInfo.FriendlyName", "by-app-2")], Some("app:2"))
            .unwrap();
        app_commit(&mut store, vec![set("Device.DeviceInfo.FriendlyName", "by-ctrl")], None).unwrap();
        app_commit(&mut store, vec![Op::RevertOwner { owner: "app:2".into() }], None).unwrap();
        assert!(!store.has_row("Device.LocalAgent.Subscription.2."));
        assert_eq!(
            store.values(&["Device.DeviceInfo.FriendlyName".into()])["Device.DeviceInfo.FriendlyName"].as_deref(),
            Some("by-ctrl")
        );
    }

    #[test]
    fn app_store_budgets_reject_too_many_rows_and_bytes() {
        let path = directory("app-budget");
        let mut store = Store::open(&path).unwrap();
        store.own(vec![
            Def::config("Device.Row.{i}.Name", Kind::Text { max: 2048 }, ""),
            Def::config("Device.Row.{i}.Data", Kind::Text { max: 4096 }, ""),
        ]);
        let add_row = |n: usize| Op::Add {
            table: "Device.Row.".into(),
            number: None,
            values: [("Name".into(), format!("r{n}"))].into(),
        };
        let too_many: Vec<Op> = (0..=MAX_APP_ROWS).map(add_row).collect();
        let Err(refusal) = store.prepare("broker", too_many, |_| false, Some("app:a"), Layer::Provider) else {
            panic!()
        };
        assert_eq!(refusal.reason, Reason::TooMany);

        let big_rows: Vec<Op> = (0..20)
            .map(|n| Op::Add {
                table: "Device.Row.".into(),
                number: None,
                values: [("Name".into(), format!("n{n}")), ("Data".into(), "x".repeat(4000))].into(),
            })
            .collect();
        let Err(refusal) = store.prepare("broker", big_rows, |_| false, Some("app:b"), Layer::Provider) else {
            panic!()
        };
        assert_eq!(refusal.reason, Reason::TooMany);
    }

    #[test]
    fn validate_checks_multi_row_changes_and_collects_all_refusals_without_mutating() {
        let path = directory("validate");
        let mut store = open(&path);
        store.own(vec![
            Def::config("Device.Shelf.{i}.Alias", Kind::Text { max: 16 }, ""),
            Def::config("Device.Shelf.{i}.Book.{i}.Name", Kind::Text { max: 16 }, ""),
            Def::config("Device.Lamp.{i}.On", Kind::row(&["Device.Shelf."]), ""),
        ]);
        let shelf = |alias: &str| Op::Add {
            table: "Device.Shelf.".into(),
            number: None,
            values: [("Alias".into(), alias.into())].into(),
        };
        let book = |shelf_alias: &str, name: &str| Op::Add {
            table: format!("Device.Shelf.[Alias==\"{shelf_alias}\"].Book."),
            number: None,
            values: [("Name".into(), name.into())].into(),
        };
        let lamp = |shelf_ref: &str| Op::Add {
            table: "Device.Lamp.".into(),
            number: None,
            values: [("On".into(), shelf_ref.into())].into(),
        };

        // Seed two shelves and one lamp pointing at shelf 1.
        commit(&path, &mut store, vec![shelf("main"), shelf("other"), lamp("Device.Shelf.1.")]).unwrap();
        let before = store.values(&["Device.".into()]);

        // Valid multi-row validation: Add shelf + nested Add book by Alias + Set + Delete lamp and shelf.
        let valid_ops = vec![
            shelf("top"),
            book("top", "atlas"),
            set("Device.DeviceInfo.FriendlyName", "study"),
            Op::Delete { path: "Device.Lamp.1.".into() },
            Op::Delete { path: "Device.Shelf.1.".into() },
        ];
        let changes = store.validate(&valid_ops, Layer::Provider).expect("multi-row validation passes");
        assert_eq!(changes.get("Device.DeviceInfo.FriendlyName").and_then(|v| v.as_deref()), Some("study"));
        assert_eq!(changes.get("Device.Shelf.3.Book.1.Name").and_then(|v| v.as_deref()), Some("atlas"));
        assert_eq!(store.values(&["Device.".into()]), before);
        assert!(store.unsaved().is_none());

        // Failing Add leaves no partial row behind in `next` for later checks.
        let bad_add = Op::Add {
            table: "Device.Shelf.".into(),
            number: None,
            values: [("Alias".into(), "good".into()), ("NoSuch".into(), "x".into())].into(),
        };
        // Collect multiple refusals across one validate() call.
        let bad_ops = vec![
            bad_add,
            Op::Set { path: "Device.NoSuch.Field".into(), value: "x".into() },
            Op::Set { path: "Device.DeviceInfo.UpTime".into(), value: "1".into() },
            Op::Set { path: "Device.DeviceInfo.FriendlyName".into(), value: "x".repeat(100) },
            Op::Add { table: "Device.Shelf.".into(), number: Some(9), values: BTreeMap::new() },
            Op::Delete { path: "Device.Shelf.1.".into() },
            shelf("other"),
            lamp("Device.Shelf.99."),
        ];
        let refusals = store.validate(&bad_ops, Layer::Provider).unwrap_err();
        let pairs: Vec<(usize, Reason)> = refusals.iter().map(|r| (r.op, r.reason)).collect();
        assert!(pairs.contains(&(0, Reason::UnknownPath)), "{refusals:?}");
        assert!(pairs.contains(&(1, Reason::UnknownPath)), "{refusals:?}");
        assert!(pairs.contains(&(2, Reason::NotWritable)), "{refusals:?}");
        assert!(pairs.contains(&(3, Reason::BadValue)), "{refusals:?}");
        assert!(pairs.contains(&(4, Reason::NotWritable)), "{refusals:?}");
        assert!(pairs.contains(&(7, Reason::NoSuchRow)), "{refusals:?}");
        assert!(pairs.contains(&(6, Reason::Taken)), "{refusals:?}");
        assert!(pairs.contains(&(5, Reason::InUse)), "{refusals:?}");
        assert_eq!(store.values(&["Device.".into()]), before);
        assert!(store.unsaved().is_none());
    }

    #[test]
    fn runtime_state_persists_survives_undo_and_writes_once_per_change() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingFlash {
            bytes: Vec<u8>,
            writes: Arc<AtomicUsize>,
        }
        impl crate::log::Flash for CountingFlash {
            fn shape(&self) -> (u32, u32, u32) {
                (2048, 8192, 65536)
            }
            fn read(&self, at: u32, into: &mut [u8]) -> io::Result<()> {
                let s = at as usize;
                into.copy_from_slice(&self.bytes[s..s + into.len()]);
                Ok(())
            }
            fn write(&mut self, at: u32, data: &[u8]) -> io::Result<()> {
                let s = at as usize;
                for (dst, src) in self.bytes[s..s + data.len()].iter_mut().zip(data) {
                    *dst &= *src;
                }
                self.writes.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            fn erase(&mut self, at: u32) -> io::Result<()> {
                let s = at as usize;
                self.bytes[s..s + 8192].fill(0xff);
                Ok(())
            }
        }

        let path = directory("runtime");
        let mut store = open(&path);
        assert_eq!(store.remembered("network"), None);
        assert!(!store.remember("network", String::new()));
        assert!(store.unsaved().is_none());

        let writes = Arc::new(AtomicUsize::new(0));
        let (mut log, initial) =
            crate::log::Log::open(CountingFlash { bytes: vec![0xff; 65536], writes: Arc::clone(&writes) }).unwrap();
        assert!(initial.is_none());

        // Oversized values are refused and do not mark dirty.
        assert!(!store.remember("network", "x".repeat(MAX_RUNTIME_BYTES + 1)));
        assert!(store.unsaved().is_none());

        // First change writes once; repeating the same value writes zero times.
        let p1 = "Device.IP.Interface.2.=2001:db8:1:2::\n";
        assert!(store.remember("network", p1.into()));
        let bytes = store.unsaved().unwrap();
        log.save(&bytes).unwrap();
        assert_eq!(writes.load(Ordering::Relaxed), 1);
        assert!(!store.remember("network", p1.into()));
        assert!(store.unsaved().is_none());
        assert_eq!(writes.load(Ordering::Relaxed), 1);

        // Simulate daily prefix changes: exactly one flash write per change, zero on renewal.
        for day in 2..=4 {
            let p = format!("Device.IP.Interface.2.=2001:db8:{day}:2::\n");
            assert!(store.remember("network", p));
            let b = store.unsaved().unwrap();
            log.save(&b).unwrap();
            assert!(!store.remember("network", format!("Device.IP.Interface.2.=2001:db8:{day}:2::\n")));
            assert!(store.unsaved().is_none());
        }
        assert_eq!(writes.load(Ordering::Relaxed), 4);

        // Save latest state to disk and verify reopen + reachability trial swap keep runtime state.
        let latest = "Device.IP.Interface.2.=2001:db8:9:2::\n";
        assert!(store.remember("network", latest.into()));
        let b = store.unsaved().unwrap();
        log.save(&b).unwrap();
        save(&path, &b).unwrap();

        let mut disk_store = open(&path);
        assert_eq!(disk_store.remembered("network"), Some(latest));
        disk_store.own(vec![Def::config("Device.DeviceInfo.FriendlyName", Kind::Text { max: 32 }, "")]);
        let prepared = disk_store
            .prepare("usp", vec![set("Device.DeviceInfo.FriendlyName", "trial")], |_| true, None, Layer::Provider)
            .unwrap();
        disk_store.settle(true);
        assert!(disk_store.on_trial());
        assert_eq!(Store::read(Some(&prepared.bytes)).remembered("network"), Some(latest));
        disk_store.swap();
        assert_eq!(disk_store.remembered("network"), Some(latest));
        disk_store.prove();
        let _ = disk_store.unsaved().unwrap();

        let reopened = Store::read(Some(&b));
        assert_eq!(reopened.remembered("network"), Some(latest));
    }

    #[test]
    fn migrates_legacy_endpoint_lower_layers_to_ssid_reference() {
        let mut cfg = Config::default();
        cfg.rows.insert("Device.WiFi.SSID.1.".into());
        cfg.rows.insert("Device.WiFi.SSID.5.".into());
        cfg.rows.insert("Device.WiFi.EndPoint.1.".into());
        cfg.rows.insert("Device.Bridging.Bridge.1.Port.8.".into());
        cfg.next.insert("Device.WiFi.SSID.".into(), 6);
        cfg.values.insert("Device.WiFi.EndPoint.1.Enable".into(), "true".into());
        cfg.values.insert("Device.WiFi.EndPoint.1.LowerLayers".into(), "Device.WiFi.Radio.3".into());
        cfg.values.insert("Device.Bridging.Bridge.1.Port.8.LowerLayers".into(), "Device.WiFi.EndPoint.1".into());
        let saved = serde_json::to_vec(&cfg).unwrap();

        let store = Store::read(Some(&saved));
        assert!(store.config.rows.contains("Device.WiFi.SSID.6."));
        assert_eq!(store.config.values.get("Device.WiFi.SSID.6.Alias").map(String::as_str), Some("backhaul-sta-6"));
        assert_eq!(store.config.values.get("Device.WiFi.SSID.6.Enable").map(String::as_str), Some("true"));
        assert_eq!(
            store.config.values.get("Device.WiFi.SSID.6.LowerLayers").map(String::as_str),
            Some("Device.WiFi.Radio.3")
        );
        assert_eq!(store.config.values.get("Device.WiFi.SSID.6.SSID").map(String::as_str), Some(""));
        assert_eq!(
            store.config.values.get("Device.WiFi.EndPoint.1.SSIDReference").map(String::as_str),
            Some("Device.WiFi.SSID.6")
        );
        assert!(!store.config.values.contains_key("Device.WiFi.EndPoint.1.LowerLayers"));
        assert_eq!(
            store.config.values.get("Device.Bridging.Bridge.1.Port.8.LowerLayers").map(String::as_str),
            Some("Device.WiFi.SSID.6")
        );
        assert!(!store.unsaved);
        assert!(!migrate_legacy_endpoints(&mut store.config.clone()));
    }

    #[test]
    fn subscriber_overrides_survive_image_upgrades_and_update_reset_baseline() {
        let path = directory("sub-upgrade");
        let mut store = Store::open(&path).unwrap();
        store.own(vec![
            Def::config("Device.DeviceInfo.FriendlyName", Kind::Text { max: 32 }, "default"),
            Def::config("Device.DeviceInfo.ProvisioningCode", Kind::Text { max: 32 }, ""),
            Def::config("Device.PortMap.{i}.Alias", Kind::Text { max: 32 }, ""),
            Def::config("Device.PortMap.{i}.Desc", Kind::Text { max: 32 }, ""),
            Def::status("Device.PortMap.{i}.Status", Kind::Text { max: 16 }),
        ]);
        let row_v1 = |desc: &str| FirstRow {
            table: "Device.PortMap.".into(),
            number: Some(1),
            place: None,
            values: [("Alias".into(), "prov-1".into()), ("Desc".into(), desc.into())].into(),
        };
        let single = |name: &str, val: &str| FirstRow {
            table: "Device.DeviceInfo.".into(),
            number: None,
            place: None,
            values: [(name.into(), val.into())].into(),
        };
        store.model(vec![single("FriendlyName", "isp-v1"), row_v1("v1")]);
        store.first().unwrap();
        assert_eq!(store.config.values.get("Device.DeviceInfo.FriendlyName").map(String::as_str), Some("isp-v1"));
        assert_eq!(store.config.values.get("Device.PortMap.1.Desc").map(String::as_str), Some("v1"));

        // Subscriber edits single value twice and edits provider row field; adds own row.
        let sub_commit = |store: &mut Store, ops: Vec<Op>, owner: Option<&str>| -> Result<(), Refusal> {
            let made = store.prepare("sub", ops, |_| false, owner, Layer::Subscriber)?;
            save(&path, &made.bytes).unwrap();
            store.settle(true);
            Ok(())
        };
        sub_commit(
            &mut store,
            vec![
                set("Device.DeviceInfo.FriendlyName", "mine-1"),
                set("Device.PortMap.1.Desc", "my-desc"),
                Op::Add {
                    table: "Device.PortMap.".into(),
                    number: None,
                    values: [("Alias".into(), "sub-1".into()), ("Desc".into(), "mine".into())].into(),
                },
            ],
            Some("app:ui"),
        )
        .unwrap();
        // Second subscriber edit must preserve original provider baseline, not "mine-1".
        sub_commit(&mut store, vec![set("Device.DeviceInfo.FriendlyName", "mine-2")], Some("app:ui")).unwrap();
        assert_eq!(
            store.config.subscriber.overrides.get("Device.DeviceInfo.FriendlyName").and_then(|v| v.as_deref()),
            Some("isp-v1")
        );

        // New image updates FriendlyName and PortMap.1.Desc and drops PortMap.1. from image defaults.
        store.model(vec![single("FriendlyName", "isp-v2"), single("ProvisioningCode", "p2")]);
        store.first().unwrap();
        // Subscriber edits stay live, and the row with active subscriber override is preserved.
        assert_eq!(store.config.values.get("Device.DeviceInfo.FriendlyName").map(String::as_str), Some("mine-2"));
        assert_eq!(store.config.values.get("Device.PortMap.1.Desc").map(String::as_str), Some("my-desc"));
        assert!(store.has_row("Device.PortMap.1."));
        assert_eq!(store.config.values.get("Device.DeviceInfo.ProvisioningCode").map(String::as_str), Some("p2"));
        // Underlying baseline updated to the new image default.
        assert_eq!(
            store.config.subscriber.overrides.get("Device.DeviceInfo.FriendlyName").and_then(|v| v.as_deref()),
            Some("isp-v2")
        );

        // ResetSubscriber restores the NEW image default and removes subscriber-added row.
        store.publish([("Device.PortMap.2.Status".into(), "Up".into())].into());
        assert!(store.has_row("Device.PortMap.2."));
        let made = store.prepare("test", vec![Op::ResetSubscriber], |_| false, None, Layer::Provider).unwrap();
        save(&path, &made.bytes).unwrap();
        store.settle(true);
        assert!(made.deleted.contains(&"Device.PortMap.2.".to_string()));
        store.withdraw(&made.deleted);
        assert_eq!(store.config.values.get("Device.DeviceInfo.FriendlyName").map(String::as_str), Some("isp-v2"));
        assert_eq!(store.config.values.get("Device.PortMap.1.Desc").map(String::as_str), Some("v1"));
        assert!(store.has_row("Device.PortMap.1."));
        assert!(!store.has_row("Device.PortMap.2."));
        assert!(store.config.subscriber.is_empty());
    }

    #[test]
    fn provider_set_overrides_subscriber_and_subscriber_cannot_delete_provider_rows() {
        let path = directory("sub-rules");
        let mut store = Store::open(&path).unwrap();
        store.own(vec![
            Def::config("Device.DeviceInfo.FriendlyName", Kind::Text { max: 32 }, "default"),
            Def::config("Device.PortMap.{i}.Alias", Kind::Text { max: 32 }, ""),
        ]);
        // Provider adds row 1 and sets FriendlyName.
        commit(
            &path,
            &mut store,
            vec![
                set("Device.DeviceInfo.FriendlyName", "isp"),
                Op::Add {
                    table: "Device.PortMap.".into(),
                    number: None,
                    values: [("Alias".into(), "prov".into())].into(),
                },
            ],
        )
        .unwrap();

        // Subscriber edits FriendlyName and adds row 2.
        let made = store
            .prepare(
                "broker",
                vec![
                    set("Device.DeviceInfo.FriendlyName", "sub"),
                    Op::Add {
                        table: "Device.PortMap.".into(),
                        number: None,
                        values: [("Alias".into(), "mine".into())].into(),
                    },
                ],
                |_| false,
                Some("app:ui"),
                Layer::Subscriber,
            )
            .unwrap();
        save(&path, &made.bytes).unwrap();
        store.settle(true);

        // Subscriber cannot delete provider row 1 (both validate and prepare refuse with PermissionDenied).
        let del_prov = vec![Op::Delete { path: "Device.PortMap.1.".into() }];
        let val_err = store.validate(&del_prov, Layer::Subscriber).unwrap_err();
        assert_eq!(val_err[0].reason, Reason::PermissionDenied);
        let prep_err = store.prepare("broker", del_prov, |_| false, Some("app:ui"), Layer::Subscriber).err().unwrap();
        assert_eq!(prep_err.reason, Reason::PermissionDenied);

        // Subscriber CAN delete its own row 2.
        let made = store
            .prepare(
                "broker",
                vec![Op::Delete { path: "Device.PortMap.2.".into() }],
                |_| false,
                Some("app:ui"),
                Layer::Subscriber,
            )
            .unwrap();
        save(&path, &made.bytes).unwrap();
        store.settle(true);
        assert!(!store.has_row("Device.PortMap.2."));

        // Provider Set overrides subscriber immediately and clears subscriber override.
        commit(&path, &mut store, vec![set("Device.DeviceInfo.FriendlyName", "sec-fix")]).unwrap();
        assert_eq!(store.config.values.get("Device.DeviceInfo.FriendlyName").map(String::as_str), Some("sec-fix"));
        assert!(!store.config.subscriber.overrides.contains_key("Device.DeviceInfo.FriendlyName"));

        // ResetSubscriber leaves provider's sec-fix and provider row 1 untouched.
        commit(&path, &mut store, vec![Op::ResetSubscriber]).unwrap();
        assert_eq!(store.config.values.get("Device.DeviceInfo.FriendlyName").map(String::as_str), Some("sec-fix"));
        assert!(store.has_row("Device.PortMap.1."));
    }

    #[test]
    fn subscriber_app_writes_survive_uninstall_while_provider_app_writes_revert() {
        let path = directory("sub-uninstall");
        let mut store = Store::open(&path).unwrap();
        store.own(vec![
            Def::config("Device.DeviceInfo.FriendlyName", Kind::Text { max: 32 }, "default"),
            Def::config("Device.PortMap.{i}.Alias", Kind::Text { max: 32 }, ""),
            Def::config("Device.LocalAgent.Subscription.{i}.ID", Kind::Text { max: 32 }, ""),
        ]);
        commit(&path, &mut store, vec![set("Device.DeviceInfo.FriendlyName", "orig")]).unwrap();

        // Subscriber UI app modifies FriendlyName, adds PortMap row, and adds a Subscription row.
        let made = store
            .prepare(
                "broker",
                vec![
                    set("Device.DeviceInfo.FriendlyName", "home-ui"),
                    Op::Add {
                        table: "Device.PortMap.".into(),
                        number: None,
                        values: [("Alias".into(), "plex".into())].into(),
                    },
                    add("ui-sub"),
                ],
                |_| false,
                Some("app:ui"),
                Layer::Subscriber,
            )
            .unwrap();
        save(&path, &made.bytes).unwrap();
        store.settle(true);

        // Provider service app adds a separate PortMap row.
        let made = store
            .prepare(
                "broker",
                vec![Op::Add {
                    table: "Device.PortMap.".into(),
                    number: None,
                    values: [("Alias".into(), "svc".into())].into(),
                }],
                |_| false,
                Some("app:svc"),
                Layer::Provider,
            )
            .unwrap();
        save(&path, &made.bytes).unwrap();
        store.settle(true);

        // Uninstalling UI app removes its Subscription row, preserves FriendlyName and subscriber PortMap.1.
        commit(&path, &mut store, vec![Op::RevertOwner { owner: "app:ui".into() }]).unwrap();
        assert_eq!(store.config.values.get("Device.DeviceInfo.FriendlyName").map(String::as_str), Some("home-ui"));
        assert!(store.has_row("Device.PortMap.1."));
        assert!(!store.has_row("Device.LocalAgent.Subscription.1."));

        // Uninstalling provider service app reverts its PortMap.2.
        commit(&path, &mut store, vec![Op::RevertOwner { owner: "app:svc".into() }]).unwrap();
        assert!(!store.has_row("Device.PortMap.2."));
    }

    #[test]
    fn legacy_config_without_subscriber_migrates_to_provider_layer() {
        let legacy = br#"{"values":{"Device.DeviceInfo.FriendlyName":"old"},"rows":[],"places":{},"next":{},"commits":[],"last_commit":1}"#;
        let mut store = Store::read(Some(legacy));
        store.own(vec![Def::config("Device.DeviceInfo.FriendlyName", Kind::Text { max: 32 }, "default")]);
        assert!(store.config.subscriber.is_empty());
        assert_eq!(store.config.values.get("Device.DeviceInfo.FriendlyName").map(String::as_str), Some("old"));
        // ResetSubscriber keeps legacy provider value intact.
        let made = store.prepare("usp", vec![Op::ResetSubscriber], |_| false, None, Layer::Provider).unwrap();
        store.settle(true);
        assert!(made.changes.is_empty());
        assert_eq!(store.config.values.get("Device.DeviceInfo.FriendlyName").map(String::as_str), Some("old"));
    }

    #[test]
    fn apply_factory_reset_restores_first_json_defaults() {
        let path = directory("factory-reset");
        let mut store = Store::open(&path).unwrap();
        store.own(vec![
            Def::config("Device.DeviceInfo.FriendlyName", Kind::Text { max: 32 }, "default"),
            Def::config("Device.PortMap.{i}.Alias", Kind::Text { max: 32 }, ""),
        ]);
        store.model(vec![FirstRow {
            table: "Device.DeviceInfo.".into(),
            number: None,
            place: None,
            values: [("FriendlyName".into(), "isp-default".into())].into(),
        }]);
        store.first().unwrap();
        commit(
            &path,
            &mut store,
            vec![
                set("Device.DeviceInfo.FriendlyName", "provider-edit"),
                Op::Add {
                    table: "Device.PortMap.".into(),
                    number: None,
                    values: [("Alias".into(), "extra".into())].into(),
                },
            ],
        )
        .unwrap();
        let diff = store.apply_factory_reset();
        assert_eq!(diff.get("Device.DeviceInfo.FriendlyName").and_then(|v| v.as_deref()), Some("isp-default"));
        assert!(!store.has_row("Device.PortMap.1."));
        assert_eq!(store.config.values.get("Device.DeviceInfo.FriendlyName").map(String::as_str), Some("isp-default"));
    }

    #[test]
    fn commit_history_omits_values_and_enforces_count_and_byte_bounds() {
        let path = directory("commit-bounds");
        let mut store = Store::open(&path).unwrap();
        let mut defs = vec![Def::config("Device.Secret", Kind::Secret { max: 64 }, "")];
        for i in 0..40 {
            defs.push(Def::config(&format!("Device.Item{i}"), Kind::Text { max: 64 }, ""));
        }
        store.own(defs);

        // Secret values must never appear in serialized commit history; paths are deduplicated and capped.
        let mut ops = vec![set("Device.Secret", "super-secret-value")];
        for i in 0..40 {
            ops.push(set(&format!("Device.Item{i}"), "v"));
        }
        ops.push(set("Device.Item0", "v2"));
        commit(&path, &mut store, ops).unwrap();
        let commits_json = serde_json::to_string(&store.config.commits).unwrap();
        assert!(!commits_json.contains("super-secret-value"), "secret leaked into commits: {commits_json}");
        let last = store.config.commits.back().unwrap();
        assert!(last.ops.is_empty());
        assert_eq!(last.paths.len(), MAX_COMMIT_PATHS);
        assert!(last.paths.contains(&"Device.Secret".to_string()));

        // Pushing past COMMITS_KEPT trims old entries.
        for i in 0..(COMMITS_KEPT + 10) {
            commit(&path, &mut store, vec![set("Device.Item0", &format!("n{i}"))]).unwrap();
        }
        assert!(store.config.commits.len() <= COMMITS_KEPT);
        let serialized_len = serde_json::to_vec(&store.config.commits).unwrap().len();
        assert!(serialized_len <= MAX_COMMIT_HISTORY_BYTES, "commits too large: {serialized_len}");
        let expected_ts = store.config.commits.iter().map(|c| c.unix_time).max().unwrap();
        assert_eq!(store.last_commit().as_secs(), expected_ts);

        // Legacy saved config with a large op payload deserializes cleanly and is bounded on next commit.
        let big_op = Op::Set { path: "Device.Item0".into(), value: "x".repeat(MAX_COMMIT_HISTORY_BYTES + 2048) };
        let legacy = Config {
            commits: VecDeque::from([Commit {
                number: 1,
                unix_time: 12345,
                author: "old".into(),
                paths: Vec::new(),
                ops: vec![big_op],
            }]),
            last_commit: 1,
            ..Config::default()
        };
        let mut legacy_store = Store::read(Some(&serde_json::to_vec(&legacy).unwrap()));
        legacy_store.own(vec![Def::config("Device.Item0", Kind::Text { max: 64 }, "")]);
        assert_eq!(legacy_store.last_commit().as_secs(), 12345);
        commit(&path, &mut legacy_store, vec![set("Device.Item0", "small")]).unwrap();
        let bounded = serde_json::to_vec(&legacy_store.config.commits).unwrap().len();
        assert!(bounded <= MAX_COMMIT_HISTORY_BYTES, "legacy ops not evicted: {bounded}");
    }

    #[test]
    fn subscriber_budget_enforces_row_override_and_byte_limits_while_allowing_deletes() {
        let path = directory("sub-budget");
        let mut store = Store::open(&path).unwrap();
        let mut defs = Vec::new();
        for t in ["A", "B", "C"] {
            defs.push(Def::config(&format!("Device.{t}.{{i}}.Name"), Kind::Text { max: 64 }, ""));
            defs.push(Def::config(&format!("Device.{t}.{{i}}.Data"), Kind::Text { max: 4096 }, ""));
        }
        for i in 0..=MAX_SUBSCRIBER_OVERRIDES {
            defs.push(Def::config(&format!("Device.Opt{i}"), Kind::Text { max: 64 }, "d"));
        }
        store.own(defs);

        let add_in = |table: &str, name: &str, data: &str| Op::Add {
            table: format!("Device.{table}."),
            number: None,
            values: [("Name".into(), name.into()), ("Data".into(), data.into())].into(),
        };
        let sub_commit = |store: &mut Store, ops: Vec<Op>| -> Result<(), Refusal> {
            let made = store.prepare("broker", ops, |_| false, Some("app:ui"), Layer::Subscriber)?;
            save(&path, &made.bytes).unwrap();
            store.settle(true);
            Ok(())
        };

        // 1. Aggregate row limit across multiple tables (50 + 50 + 28 = 128 ok, 129th fails).
        sub_commit(&mut store, (0..50).map(|i| add_in("A", &format!("a{i}"), "")).collect()).unwrap();
        sub_commit(&mut store, (0..50).map(|i| add_in("B", &format!("b{i}"), "")).collect()).unwrap();
        sub_commit(&mut store, (0..28).map(|i| add_in("C", &format!("c{i}"), "")).collect()).unwrap();
        let one_more = vec![add_in("C", "overflow", "")];
        assert_eq!(store.validate(&one_more, Layer::Subscriber).unwrap_err()[0].reason, Reason::TooMany);
        assert_eq!(sub_commit(&mut store, one_more).unwrap_err().reason, Reason::TooMany);

        // Deleting a subscriber row succeeds even at the row limit.
        sub_commit(&mut store, vec![Op::Delete { path: "Device.C.28.".into() }]).unwrap();
        sub_commit(&mut store, vec![add_in("C", "ok-again", "")]).unwrap();

        // 2. Subscriber byte limit (> 64 KiB).
        let big_store_path = directory("sub-budget-bytes");
        let mut big = Store::open(&big_store_path).unwrap();
        big.own(vec![
            Def::config("Device.D.{i}.Name", Kind::Text { max: 64 }, ""),
            Def::config("Device.D.{i}.Data", Kind::Text { max: 4096 }, ""),
        ]);
        let payload = "x".repeat(4000);
        let too_big: Vec<Op> = (0..20).map(|i| add_in("D", &format!("d{i}"), &payload)).collect();
        assert_eq!(big.validate(&too_big, Layer::Subscriber).unwrap_err()[0].reason, Reason::TooMany);
        let err = big.prepare("broker", too_big, |_| false, Some("app:ui"), Layer::Subscriber).err().unwrap();
        assert_eq!(err.reason, Reason::TooMany);

        // Shrinking an over-limit subscriber row is allowed.
        let seeded =
            big.prepare("broker", vec![add_in("D", "d0", &payload)], |_| false, None, Layer::Provider).unwrap();
        big.settle(true);
        let _ = seeded;
        let _ = big
            .prepare("broker", vec![set("Device.D.1.Data", &payload)], |_| false, Some("app:ui"), Layer::Subscriber)
            .unwrap();
        big.settle(true);
        big.config.subscriber.rows.insert("Device.D.1.".into());
        let shrink = vec![set("Device.D.1.Data", "small")];
        big.prepare("broker", shrink, |_| false, Some("app:ui"), Layer::Subscriber).unwrap();
        big.settle(true);

        // 3. Subscriber override count limit (256 ok, 257th fails).
        let ov_path = directory("sub-budget-overrides");
        let mut ov = Store::open(&ov_path).unwrap();
        let mut ov_defs = Vec::new();
        for i in 0..=MAX_SUBSCRIBER_OVERRIDES {
            ov_defs.push(Def::config(&format!("Device.Opt{i}"), Kind::Text { max: 16 }, "d"));
        }
        ov.own(ov_defs);
        let ok_ops: Vec<Op> = (0..MAX_SUBSCRIBER_OVERRIDES).map(|i| set(&format!("Device.Opt{i}"), "s")).collect();
        ov.prepare("broker", ok_ops, |_| false, Some("app:ui"), Layer::Subscriber).unwrap();
        ov.settle(true);
        let extra = vec![set(&format!("Device.Opt{MAX_SUBSCRIBER_OVERRIDES}"), "s")];
        assert_eq!(ov.validate(&extra, Layer::Subscriber).unwrap_err()[0].reason, Reason::TooMany);
        let err = ov.prepare("broker", extra, |_| false, Some("app:ui"), Layer::Subscriber).err().unwrap();
        assert_eq!(err.reason, Reason::TooMany);
    }
}

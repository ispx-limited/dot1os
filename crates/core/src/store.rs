//! What the gateway should do and what it is doing.
//!
//! Configuration changes only through `commit`, which applies as a whole or
//! not at all, and is on disk before anyone hears of it.

use dot1os_bus::{Def, Op, Reason, Refusal, is_instance, template, under};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const COMMITS_KEPT: usize = 50;
const OPS_IN_A_COMMIT: usize = 256;
const ROWS_IN_A_TABLE: usize = 64;

pub type Changes = BTreeMap<String, Option<String>>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Commit {
    pub number: u64,
    pub unix_time: u64,
    pub author: String,
    pub ops: Vec<Op>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Config {
    values: BTreeMap<String, String>,
    rows: BTreeSet<String>,
    /// The next instance number for each table. Numbers are not used twice, so
    /// a controller that remembers an old one never reaches a different row.
    next: BTreeMap<String, u32>,
    commits: VecDeque<Commit>,
    last_commit: u64,
}

pub struct Store {
    directory: PathBuf,
    config: Config,
    defs: BTreeMap<String, (String, Def)>,
    status: BTreeMap<String, String>,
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
        Ok(Store { directory: directory.into(), config, defs: BTreeMap::new(), status: BTreeMap::new() })
    }

    /// Takes over the parameters a manager answers for, and returns the
    /// configuration it now has. A path that has another owner is left alone.
    pub fn own(&mut self, owner: &str, defs: Vec<Def>) -> Changes {
        let mut changes = Changes::new();
        for def in defs {
            if self.defs.get(&def.path).is_some_and(|(other, _)| other != owner) {
                eprintln!("core: {owner} may not take {} from its owner", def.path);
                continue;
            }
            if def.writable {
                for path in self.instances(&def.path) {
                    let saved = self.config.values.get(&path).filter(|v| def.kind.accepts(v));
                    changes.insert(path, Some(saved.unwrap_or(&def.default).clone()));
                }
            }
            self.defs.insert(def.path.clone(), (owner.into(), def));
        }
        changes
    }

    /// Adds the rows a new gateway starts with. Does nothing to a table that
    /// has ever had a row, so one that was deleted stays deleted.
    pub fn first_rows(&mut self, owner: &str, rows: Vec<Op>) -> Changes {
        let new = rows
            .into_iter()
            .filter(|op| matches!(op, Op::Add { table, .. } if !self.config.next.contains_key(table)))
            .collect::<Vec<_>>();
        if new.is_empty() {
            return Changes::new();
        }
        match self.commit(owner, new) {
            Ok((_, changes)) => changes,
            Err(refusal) => {
                eprintln!("core: first rows of {owner} refused: {refusal:?}");
                Changes::new()
            }
        }
    }

    /// Records what a manager reports, and returns what is new in it.
    pub fn publish(&mut self, owner: &str, values: BTreeMap<String, String>) -> Changes {
        let mut changes = Changes::new();
        for (path, value) in values {
            let known = self
                .defs
                .get(&template(&path))
                .is_some_and(|(by, def)| by == owner && !def.writable && def.kind.accepts(&value));
            if !known {
                eprintln!("core: {owner} may not publish {path}, or its value is wrong");
            } else if self.status.get(&path) != Some(&value) {
                self.status.insert(path.clone(), value.clone());
                changes.insert(path, Some(value));
            }
        }
        changes
    }

    pub fn commit(&mut self, author: &str, ops: Vec<Op>) -> Result<(Vec<String>, Changes), Refusal> {
        if ops.len() > OPS_IN_A_COMMIT {
            return Err(Refusal { op: OPS_IN_A_COMMIT, path: String::new(), reason: Reason::TooMany });
        }
        let mut next = self.config.clone();
        let mut changes = Changes::new();
        let mut touched = Vec::with_capacity(ops.len());
        for (index, op) in ops.iter().enumerate() {
            let path = self.apply(&mut next, op, &mut changes).map_err(|(path, reason)| Refusal {
                op: index,
                path,
                reason,
            })?;
            touched.push(path);
        }
        next.last_commit += 1;
        next.commits.push_back(Commit {
            number: next.last_commit,
            unix_time: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
            author: author.into(),
            ops,
        });
        while next.commits.len() > COMMITS_KEPT {
            next.commits.pop_front();
        }
        self.save(&next).map_err(|error| {
            eprintln!("core: cannot save the configuration: {error}");
            Refusal { op: 0, path: String::new(), reason: Reason::NotSaved }
        })?;
        self.config = next;
        Ok((touched, changes))
    }

    fn apply(&self, config: &mut Config, op: &Op, changes: &mut Changes) -> Result<String, (String, Reason)> {
        match op {
            Op::Set { path, value } => {
                self.set(config, path, value, changes)?;
                Ok(path.clone())
            }
            Op::Add { table, values } => {
                let no = |reason| (table.clone(), reason);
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
                let number = config.next.entry(table.clone()).or_insert(1);
                let row = format!("{table}{number}.");
                *number += 1;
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
                config.rows.retain(|row| !under(row, path));
                let gone = config.values.keys().filter(|p| under(p, path)).cloned().collect::<Vec<_>>();
                for value in gone {
                    config.values.remove(&value);
                    changes.insert(value, None);
                }
                Ok(path.clone())
            }
        }
    }

    fn set(&self, config: &mut Config, path: &str, value: &str, changes: &mut Changes) -> Result<(), (String, Reason)> {
        let no = |reason| (path.to_string(), reason);
        // `{i}` belongs to the definitions. In a real path it is a mistake.
        let known = Some(path).filter(|path| !path.contains('{'));
        let (_, def) = known.and_then(|path| self.defs.get(&template(path))).ok_or(no(Reason::UnknownPath))?;
        if parent_row(path).is_some_and(|row| def.writable && !config.rows.contains(&row)) {
            return Err(no(Reason::UnknownPath));
        }
        if !def.writable {
            return Err(no(Reason::NotWritable));
        }
        if !def.kind.accepts(value) {
            return Err(no(Reason::BadValue));
        }
        config.values.insert(path.into(), value.into());
        changes.insert(path.into(), Some(value.into()));
        Ok(())
    }

    /// Written beside the old one and moved over it, so a power cut leaves
    /// either the old configuration or the new one.
    fn save(&self, config: &Config) -> io::Result<()> {
        let current = self.directory.join("config.json");
        let new = self.directory.join("config.new.json");
        let mut file = File::create(&new)?;
        file.write_all(&serde_json::to_vec(config)?)?;
        file.sync_all()?;
        if current.exists() {
            fs::copy(&current, self.directory.join("config.previous.json"))?;
        }
        fs::rename(&new, &current)?;
        File::open(&self.directory)?.sync_all()
    }

    pub fn known(&self, prefixes: &[String]) -> Vec<Def> {
        self.defs
            .values()
            .filter(|(_, def)| prefixes.iter().any(|p| under(&def.path, &template(p))))
            .map(|(_, def)| def.clone())
            .collect()
    }

    pub fn values(&self, prefixes: &[String]) -> Changes {
        let mut all: Changes = self.status.iter().map(|(p, v)| (p.clone(), Some(v.clone()))).collect();
        for (_, def) in self.defs.values().filter(|(_, def)| def.writable) {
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
        self.defs.range(row.clone()..).map(|(_, (_, def))| def).take_while(|def| def.path.starts_with(&row)).collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    use dot1os_bus::Kind;

    const TABLE: &str = "Device.LocalAgent.Subscription.";

    fn directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("dot1os-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        path
    }

    fn open(path: &Path) -> Store {
        let mut store = Store::open(path).unwrap();
        store.own(
            "usp",
            vec![
                Def::config("Device.LocalAgent.Subscription.{i}.ID", Kind::Text { max: 64 }, ""),
                Def::config("Device.LocalAgent.Subscription.{i}.Enable", Kind::Bool, "false"),
            ],
        );
        store.own(
            "system",
            vec![
                Def::config("Device.DeviceInfo.FriendlyName", Kind::Text { max: 8 }, "home"),
                Def::status("Device.DeviceInfo.UpTime", Kind::Uint),
            ],
        );
        store
    }

    fn set(path: &str, value: &str) -> Op {
        Op::Set { path: path.into(), value: value.into() }
    }

    fn add(id: &str) -> Op {
        Op::Add { table: TABLE.into(), values: [("ID".to_string(), id.to_string())].into() }
    }

    #[test]
    fn a_commit_applies_as_a_whole_or_not_at_all() {
        let mut store = open(&directory("whole"));
        let before = store.values(&["Device.".into()]);
        let refusal = store
            .commit("test", vec![set("Device.DeviceInfo.FriendlyName", "attic"), set("Device.DeviceInfo.UpTime", "1")])
            .unwrap_err();
        assert_eq!((refusal.op, refusal.reason), (1, Reason::NotWritable));
        assert_eq!(store.values(&["Device.".into()]), before);
        assert_eq!(store.config.last_commit, 0);
    }

    #[test]
    fn a_commit_survives_a_restart() {
        let path = directory("restart");
        let mut store = open(&path);
        store.commit("test", vec![set("Device.DeviceInfo.FriendlyName", "attic"), add("a")]).unwrap();
        let store = open(&path);
        let values = store.values(&["Device.".into()]);
        assert_eq!(values["Device.DeviceInfo.FriendlyName"].as_deref(), Some("attic"));
        assert_eq!(values["Device.LocalAgent.Subscription.1.ID"].as_deref(), Some("a"));
        assert_eq!(values["Device.LocalAgent.Subscription.1.Enable"].as_deref(), Some("false"));
        assert_eq!(store.config.commits.back().unwrap().author, "test");
    }

    #[test]
    fn a_damaged_file_falls_back_to_the_one_before() {
        let path = directory("damaged");
        let mut store = open(&path);
        store.commit("test", vec![set("Device.DeviceInfo.FriendlyName", "one")]).unwrap();
        store.commit("test", vec![set("Device.DeviceInfo.FriendlyName", "two")]).unwrap();
        fs::write(path.join("config.json"), "{\"values\":").unwrap();
        let values = open(&path).values(&["Device.".into()]);
        assert_eq!(values["Device.DeviceInfo.FriendlyName"].as_deref(), Some("one"));
    }

    #[test]
    fn a_change_that_cannot_be_saved_is_not_made() {
        let path = directory("unsaved");
        let mut store = open(&path);
        fs::remove_dir_all(&path).unwrap();
        let refusal = store.commit("test", vec![set("Device.DeviceInfo.FriendlyName", "x")]).unwrap_err();
        assert_eq!(refusal.reason, Reason::NotSaved);
        assert_eq!(store.values(&["Device.".into()])["Device.DeviceInfo.FriendlyName"].as_deref(), Some("home"));
    }

    #[test]
    fn a_row_number_is_never_used_twice() {
        let mut store = open(&directory("rows"));
        let (rows, _) = store.commit("test", vec![add("a"), add("b")]).unwrap();
        assert_eq!(rows, ["Device.LocalAgent.Subscription.1.", "Device.LocalAgent.Subscription.2."]);
        let (_, changes) = store.commit("test", vec![Op::Delete { path: rows[1].clone() }]).unwrap();
        assert_eq!(changes["Device.LocalAgent.Subscription.2.ID"], None);
        assert_eq!(store.commit("test", vec![add("c")]).unwrap().0, ["Device.LocalAgent.Subscription.3."]);
        let missing = set("Device.LocalAgent.Subscription.2.ID", "z");
        assert_eq!(store.commit("test", vec![missing]).unwrap_err().reason, Reason::UnknownPath);
    }

    #[test]
    fn a_path_must_be_a_real_one() {
        let mut store = open(&directory("real"));
        for path in ["Device.LocalAgent.Subscription.{i}.ID", "Device.LocalAgent.Subscription.01.ID", "Device.", ""] {
            assert_eq!(store.commit("test", vec![set(path, "x")]).unwrap_err().reason, Reason::UnknownPath, "{path}");
        }
    }

    #[test]
    fn first_rows_come_once() {
        let mut store = open(&directory("first"));
        assert!(!store.first_rows("usp", vec![add("boot")]).is_empty());
        store.commit("test", vec![Op::Delete { path: format!("{TABLE}1.") }]).unwrap();
        assert!(store.first_rows("usp", vec![add("boot")]).is_empty());
    }

    #[test]
    fn a_table_has_a_limit() {
        let mut store = open(&directory("limit"));
        store.commit("test", (0..ROWS_IN_A_TABLE).map(|_| add("a")).collect()).unwrap();
        assert_eq!(store.commit("test", vec![add("a")]).unwrap_err().reason, Reason::TooMany);
    }

    #[test]
    fn a_manager_publishes_only_what_it_owns() {
        let mut store = open(&directory("owner"));
        let up = |v: &str| BTreeMap::from([("Device.DeviceInfo.UpTime".to_string(), v.to_string())]);
        assert!(store.publish("usp", up("5")).is_empty());
        assert!(store.publish("system", up("soon")).is_empty());
        assert_eq!(store.publish("system", up("5")).len(), 1);
        assert!(store.publish("system", up("5")).is_empty(), "nothing new");
        store.own("usp", vec![Def::status("Device.DeviceInfo.UpTime", Kind::Uint)]);
        assert_eq!(store.publish("system", up("6")).len(), 1, "the owner did not change");
    }
}

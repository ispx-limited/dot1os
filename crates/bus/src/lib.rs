//! The internal bus: what managers and the core say to each other.
//!
//! The core starts each manager with one end of a socket pair as its standard
//! input. There is no socket on disk to find, and the core knows who is on
//! each connection because it made it.
//!
//! No message waits for an answer. A manager says what it owns and what it
//! wants to see, and state arrives when there is some. A commit is answered by
//! a later `Committed` with the same id.

pub mod rows;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

/// The largest message either side accepts. Checked before memory is reserved.
pub const MAX_MESSAGE: usize = 1 << 20;

/// What a value may be. All values are text, and this says which text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Bool,
    Uint,
    /// For what counts past four billion, such as bytes.
    Ulong,
    /// A whole number from `min` to `max`, both included.
    Int {
        min: i64,
        max: i64,
    },
    DateTime,
    Text {
        max: u32,
    },
    /// Text that only its owner is told, such as a password. Everybody else reads nothing.
    Secret {
        max: u32,
    },
    /// Bytes, as two hexadecimal digits each.
    Hex {
        max: u32,
    },
    /// The name of a row that stands for a part of the hardware, mostly its `Alias`, such as what is printed
    /// beside it. Such rows come from `Found`, and a commit can neither add nor delete them.
    Place,
    /// One of these words.
    Choice(Vec<String>),
    Ipv4,
    Ipv6,
    /// Six pairs of hexadecimal digits with colons.
    Mac,
    /// A row of one of these tables, such as `Device.IP.Interface.2`, or nothing. The core
    /// takes only one that exists, and keeps it from being deleted.
    Row(Vec<String>),
    /// Not a value but something that happens, whose path ends with `!`. It has these fields.
    Event(Vec<String>),
    /// Not a value but something that can be done, whose path ends with `()`. It takes these
    /// fields, and gives these. `{i}` in one that it gives stands for a number. `longest` is how
    /// many seconds it may take before the core says that it failed, or 0 for the usual five minutes.
    Command {
        input: Vec<String>,
        output: Vec<String>,
        #[serde(default, skip_serializing_if = "is_zero")]
        longest: u32,
        #[serde(default, skip_serializing_if = "is_false")]
        sync: bool,
    },
    /// Up to `most` of the same, with commas between them.
    List {
        of: Box<Kind>,
        most: u32,
    },
}

fn is_zero(number: &u32) -> bool {
    *number == 0
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

impl Kind {
    /// One of these words.
    pub fn choice(words: &[&str]) -> Kind {
        Kind::Choice(words.iter().map(|word| word.to_string()).collect())
    }

    /// A row of one of these tables.
    pub fn row(tables: &[&str]) -> Kind {
        Kind::Row(tables.iter().map(|table| table.to_string()).collect())
    }

    pub fn accepts(&self, value: &str) -> bool {
        match self {
            Kind::Bool => matches!(value, "true" | "false" | "1" | "0"),
            Kind::Uint => value.parse::<u32>().is_ok(),
            Kind::Ulong => value.parse::<u64>().is_ok(),
            Kind::Int { min, max } => value.parse::<i64>().is_ok_and(|value| (*min..=*max).contains(&value)),
            Kind::DateTime => value.len() >= 20 && value.is_ascii(),
            Kind::Text { max } | Kind::Secret { max } => value.chars().count() <= *max as usize,
            Kind::Hex { max } => {
                value.len() <= 2 * *max as usize
                    && value.len() % 2 == 0
                    && value.bytes().all(|byte| byte.is_ascii_hexdigit())
            }
            Kind::Place => value.chars().count() <= 64,
            Kind::Choice(words) => words.iter().any(|word| word == value),
            // Nothing is how a gateway says that there is no address.
            Kind::Event(_) | Kind::Command { .. } => false,
            Kind::Ipv4 => value.is_empty() || value.parse::<Ipv4Addr>().is_ok(),
            Kind::Ipv6 => value.is_empty() || value.parse::<Ipv6Addr>().is_ok(),
            Kind::Mac => {
                let pair = |part: &str| part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_hexdigit());
                value.is_empty() || value.split(':').count() == 6 && value.split(':').all(pair)
            }
            Kind::Row(tables) => {
                // By number, or by a key of the row in brackets.
                let parts = rows::split(value.trim_end_matches('.'));
                let one = |part: &str| {
                    is_instance(part) || part.starts_with('[') && part.ends_with(']') && part.contains("==")
                };
                let shape =
                    |part: &&str| if one(part.trim_end_matches('.')) { "{i}.".into() } else { part.to_string() };
                let known =
                    |(last, table): (&&str, &[&str])| one(last) && tables.contains(&table.iter().map(shape).collect());
                value.is_empty() || value.len() <= 256 && parts.split_last().is_some_and(known)
            }
            Kind::List { of, most } => {
                let parts = value.split(',').map(str::trim);
                value.is_empty()
                    || parts.clone().count() <= *most as usize
                        && parts.clone().all(|part| !part.is_empty() && of.accepts(part))
            }
        }
    }

    /// What a value of this kind points at, as it is written.
    pub fn points_at<'a>(&self, value: &'a str) -> Vec<&'a str> {
        match self {
            Kind::Row(_) if !value.is_empty() => vec![value],
            Kind::List { of, .. } => value.split(',').flat_map(|part| of.points_at(part.trim())).collect(),
            _ => Vec::new(),
        }
    }
}

/// One parameter of the data model. `{i}` in the path stands for an instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Def {
    pub path: String,
    pub kind: Kind,
    /// A writable parameter is configuration: the core holds its value and
    /// only a commit changes it. The others are published by their manager.
    pub writable: bool,
    pub default: String,
    /// Whether a row is known by it, as TR-181 says of a unique key. A controller is told
    /// these of a row, because its number says nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub key: bool,
}

impl Def {
    pub fn status(path: &str, kind: Kind) -> Def {
        Def { path: path.into(), kind, writable: false, default: String::new(), key: false }
    }

    pub fn config(path: &str, kind: Kind, default: &str) -> Def {
        Def { path: path.into(), kind, writable: true, default: default.into(), key: false }
    }

    /// The same, and a row is known by it.
    pub fn as_key(self) -> Def {
        Def { key: true, ..self }
    }
}

/// Configuration ownership layer for a commit (decision 0042).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layer {
    #[default]
    Provider,
    Subscriber,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    Set {
        path: String,
        value: String,
    },
    /// Adds a row to a table such as `Device.LocalAgent.Subscription.`.
    Add {
        table: String,
        /// The number that the row has to have. Only a model may say so.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<u32>,
        #[serde(default)]
        values: BTreeMap<String, String>,
    },
    Delete {
        path: String,
    },
    /// Removes all rows owned by `owner` and restores parameters nobody changed since.
    RevertOwner {
        owner: String,
    },
    /// Clears subscriber-layer overrides and deletes subscriber-created rows.
    ResetSubscriber,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reason {
    UnknownPath,
    NotWritable,
    BadValue,
    TooMany,
    /// The change was right, and could not be saved.
    NotSaved,
    /// Its owner said no. `why` says the rest.
    Refused,
    /// Its owner did not say anything in time.
    NoAnswer,
    /// It points at a row that does not exist.
    NoSuchRow,
    /// Something else points at this row.
    InUse,
    /// Another row of the table has this name.
    Taken,
    /// The caller's role layer may not perform this change.
    PermissionDenied,
}

impl Reason {
    /// Stable snake_case name for wire and diagnostic outputs.
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::UnknownPath => "unknown_path",
            Reason::NotWritable => "not_writable",
            Reason::BadValue => "bad_value",
            Reason::TooMany => "too_many",
            Reason::NotSaved => "not_saved",
            Reason::Refused => "refused",
            Reason::NoAnswer => "no_answer",
            Reason::NoSuchRow => "no_such_row",
            Reason::InUse => "in_use",
            Reason::Taken => "taken",
            Reason::PermissionDenied => "permission_denied",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    /// Which operation of the commit was refused.
    pub op: usize,
    pub path: String,
    pub reason: Reason,
    /// What the owner has to say about it. Empty when the core refused.
    #[serde(default)]
    pub why: String,
}

/// Lowercase hex encoding for passing raw binary frames over the JSON bus.
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

/// Decodes lowercase or uppercase hex into bytes; stops on invalid input.
pub fn hex_decode(hex: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(hex.len() / 2);
    let b = hex.as_bytes();
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    let mut i = 0;
    while i + 1 < b.len() {
        let (Some(hi), Some(lo)) = (nibble(b[i]), nibble(b[i + 1])) else { break };
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

/// One buffered event returned by a replay query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayedEvent {
    pub seq: u64,
    pub first_time: u64,
    pub last_time: u64,
    pub count: u32,
    pub path: String,
    #[serde(default)]
    pub values: BTreeMap<String, String>,
}

/// What a manager says to the core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Say {
    /// The parameters this manager answers for, and rows to start with on a
    /// gateway that has no configuration yet.
    Own {
        defs: Vec<Def>,
        first_rows: Vec<Op>,
    },
    /// Status. For configuration of its own it is what is in use, such as the channel that
    /// was chosen. Others see that in the place of what was asked for, until it is changed.
    Publish {
        values: BTreeMap<String, String>,
    },
    /// A part of the hardware is there, and this is where. If it has no row in the table, the
    /// core makes one, which keeps its number from then on. The answer is a `Place`.
    Found {
        table: String,
        place: String,
    },
    /// Something happened, such as `Device.X.Rang!`. Nobody keeps it.
    Event {
        path: String,
        values: BTreeMap<String, String>,
    },
    /// Status that is no longer there, such as the row of a client that left. Everything
    /// under these goes.
    Withdraw {
        prefixes: Vec<String>,
    },
    Watch {
        prefixes: Vec<String>,
    },
    Commit {
        id: u64,
        ops: Vec<Op>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
        #[serde(default)]
        layer: Layer,
        #[serde(default)]
        no_trial: bool,
    },
    /// Asks the core to validate a proposed commit without applying, saving, or announcing it.
    Validate {
        id: u64,
        ops: Vec<Op>,
        #[serde(default)]
        layer: Layer,
    },
    /// Asks the core for buffered events within an optional UTC second window.
    Replay {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<u64>,
    },
    /// Has the owner of a command do it. For a manager that may commit. The answer is a `Ran`
    /// with this id, whenever it is done.
    Run {
        id: u64,
        path: String,
        values: BTreeMap<String, String>,
    },
    /// What a command gave that is done, or what was wrong.
    Ran {
        id: u64,
        #[serde(default)]
        values: BTreeMap<String, String>,
        #[serde(default)]
        wrong: Option<String>,
    },
    /// The controller answered after the change that a `Prove` was about.
    Proved {
        id: u64,
    },
    /// The answer to a `Check`: nothing, or the path that is wrong and why.
    Checked {
        id: u64,
        wrong: Option<(String, String)>,
    },
    /// Registers a dynamic USP Service subtree (for managers with `services: true`).
    Register {
        prefix: String,
        defs: Vec<Def>,
        #[serde(default)]
        creatable: Vec<String>,
    },
    /// Withdraws a dynamic USP Service subtree.
    Deregister {
        prefix: String,
    },
    /// Announces rows created or deleted inside a dynamic USP Service subtree.
    ServiceRows {
        #[serde(default)]
        created: Vec<(String, BTreeMap<String, String>)>,
        #[serde(default)]
        deleted: Vec<String>,
    },
    /// Asks the owner of a dynamic service prefix to run a raw USP `Msg.body` (hex-encoded).
    Proxy {
        id: u64,
        prefix: String,
        msg_type: u64,
        body: String,
    },
    /// Keeps a small runtime-state record across restarts (for example, old IPv6 prefixes).
    Remember {
        value: String,
    },
    /// The answer to a `Hear::Proxy`. When `code == 0`, `body` is hex-encoded USP `Msg.body`.
    Proxied {
        id: u64,
        msg_type: u64,
        code: u32,
        body: String,
    },
}

/// What the core says to a manager.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hear {
    /// Parameters that now exist under a watched prefix.
    Known { defs: Vec<Def> },
    /// Values under a watched prefix. `None` means it is gone. The first one
    /// after a `Watch` holds everything there is.
    Changed { values: BTreeMap<String, Option<String>> },
    /// Rows under a watched prefix that are new, whose values were in the `Changed` before
    /// this, and rows that are gone. Not those that were there when somebody began to watch.
    Rows { new: Vec<String>, gone: Vec<String> },
    /// Something happened under a watched prefix.
    Event { path: String, values: BTreeMap<String, String> },
    /// The row of a part of the hardware that this manager found.
    Place { table: String, place: String, row: String },
    /// What a commit would change of what this manager owns, before it is accepted. For a
    /// manager that asked for it in its file. `None` means that it would be gone.
    Check { id: u64, values: BTreeMap<String, Option<String>> },
    /// Somebody wants this command done, which this manager answers for.
    Run { id: u64, path: String, values: BTreeMap<String, String> },
    /// What came of a command that this manager asked for.
    Ran { id: u64, values: BTreeMap<String, String>, wrong: Option<String> },
    /// A change that this manager asked for may cut the gateway off. Whether the controller can
    /// still be reached has to be shown with a `Proved`, or the change is undone.
    Prove { id: u64 },
    /// A change was undone, because the controller could not be reached with it.
    Undone { paths: Vec<String> },
    /// For each operation of the commit, the path it touched, or why none of
    /// it was applied.
    Committed { id: u64, result: Result<Vec<String>, Refusal> },
    /// Result of a dry-run `Say::Validate`.
    Validated {
        id: u64,
        valid: bool,
        #[serde(default)]
        managers: Vec<String>,
        #[serde(default)]
        reachability_trial: bool,
        #[serde(default)]
        refusals: Vec<Refusal>,
    },
    /// Result of a `Say::Replay` query.
    Replayed {
        id: u64,
        buffer_start: u64,
        #[serde(default)]
        events: Vec<ReplayedEvent>,
    },
    /// A dynamic USP Service subtree is now live under a watched prefix.
    Service { prefix: String, defs: Vec<Def>, creatable: Vec<String> },
    /// A dynamic USP Service subtree is no longer live.
    ServiceGone { prefix: String },
    /// Rows created or deleted inside a dynamic USP Service subtree.
    ServiceRows { created: Vec<(String, BTreeMap<String, String>)>, deleted: Vec<String> },
    /// A raw USP `Msg.body` (hex-encoded) for a dynamic service prefix this manager owns.
    Proxy { id: u64, prefix: String, msg_type: u64, body: String },
    /// The answer to a `Say::Proxy`. When `code == 0`, `body` is hex-encoded USP `Msg.body`.
    Proxied { id: u64, msg_type: u64, code: u32, body: String },
    /// An app-attributed configuration commit was persisted to flash.
    AppCommit { owner: String, bytes: u64 },
    /// The manager's saved runtime-state record from before a restart.
    Remembered { value: String },
    /// A log line emitted by core, a manager, or an app, scrubbed of configured secrets.
    Log { source: String, time: u64, line: String },
}

/// What is sent over the bus. These are not generic, so the code for each is in the program
/// once, and not once for every manager.
pub trait Message: Sized {
    fn write(&self) -> io::Result<Vec<u8>>;
    fn read(body: &[u8]) -> io::Result<Self>;
}

impl Message for Say {
    fn write(&self) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }

    fn read(body: &[u8]) -> io::Result<Say> {
        Ok(serde_json::from_slice(body)?)
    }
}

impl Message for Hear {
    fn write(&self) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }

    fn read(body: &[u8]) -> io::Result<Hear> {
        Ok(serde_json::from_slice(body)?)
    }
}

pub fn send<T: Message>(to: &mut impl Write, message: &T) -> io::Result<()> {
    let body = message.write()?;
    if body.len() > MAX_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "message too large"));
    }
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    to.write_all(&frame)
}

pub fn receive<T: Message>(from: &mut impl Read) -> io::Result<T> {
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large"));
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body)?;
    T::read(&body)
}

/// Puts everything in a map or a set, one after the other. `collect` sorts it all first, and the
/// code for that is 4 KB in the program for each kind of thing that is sorted.
pub trait Gather: Iterator + Sized {
    fn gather<C: Default + Extend<Self::Item>>(self) -> C {
        let mut all = C::default();
        all.extend(self);
        all
    }
}

impl<I: Iterator> Gather for I {}

/// The connection the core gave this process.
pub fn connection() -> io::Result<UnixStream> {
    Ok(io::stdin().as_fd().try_clone_to_owned()?.into())
}

/// Whether `path` is `prefix` or lies under it. A prefix ends with a dot.
pub fn under(path: &str, prefix: &str) -> bool {
    prefix.ends_with('.') && path.starts_with(prefix) || path == prefix
}

/// The path with each instance number replaced by `{i}`.
pub fn template(path: &str) -> String {
    path.split('.').map(|part| if is_instance(part) { "{i}" } else { part }).collect::<Vec<_>>().join(".")
}

pub fn is_instance(part: &str) -> bool {
    !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_survives_the_trip() {
        let said = Say::Commit {
            id: 7,
            ops: vec![Op::Delete { path: "Device.X.1.".into() }],
            owner: None,
            layer: Layer::Subscriber,
            no_trial: false,
        };
        let mut wire = Vec::new();
        send(&mut wire, &said).unwrap();
        assert_eq!(receive::<Say>(&mut wire.as_slice()).unwrap(), said);

        let reset =
            Say::Commit { id: 8, ops: vec![Op::ResetSubscriber], owner: None, layer: Layer::Provider, no_trial: true };
        let mut wire = Vec::new();
        send(&mut wire, &reset).unwrap();
        assert_eq!(receive::<Say>(&mut wire.as_slice()).unwrap(), reset);

        let validate = Say::Validate {
            id: 9,
            ops: vec![Op::Add { table: "Device.X.".into(), number: None, values: BTreeMap::new() }],
            layer: Layer::Subscriber,
        };
        let mut wire = Vec::new();
        send(&mut wire, &validate).unwrap();
        assert_eq!(receive::<Say>(&mut wire.as_slice()).unwrap(), validate);
        let add_no_values: Op = serde_json::from_str(r#"{"Add":{"table":"Device.X."}}"#).unwrap();
        assert_eq!(add_no_values, Op::Add { table: "Device.X.".into(), number: None, values: BTreeMap::new() });

        let validated = Hear::Validated {
            id: 9,
            valid: false,
            managers: vec![],
            reachability_trial: false,
            refusals: vec![Refusal { op: 0, path: "Device.X.".into(), reason: Reason::BadValue, why: "bad".into() }],
        };
        let mut wire = Vec::new();
        send(&mut wire, &validated).unwrap();
        assert_eq!(receive::<Hear>(&mut wire.as_slice()).unwrap(), validated);

        let replay = Say::Replay { id: 12, since: Some(100), until: None };
        let mut wire = Vec::new();
        send(&mut wire, &replay).unwrap();
        assert_eq!(receive::<Say>(&mut wire.as_slice()).unwrap(), replay);

        let remember = Say::Remember { value: "Device.IP.Interface.2.=2001:db8:1:2::\n".into() };
        let mut wire = Vec::new();
        send(&mut wire, &remember).unwrap();
        assert_eq!(receive::<Say>(&mut wire.as_slice()).unwrap(), remember);

        let remembered = Hear::Remembered { value: "Device.IP.Interface.2.=2001:db8:1:2::\n".into() };
        let mut wire = Vec::new();
        send(&mut wire, &remembered).unwrap();
        assert_eq!(receive::<Hear>(&mut wire.as_slice()).unwrap(), remembered);

        let replayed = Hear::Replayed {
            id: 12,
            buffer_start: 90,
            events: vec![ReplayedEvent {
                seq: 3,
                first_time: 100,
                last_time: 105,
                count: 2,
                path: "Device.X.Rang!".into(),
                values: [("Name".into(), "bell".into())].into(),
            }],
        };
        let mut wire = Vec::new();
        send(&mut wire, &replayed).unwrap();
        assert_eq!(receive::<Hear>(&mut wire.as_slice()).unwrap(), replayed);
        assert_eq!(Reason::UnknownPath.as_str(), "unknown_path");
        assert_eq!(Reason::NotWritable.as_str(), "not_writable");
        assert_eq!(Reason::BadValue.as_str(), "bad_value");
        assert_eq!(Reason::TooMany.as_str(), "too_many");
        assert_eq!(Reason::NotSaved.as_str(), "not_saved");
        assert_eq!(Reason::Refused.as_str(), "refused");
        assert_eq!(Reason::NoAnswer.as_str(), "no_answer");
        assert_eq!(Reason::NoSuchRow.as_str(), "no_such_row");
        assert_eq!(Reason::InUse.as_str(), "in_use");
        assert_eq!(Reason::Taken.as_str(), "taken");
        assert_eq!(Reason::PermissionDenied.as_str(), "permission_denied");
    }

    #[test]
    fn a_kind_knows_its_values() {
        let table = Kind::row(&["Device.IP.Interface.", "Device.Bridging.Bridge.{i}.Port."]);
        let list = |of: Kind| Kind::List { of: Box::new(of), most: 3 };
        for (kind, good, bad) in [
            (Kind::Int { min: -1, max: 4094 }, vec!["-1", "0", "4094"], vec!["", "-2", "4095", "1.5", "x"]),
            (Kind::choice(&["Up", "Down"]), vec!["Up", "Down"], vec!["", "up", "Up "]),
            (Kind::Ipv4, vec!["", "192.0.2.1"], vec!["192.0.2", "192.0.2.256", "::1", "192.0.2.1/24"]),
            (Kind::Hex { max: 2 }, vec!["", "0f", "0FA0"], vec!["f", "0g", "0fa0b1"]),
            (Kind::Ipv6, vec!["", "2001:db8::1"], vec!["192.0.2.1", "2001:db8::1/64"]),
            (Kind::Mac, vec!["", "02:d1:05:00:00:0A"], vec!["02:d1:05:00:00", "02:d1:05:00:00:0", "02-d1-05-00-00-01"]),
            (
                table.clone(),
                vec![
                    "",
                    "Device.IP.Interface.2",
                    "Device.IP.Interface.2.",
                    "Device.Bridging.Bridge.1.Port.12",
                    "Device.Bridging.Bridge.[Alias==\"a.b\"].Port.[Name==\"x\"]",
                ],
                vec![
                    "Device.IP.Interface.",
                    "Device.IP.Interface",
                    "Device.IP.Interface.x",
                    "Device.IP.Interface.[]",
                    "Device.IP.Interface.*",
                    "Device.WiFi.SSID.1",
                    "2",
                ],
            ),
            (
                list(Kind::Ipv4),
                vec!["", "192.0.2.1", "192.0.2.1, 192.0.2.2"],
                vec![",", "192.0.2.1,", "1,2,3", "1.1.1.1,1.1.1.1,1.1.1.1,1.1.1.1"],
            ),
        ] {
            assert!(good.iter().all(|value| kind.accepts(value)), "{kind:?} takes {good:?}");
            assert!(!bad.iter().any(|value| kind.accepts(value)), "{kind:?} does not take {bad:?}");
        }
        assert_eq!(list(table).points_at("Device.IP.Interface.2, Device.IP.Interface.3.").len(), 2);
    }

    #[test]
    fn a_length_over_the_limit_is_refused_before_reading_on() {
        let mut wire: &[u8] = &[0xff, 0xff, 0xff, 0xff];
        let error = receive::<Say>(&mut wire).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_prefix_covers_whole_names_only() {
        assert!(under("Device.WiFi.SSID", "Device.WiFi."));
        assert!(!under("Device.WiFiX.SSID", "Device.WiFi."));
        assert!(!under("Device.WiFiX", "Device.WiFi"));
        assert_eq!(template("Device.A.12.B2"), "Device.A.{i}.B2");
    }
}

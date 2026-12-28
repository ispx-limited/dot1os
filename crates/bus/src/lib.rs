//! The internal bus: what managers and the core say to each other.
//!
//! The core starts each manager with one end of a socket pair as its standard
//! input. There is no socket on disk to find, and the core knows who is on
//! each connection because it made it.
//!
//! No message waits for an answer. A manager says what it owns and what it
//! wants to see, and state arrives when there is some. A commit is answered by
//! a later `Committed` with the same id.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

/// The largest message either side accepts. Checked before memory is reserved.
pub const MAX_MESSAGE: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Bool,
    Uint,
    /// For what counts past four billion, such as bytes.
    Ulong,
    DateTime,
    Text {
        max: u32,
    },
}

impl Kind {
    pub fn accepts(self, value: &str) -> bool {
        match self {
            Kind::Bool => matches!(value, "true" | "false" | "1" | "0"),
            Kind::Uint => value.parse::<u32>().is_ok(),
            Kind::Ulong => value.parse::<u64>().is_ok(),
            Kind::DateTime => value.len() >= 20 && value.is_ascii(),
            Kind::Text { max } => value.chars().count() <= max as usize,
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
}

impl Def {
    pub fn status(path: &str, kind: Kind) -> Def {
        Def { path: path.into(), kind, writable: false, default: String::new() }
    }

    pub fn config(path: &str, kind: Kind, default: &str) -> Def {
        Def { path: path.into(), kind, writable: true, default: default.into() }
    }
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
        values: BTreeMap<String, String>,
    },
    Delete {
        path: String,
    },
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

/// What a manager says to the core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Say {
    /// The parameters this manager answers for, and rows to start with on a
    /// gateway that has no configuration yet.
    Own {
        defs: Vec<Def>,
        first_rows: Vec<Op>,
    },
    Publish {
        values: BTreeMap<String, String>,
    },
    Watch {
        prefixes: Vec<String>,
    },
    Commit {
        id: u64,
        ops: Vec<Op>,
    },
    /// The answer to a `Check`: nothing, or the path that is wrong and why.
    Checked {
        id: u64,
        wrong: Option<(String, String)>,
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
    /// What a commit would change of what this manager owns, before it is accepted. For a
    /// manager that asked for it in its file. `None` means that it would be gone.
    Check { id: u64, values: BTreeMap<String, Option<String>> },
    /// For each operation of the commit, the path it touched, or why none of
    /// it was applied.
    Committed { id: u64, result: Result<Vec<String>, Refusal> },
}

pub fn send<T: Serialize>(to: &mut impl Write, message: &T) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    if body.len() > MAX_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "message too large"));
    }
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    to.write_all(&frame)
}

pub fn receive<T: DeserializeOwned>(from: &mut impl Read) -> io::Result<T> {
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large"));
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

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
        let said = Say::Commit { id: 7, ops: vec![Op::Delete { path: "Device.X.1.".into() }] };
        let mut wire = Vec::new();
        send(&mut wire, &said).unwrap();
        assert_eq!(receive::<Say>(&mut wire.as_slice()).unwrap(), said);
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

//! What a manager is made with, ours and those of others.
//!
//! A manager says what its objects are with `object!`, opens a `Bus` with them, and then reads
//! and says objects. Everything between that and the core is here, once: the definitions, the
//! text on the bus, what is new, what is gone, the numbers of rows, and hardware that comes and
//! goes. To add a field to an object is one line in its description, and a new table is one
//! more description.
//!
//! The protocol below this is for any language (docs/managers.md). This is the same for Rust.

mod bus;
pub mod common;
mod faults;
mod object;
mod value;

pub use bus::{Bus, Next, Picture, Word, Wrong};
pub use common::random;
pub use dot1os_bus::{Def, Gather, Hear, Kind, Layer, Op, hex_decode, hex_encode};
pub use faults::{FaultLog, FaultRecord, MAX_FAULTS, Severity, fault_defs};
pub use object::{Field, Object, Written, args, command, event, read_field, slow_command, sync_command};
pub use value::{Hex, Link, List, Mac, Number, Place, Secret, Tables, Text, Time, Value};

/// Everything that is known, as it is on the bus.
pub type Values = std::collections::BTreeMap<String, String>;

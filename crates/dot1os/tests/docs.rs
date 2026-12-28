//! Keeps `docs/reference.md` the same as the code. `make docs` writes it.

use dot1os_bus::{Def, Kind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[path = "../src/settings.rs"]
mod settings;

fn shown(kind: &Kind) -> String {
    match kind {
        Kind::Bool => "boolean".into(),
        Kind::Uint => "unsigned number".into(),
        Kind::Ulong => "large unsigned number".into(),
        Kind::Int { min, max } => format!("number, {min} to {max}"),
        Kind::DateTime => "date and time".into(),
        Kind::Text { max } => format!("text, up to {max}"),
        Kind::Secret { max } => format!("secret text, up to {max}, reads as nothing"),
        Kind::Place => "where the hardware is".into(),
        Kind::Event(fields) => format!("event with `{}`", fields.join("`, `")),
        Kind::Choice(words) => format!("one of `{}`", words.join("`, `")),
        Kind::Ipv4 => "IPv4 address".into(),
        Kind::Ipv6 => "IPv6 address".into(),
        Kind::Mac => "MAC address".into(),
        Kind::Row(tables) => format!("row of `{}`", tables.join("` or `")),
        Kind::List { of, most } => format!("list of {most} at most: {}", shown(of)),
    }
}

/// Everything that our managers answer for.
fn defs() -> Vec<Def> {
    let mut defs = [
        dot1os_device::defs(),
        dot1os_dhcp::defs(),
        dot1os_dhcp::server::defs(),
        dot1os_firewall::defs(),
        dot1os_network::defs(),
        dot1os_wifi::defs(),
        dot1os_management::ssh::defs(),
        dot1os_management::usp::defs(),
    ]
    .concat();
    defs.extend(dot1os_core::counts(&defs));
    defs.sort_by(|a, b| a.path.cmp(&b.path));
    defs
}

/// Each table, with the fields that a row of it is known by.
fn tables(defs: &[Def]) -> BTreeMap<&str, Vec<&str>> {
    let mut tables = BTreeMap::<_, Vec<_>>::new();
    for def in defs {
        let Some((at, _)) = def.path.rmatch_indices("{i}.").next() else { continue };
        let (row, name) = def.path.split_at(at + 4);
        let keys = tables.entry(row).or_default();
        if def.key && !name.contains('.') {
            keys.push(name);
        }
    }
    tables
}

fn reference() -> String {
    let mut out = String::from(
        "# Reference\n\nMade from the code by `make docs`. Do not edit it.\n\n## Settings\n\n\
         Taken from the environment when the control plane starts. Each one is passed only to the process\n\
         that reads it.\n\n| Name | Read by | Meaning |\n|---|---|---|\n",
    );
    for setting in settings::SETTINGS {
        out += &format!("| `{}` | {} | {} |\n", setting.name, setting.reader, setting.meaning);
    }
    out += "\n## Data model\n\n\
            What a controller can see. A parameter that can be changed is configuration, and is saved.\n\n\
            | Parameter | Type | Can be changed | At first |\n|---|---|---|---|\n";
    let defs = defs();
    for def in defs.iter().filter(|def| def.path.starts_with("Device.")) {
        let kind = shown(&def.kind);
        let first = if def.default.is_empty() { "-".into() } else { format!("`{}`", def.default) };
        out += &format!("| `{}` | {kind} | {} | {first} |\n", def.path, if def.writable { "yes" } else { "no" });
    }
    out += "\n## What a row is known by\n\n\
            The number of a row says nothing. These fields tell it from the others, and a controller is told them\n\
            of each row.\n\n| Table | Keys |\n|---|---|\n";
    for (table, keys) in tables(&defs) {
        let keys = if keys.is_empty() { "-".into() } else { format!("`{}`", keys.join("`, `")) };
        out += &format!("| `{table}` | {keys} |\n");
    }
    out
}

/// A controller cannot tell the rows of a table without a key from each other.
#[test]
fn every_table_has_a_key() {
    // In TR-181 this one has none. It is a list of what happened.
    let without = ["Device.WiFi.DataElements.FailedConnectionEvent.FailedConnectionEventData.{i}."];
    let defs = defs();
    let found = tables(&defs).into_iter().filter(|(_, keys)| keys.is_empty()).map(|(table, _)| table);
    assert_eq!(found.collect::<Vec<_>>(), without, "say what a row is known by, with `by`");
}

#[test]
fn the_reference_is_up_to_date() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference.md");
    let wanted = reference();
    if std::env::var_os("UPDATE_DOCS").is_some() {
        std::fs::write(&path, &wanted).unwrap();
    }
    assert!(std::fs::read_to_string(&path).unwrap_or_default() == wanted, "docs/reference.md is old, run make docs");
}

#[test]
fn every_setting_the_code_reads_is_listed() {
    let known = settings::SETTINGS.iter().map(|setting| setting.name).collect::<BTreeSet<_>>();
    let mut found = BTreeSet::new();
    let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("..")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|kind| kind == "rs") && !path.ends_with("settings.rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                let names = text.split(|c: char| !c.is_ascii_uppercase() && !c.is_ascii_digit() && c != '_');
                found.extend(names.filter(|name| name.starts_with("DOT1OS_") && name.len() > 7).map(String::from));
            }
        }
    }
    // The core makes this one itself, for the device manager.
    found.remove("DOT1OS_STARTED");
    // And this one comes from `init`, on a gateway that is a whole machine.
    found.remove("DOT1OS_MACHINE");
    assert_eq!(found.iter().map(String::as_str).collect::<BTreeSet<_>>(), known);
}

/// Every setting is given to the manager that the list names, and to no other.
#[test]
fn the_files_of_our_managers_ask_for_the_settings_they_read() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("managers");
    let mut given = BTreeSet::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        let manager = dot1os_core::Manager::read(&text).unwrap();
        given.extend(manager.settings.iter().map(|setting| (setting.clone(), manager.name.clone())));
    }
    let outside = ["core", "init", "slot"];
    let listed = settings::SETTINGS.iter().filter(|setting| !outside.contains(&setting.reader));
    assert_eq!(given, listed.map(|setting| (setting.name.to_string(), setting.reader.to_string())).collect());
}

//! Keeps `docs/reference.md` and `docs/schema.json` the same as the code. `make docs` writes them.

use dot1os_bus::{Def, Kind, under};
use dot1os_core::{Link, Manager};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[path = "../src/managers.rs"]
mod managers;
#[path = "../src/settings.rs"]
mod settings;

use managers::OURS;

fn shown(kind: &Kind) -> String {
    match kind {
        Kind::Bool => "boolean".into(),
        Kind::Uint => "unsigned number".into(),
        Kind::Ulong => "large unsigned number".into(),
        Kind::Int { min, max } => format!("number, {min} to {max}"),
        Kind::DateTime => "date and time".into(),
        Kind::Text { max } => format!("text, up to {max}"),
        Kind::Secret { max } => format!("secret text, up to {max}, reads as nothing"),
        Kind::Hex { max } => format!("bytes in hexadecimal, up to {max}"),
        Kind::Place => "where the hardware is".into(),
        Kind::Event(fields) => format!("event with `{}`", fields.join("`, `")),
        Kind::Command { input, output, .. } => {
            let names = |names: &[String]| {
                if names.is_empty() { "nothing".into() } else { format!("`{}`", names.join("`, `")) }
            };
            format!("command that takes {} and gives {}", names(input), names(output))
        }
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
    let mut defs = OURS.iter().flat_map(|ours| (ours.defs)()).collect::<Vec<_>>();
    defs.extend(dot1os_core::counts(&defs));
    defs.sort_by(|a, b| a.path.cmp(&b.path));
    defs
}

/// Each table, with the fields that a row of it is known by.
fn tables(defs: &[Def]) -> BTreeMap<&str, Vec<&str>> {
    let mut tables = BTreeMap::<_, Vec<_>>::new();
    for def in defs.iter().filter(|def| def.path.starts_with("Device.")) {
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
        "# Reference\n\nMade from the code by `make docs`. Do not edit it. A machine-readable JSON copy lives at [schema.json](schema.json).\n\n## Settings\n\n\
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
    // In TR-181 these have no unique keys (dmr:noUniqueKeys="true").
    let without = [
        "Device.BulkData.Profile.{i}.Parameter.{i}.",
        "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.",
    ];
    let defs = defs();
    let found = tables(&defs).into_iter().filter(|(_, keys)| keys.is_empty()).map(|(table, _)| table);
    assert_eq!(found.collect::<Vec<_>>(), without, "say what a row is known by, with `by`");
}

#[derive(Default)]
struct ObjectSchema {
    managers: BTreeSet<String>,
    checks: bool,
    table: bool,
    hardware: bool,
    creatable: bool,
    keys: BTreeSet<String>,
    parameters: BTreeMap<String, Value>,
    commands: BTreeMap<String, Value>,
    events: BTreeMap<String, Value>,
}

fn kind_json(kind: &Kind) -> Value {
    let mut obj = Map::new();
    match kind {
        Kind::Bool => {
            obj.insert("type".into(), json!("bool"));
        }
        Kind::Uint => {
            obj.insert("type".into(), json!("uint"));
        }
        Kind::Ulong => {
            obj.insert("type".into(), json!("ulong"));
        }
        Kind::Int { min, max } => {
            obj.insert("type".into(), json!("int"));
            obj.insert("min".into(), json!(min));
            obj.insert("max".into(), json!(max));
        }
        Kind::DateTime => {
            obj.insert("type".into(), json!("datetime"));
        }
        Kind::Text { max } => {
            obj.insert("type".into(), json!("text"));
            obj.insert("max".into(), json!(max));
        }
        Kind::Secret { max } => {
            obj.insert("type".into(), json!("secret"));
            obj.insert("max".into(), json!(max));
        }
        Kind::Hex { max } => {
            obj.insert("type".into(), json!("hex"));
            obj.insert("max".into(), json!(max));
        }
        Kind::Place => {
            obj.insert("type".into(), json!("place"));
            obj.insert("max".into(), json!(64));
        }
        Kind::Choice(words) => {
            obj.insert("type".into(), json!("choice"));
            obj.insert("values".into(), json!(words));
        }
        Kind::Ipv4 => {
            obj.insert("type".into(), json!("ipv4"));
        }
        Kind::Ipv6 => {
            obj.insert("type".into(), json!("ipv6"));
        }
        Kind::Mac => {
            obj.insert("type".into(), json!("mac"));
        }
        Kind::Row(tables) => {
            obj.insert("type".into(), json!("row"));
            obj.insert("tables".into(), json!(tables));
        }
        Kind::List { of, most } => {
            obj.insert("type".into(), json!("list"));
            obj.insert("max_items".into(), json!(most));
            obj.insert("of".into(), kind_json(of));
        }
        Kind::Event(_) | Kind::Command { .. } => unreachable!("handled separately"),
    }
    Value::Object(obj)
}

fn is_link_path(manager: &Manager, path: &str) -> bool {
    match &manager.link {
        Link::All(all) => *all,
        Link::Under(prefixes) => prefixes.iter().any(|prefix| under(path, prefix)),
    }
}

fn schema() -> String {
    let mut objects = BTreeMap::<String, ObjectSchema>::new();
    let root = objects.entry("Device.".into()).or_default();
    root.events.insert(
        "Boot!".into(),
        json!({ "fields": ["Cause", "CommandKey", "FirmwareUpdated", "ParameterMap", "Reason"] }),
    );

    for ours in OURS {
        let manager = Manager::read(ours.file).unwrap();
        let mut mgr_defs = (ours.defs)();
        mgr_defs.extend(dot1os_core::counts(&mgr_defs));
        for def in mgr_defs.iter().filter(|def| def.path.starts_with("Device.")) {
            let dot = def.path.rfind('.').expect("TR-181 path has a dot");
            let (object, name) = def.path.split_at(dot + 1);
            let entry = objects.entry(object.to_string()).or_default();
            entry.managers.insert(manager.name.clone());
            if manager.checks {
                entry.checks = true;
            }
            match &def.kind {
                Kind::Event(fields) => {
                    entry.events.insert(name.to_string(), json!({ "fields": fields }));
                }
                Kind::Command { input, output, longest, .. } => {
                    let mut cmd = Map::new();
                    cmd.insert("input".into(), json!(input));
                    cmd.insert("output".into(), json!(output));
                    if *longest > 0 {
                        cmd.insert("longest".into(), json!(longest));
                    }
                    entry.commands.insert(name.to_string(), Value::Object(cmd));
                }
                _ => {
                    let Value::Object(mut param) = kind_json(&def.kind) else { unreachable!() };
                    param.insert("writable".into(), json!(def.writable));
                    if def.writable && !def.default.is_empty() && !matches!(def.kind, Kind::Secret { .. }) {
                        param.insert("default".into(), json!(def.default));
                    }
                    if def.key {
                        param.insert("key".into(), json!(true));
                        entry.keys.insert(name.to_string());
                    }
                    if def.writable && is_link_path(&manager, &def.path) {
                        param.insert("link".into(), json!(true));
                    }
                    if object.ends_with("{i}.") {
                        entry.table = true;
                        if matches!(def.kind, Kind::Place) {
                            entry.hardware = true;
                        }
                        if def.writable {
                            entry.creatable = true;
                        }
                    }
                    entry.parameters.insert(name.to_string(), Value::Object(param));
                }
            }
        }
    }

    let mut json_objects = Map::new();
    for (path, entry) in objects {
        let mut obj = Map::new();
        if !entry.managers.is_empty() {
            let managers: Vec<&str> = entry.managers.iter().map(String::as_str).collect();
            obj.insert("managers".into(), json!(managers));
        }
        if entry.checks {
            obj.insert("checks".into(), json!(true));
        }
        if path.ends_with("{i}.") {
            obj.insert("table".into(), json!(true));
            if entry.hardware {
                obj.insert("hardware".into(), json!(true));
                obj.insert("creatable".into(), json!(false));
            } else {
                obj.insert("creatable".into(), json!(entry.creatable));
            }
            if !entry.keys.is_empty() {
                let keys: Vec<&str> = entry.keys.iter().map(String::as_str).collect();
                obj.insert("keys".into(), json!(keys));
            }
        }
        if !entry.parameters.is_empty() {
            let mut params = Map::new();
            for (k, v) in entry.parameters {
                params.insert(k, v);
            }
            obj.insert("parameters".into(), Value::Object(params));
        }
        if !entry.commands.is_empty() {
            let mut cmds = Map::new();
            for (k, v) in entry.commands {
                cmds.insert(k, v);
            }
            obj.insert("commands".into(), Value::Object(cmds));
        }
        if !entry.events.is_empty() {
            let mut evts = Map::new();
            for (k, v) in entry.events {
                evts.insert(k, v);
            }
            obj.insert("events".into(), Value::Object(evts));
        }
        json_objects.insert(path, Value::Object(obj));
    }

    let mut root_json = Map::new();
    root_json.insert("schema_version".into(), json!(1));
    root_json.insert("data_model".into(), json!("urn:broadband-forum-org:tr-181-2-18-1-usp"));
    root_json.insert("objects".into(), Value::Object(json_objects));
    let mut out = serde_json::to_string_pretty(&Value::Object(root_json)).unwrap();
    out.push('\n');
    out
}

#[test]
fn the_schema_is_up_to_date() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/schema.json");
    let wanted = schema();
    if std::env::var_os("UPDATE_DOCS").is_some() {
        std::fs::write(&path, &wanted).unwrap();
    }
    assert!(std::fs::read_to_string(&path).unwrap_or_default() == wanted, "docs/schema.json is old, run make docs");
}

#[test]
fn the_schema_is_valid_and_complete() {
    let raw = if std::env::var_os("UPDATE_DOCS").is_some() {
        schema()
    } else {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/schema.json");
        std::fs::read_to_string(&path).expect("docs/schema.json exists")
    };
    let parsed: Value = serde_json::from_str(&raw).expect("docs/schema.json is valid JSON");
    assert_eq!(parsed["schema_version"], json!(1));
    assert_eq!(parsed["data_model"], json!("urn:broadband-forum-org:tr-181-2-18-1-usp"));

    let objects = parsed["objects"].as_object().expect("objects map");
    for expected in [
        "Device.",
        "Device.DeviceInfo.",
        "Device.LocalAgent.",
        "Device.MQTT.Client.{i}.",
        "Device.WiFi.Radio.{i}.",
        "Device.IP.Interface.{i}.",
        "Device.Firewall.",
        "Device.QoS.",
        "Device.LEDs.LED.{i}.",
        "Device.SoftwareModules.",
        "Device.IP.Diagnostics.",
    ] {
        assert!(objects.contains_key(expected), "missing {expected} in docs/schema.json");
    }
    assert!(objects["Device."]["events"]["Boot!"]["fields"].is_array());
    assert!(objects["Device.LocalAgent."]["commands"]["X_ISPX-CO_Validate()"].is_object());
    assert_eq!(objects["Device.WiFi.Radio.{i}."]["hardware"], json!(true));
    assert_eq!(objects["Device.WiFi.Radio.{i}."]["creatable"], json!(false));
    assert_eq!(objects["Device.MQTT.Client.{i}."]["table"], json!(true));
    assert_eq!(objects["Device.MQTT.Client.{i}."]["creatable"], json!(true));
    assert_eq!(objects["Device.MQTT.Client.{i}."]["parameters"]["BrokerPort"]["link"], json!(true));

    for (obj_path, obj_val) in objects {
        assert!(obj_path.starts_with("Device.") && obj_path.ends_with('.'), "bad object path {obj_path}");
        if let Some(params) = obj_val.get("parameters").and_then(Value::as_object) {
            for (name, param) in params {
                let kind = param["type"].as_str().expect("param type");
                if kind == "secret" {
                    assert!(param.get("default").is_none(), "secret {obj_path}{name} must not expose a default");
                }
                if kind == "int" {
                    let min = param["min"].as_i64().expect("int min");
                    let max = param["max"].as_i64().expect("int max");
                    assert!(min <= max, "bad int range on {obj_path}{name}");
                }
                if kind == "choice" {
                    let vals = param["values"].as_array().expect("choice values");
                    assert!(!vals.is_empty(), "empty choice on {obj_path}{name}");
                }
                if kind == "row" {
                    let tables = param["tables"].as_array().expect("row tables");
                    assert!(!tables.is_empty(), "empty row tables on {obj_path}{name}");
                }
            }
        }
    }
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
    let mut given = BTreeSet::new();
    for ours in OURS {
        let manager = dot1os_core::Manager::read(ours.file).unwrap();
        given.extend(manager.settings.iter().map(|setting| (setting.clone(), manager.name.clone())));
    }
    let outside = ["core", "init", "slot", "pack.sh"];
    // Two of them may read the same one.
    let readers = |setting: &'static settings::Setting| setting.reader.split(", ").map(|reader| (setting.name, reader));
    let listed = settings::SETTINGS.iter().flat_map(readers).filter(|(_, reader)| !outside.contains(reader));
    assert_eq!(given, listed.map(|(name, reader)| (name.to_string(), reader.to_string())).collect());
}

/// The file grants, and the code asks. Neither is made from the other, so that a mistake in one
/// of them is found here and not by a parameter that is missing on a router.
#[test]
fn each_of_our_managers_owns_what_it_answers_for_and_no_more() {
    for ours in OURS {
        let manager = dot1os_core::Manager::read(ours.file).unwrap();
        assert_eq!(manager.name, ours.name, "the name in its file");
        let defs = (ours.defs)();
        let owned = |def: &&Def| manager.owns.iter().any(|prefix| under(&def.path, prefix));
        let outside = defs.iter().filter(|def| !owned(def)).map(|def| &def.path).collect::<Vec<_>>();
        assert!(outside.is_empty(), "{} may not own {outside:?}", ours.name);
        let unused = |prefix: &&String| !defs.iter().any(|def| under(&def.path, prefix));
        assert_eq!(manager.owns.iter().find(unused), None, "{} has nothing there", ours.name);
    }
    let files = std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("managers"))
        .unwrap()
        .filter(|entry| cfg!(feature = "voice") || entry.as_ref().is_ok_and(|e| e.file_name() != "voice.json"))
        .count();
    assert_eq!(files, OURS.len(), "every file has its line in src/managers.rs");
}

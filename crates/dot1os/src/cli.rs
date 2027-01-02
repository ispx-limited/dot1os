//! Unified local operator and bring-up CLI (`dot1oscli`, decision 0045).
//!
//! Speaks TR-369 (USP) over the root-only Unix domain socket at `/run/dot1os/local.sock`
//! and hosts local bring-up helpers (`parts`, `slot`, `leds probe`, `capture`, `netconsole`).

use dot1os_management::usp::local::DEFAULT_SOCKET;
use dot1os_usp::Client;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const REPLAY_CMD: &str = "Device.LocalAgent.X_ISPX-CO_ReplayEvents()";
const NETCONSOLE_DIR: &str = "/sys/kernel/config/netconsole/dot1os";
const CONFIGFS_ROOT: &str = "/sys/kernel/config";

const USAGE: &str = "\
usage: dot1oscli [--socket PATH] <command> [args...]

TR-369 commands (over local socket):
  get [--json] <path>...
  supported [--json] [--first-level] <path>...
  instances [--json] <path>...
  set <path>=<value>...
  add <table> [<param>=<value>...]
  del <path>...
  operate [--json] <command> [<arg>=<value>...]
  events [--json] [--since T] [--until T] [--filter PREFIX]

Operator and bring-up commands:
  parts
  slot [1|2|write FILE]
  leds probe [--auto [seconds]]
  capture [output-file]
  netconsole <status | enable <target-ip> [target-port] [iface] [local-port] [--mac MAC] | disable>";

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

fn default_socket() -> PathBuf {
    std::env::var("DOT1OS_LOCAL_USP_SOCKET")
        .ok()
        .filter(|s| !s.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_SOCKET), PathBuf::from)
}

pub fn run(args: impl Iterator<Item = String>) -> io::Result<()> {
    let mut socket = default_socket();
    let mut rest = args.collect::<Vec<_>>();
    let i = 0;
    while i < rest.len() {
        if rest[i] == "--socket" {
            let Some(path) = rest.get(i + 1).cloned() else {
                return Err(err("--socket requires a path"));
            };
            socket = PathBuf::from(path);
            rest.drain(i..i + 2);
        } else if let Some(path) = rest[i].strip_prefix("--socket=") {
            socket = PathBuf::from(path);
            rest.remove(i);
        } else {
            break;
        }
    }
    let Some(cmd) = rest.first().map(String::as_str) else {
        eprintln!("{USAGE}");
        return Err(err("missing command"));
    };
    let tail = &rest[1..];
    match cmd {
        "get" => cmd_get(&socket, tail),
        "supported" => cmd_supported(&socket, tail),
        "instances" => cmd_instances(&socket, tail),
        "set" => cmd_set(&socket, tail),
        "add" => cmd_add(&socket, tail),
        "del" | "delete" => cmd_del(&socket, tail),
        "operate" => cmd_operate(&socket, tail),
        "events" => cmd_events(&socket, tail),
        "parts" => {
            print!("{}", super::parts(dot1os_network::sockets(), dot1os_wifi::radios(), dot1os_led::leds()));
            Ok(())
        }
        "slot" => dot1os_init::slot::run_args(tail),
        "leds" => cmd_leds(&socket, tail),
        "capture" => cmd_capture(tail),
        "netconsole" => cmd_netconsole(tail),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err(err(format!("unknown command '{other}'\n{USAGE}"))),
    }
}

fn connect(path: &Path) -> io::Result<Client> {
    let ep = format!("local::cli-{}", std::process::id());
    Client::connect_with_endpoint(path, &ep).map_err(|e| {
        err(format!(
            "cannot open local TR-369 socket {}: {e} (enable DOT1OS_LOCAL_USP=yes or set Device.LocalAgent.X_ISPX-CO_LocalCLIEnable=true; see docs/hardening.md)",
            path.display()
        ))
    })
}

fn split_json_flag(args: &[String]) -> (bool, Vec<String>) {
    let mut json = false;
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        if a == "--json" {
            json = true;
        } else {
            out.push(a.clone());
        }
    }
    (json, out)
}

fn group_set_args(args: &[String]) -> io::Result<BTreeMap<String, Vec<(String, String)>>> {
    if args.is_empty() {
        return Err(err("usage: dot1oscli set <path>=<value>..."));
    }
    let mut groups: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for item in args {
        let Some((path, val)) = item.split_once('=') else {
            return Err(err(format!("expected <path>=<value>, got '{item}'")));
        };
        let Some(dot) = path.rfind('.') else {
            return Err(err(format!("parameter path '{path}' must include an object prefix")));
        };
        let (obj, leaf) = path.split_at(dot + 1);
        if leaf.is_empty() {
            return Err(err(format!("missing parameter name in '{path}'")));
        }
        groups.entry(obj.to_string()).or_default().push((leaf.to_string(), val.to_string()));
    }
    Ok(groups)
}

fn parse_kv_args(args: &[String]) -> io::Result<Vec<(String, String)>> {
    let mut out = Vec::with_capacity(args.len());
    for item in args {
        let Some((k, v)) = item.split_once('=') else {
            return Err(err(format!("expected <name>=<value>, got '{item}'")));
        };
        out.push((k.to_string(), v.to_string()));
    }
    Ok(out)
}

fn cmd_get(socket: &Path, args: &[String]) -> io::Result<()> {
    let (json, paths) = split_json_flag(args);
    if paths.is_empty() {
        return Err(err("usage: dot1oscli get [--json] <path>..."));
    }
    let path_refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let mut client = connect(socket)?;
    let vals = client.get(&path_refs)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&vals).map_err(io::Error::other)?);
    } else {
        for (k, v) in vals {
            println!("{k} = {v}");
        }
    }
    Ok(())
}

fn parse_supported_args(args: &[String]) -> io::Result<(bool, bool, Vec<String>)> {
    let mut json = false;
    let mut first_level = false;
    let mut paths = Vec::new();
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            "--first-level" => first_level = true,
            _ => paths.push(a.clone()),
        }
    }
    if paths.is_empty() {
        return Err(err("usage: dot1oscli supported [--json] [--first-level] <path>..."));
    }
    Ok((json, first_level, paths))
}

fn push_json_str(buf: &mut String, s: &str) {
    buf.push('"');
    for ch in s.chars() {
        match ch {
            '"' => buf.push_str("\\\""),
            '\\' => buf.push_str("\\\\"),
            '\n' => buf.push_str("\\n"),
            '\r' => buf.push_str("\\r"),
            '\t' => buf.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let hex = b"0123456789abcdef";
                let b = c as u8;
                buf.push_str("\\u00");
                buf.push(hex[(b >> 4) as usize] as char);
                buf.push(hex[(b & 0xf) as usize] as char);
            }
            c => buf.push(c),
        }
    }
    buf.push('"');
}

fn push_json_str_list(buf: &mut String, items: &[String]) {
    buf.push('[');
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            buf.push(',');
        }
        push_json_str(buf, s);
    }
    buf.push(']');
}

fn cmd_supported(socket: &Path, args: &[String]) -> io::Result<()> {
    let (json, first_level, paths) = parse_supported_args(args)?;
    let path_refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let mut client = connect(socket)?;
    let objects = client.get_supported_dm(&path_refs, first_level)?;
    let mut jbuf = String::from("{");
    let mut first_obj = true;
    for obj in objects.values() {
        if json {
            if !first_obj {
                jbuf.push(',');
            }
            first_obj = false;
            push_json_str(&mut jbuf, &obj.path);
            jbuf.push_str(":{\"table\":");
            jbuf.push_str(if obj.is_table { "true" } else { "false" });
            jbuf.push_str(",\"creatable\":");
            jbuf.push_str(if obj.is_creatable { "true" } else { "false" });
            jbuf.push_str(",\"keys\":");
            push_json_str_list(&mut jbuf, &obj.unique_keys);
            jbuf.push_str(",\"params\":{");
            for (i, p) in obj.params.iter().enumerate() {
                if i > 0 {
                    jbuf.push(',');
                }
                push_json_str(&mut jbuf, &p.name);
                jbuf.push_str(":{\"type\":");
                push_json_str(&mut jbuf, p.value_type.as_str());
                jbuf.push_str(",\"writable\":");
                jbuf.push_str(if p.writable { "true" } else { "false" });
                jbuf.push('}');
            }
            jbuf.push_str("},\"commands\":{");
            for (i, c) in obj.commands.iter().enumerate() {
                if i > 0 {
                    jbuf.push(',');
                }
                push_json_str(&mut jbuf, &c.name);
                jbuf.push_str(":{\"input\":");
                push_json_str_list(&mut jbuf, &c.input);
                jbuf.push_str(",\"output\":");
                push_json_str_list(&mut jbuf, &c.output);
                jbuf.push('}');
            }
            jbuf.push_str("},\"events\":{");
            for (i, e) in obj.events.iter().enumerate() {
                if i > 0 {
                    jbuf.push(',');
                }
                push_json_str(&mut jbuf, &e.name);
                jbuf.push_str(":{\"fields\":");
                push_json_str_list(&mut jbuf, &e.fields);
                jbuf.push('}');
            }
            jbuf.push_str("}}");
        } else {
            let tag = match (obj.is_table, obj.is_creatable) {
                (true, true) => " [table, creatable]",
                (true, false) => " [table]",
                (false, true) => " [creatable]",
                (false, false) => "",
            };
            println!("{}{tag}", obj.path);
            for p in &obj.params {
                let rw = if p.writable { "rw" } else { "ro" };
                println!("  {} ({}, {rw})", p.name, p.value_type.as_str());
            }
            for c in &obj.commands {
                let inp = c.input.join(", ");
                let outp = c.output.join(", ");
                if outp.is_empty() {
                    println!("  command {}({inp})", c.name);
                } else {
                    println!("  command {}({inp}) returns ({outp})", c.name);
                }
            }
            for e in &obj.events {
                println!("  event {}({})", e.name, e.fields.join(", "));
            }
        }
    }
    if json {
        jbuf.push('}');
        println!("{jbuf}");
    }
    Ok(())
}

fn cmd_instances(socket: &Path, args: &[String]) -> io::Result<()> {
    let (json, paths) = split_json_flag(args);
    if paths.is_empty() {
        return Err(err("usage: dot1oscli instances [--json] <path>..."));
    }
    let path_refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let mut client = connect(socket)?;
    let rows = client.get_instances(&path_refs, false)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&rows).map_err(io::Error::other)?);
    } else {
        for (path, keys) in rows {
            let desc = keys.into_iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" ");
            if desc.is_empty() { println!("{path}") } else { println!("{path}  {desc}") }
        }
    }
    Ok(())
}

fn cmd_set(socket: &Path, args: &[String]) -> io::Result<()> {
    let groups = group_set_args(args)?;
    let mut client = connect(socket)?;
    for (k, v) in client.set_grouped(&groups)? {
        println!("{k} = {v}");
    }
    Ok(())
}

fn cmd_add(socket: &Path, args: &[String]) -> io::Result<()> {
    let Some((table, rest)) = args.split_first() else {
        return Err(err("usage: dot1oscli add <table> [<param>=<value>...]"));
    };
    let kvs = parse_kv_args(rest)?;
    let kv_refs: Vec<(&str, &str)> = kvs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut client = connect(socket)?;
    let created = client.add(table, &kv_refs)?;
    if !created.is_empty() {
        println!("{created}");
    }
    Ok(())
}

fn cmd_del(socket: &Path, args: &[String]) -> io::Result<()> {
    if args.is_empty() {
        return Err(err("usage: dot1oscli del <path>..."));
    }
    let path_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut client = connect(socket)?;
    for path in client.delete(&path_refs)? {
        println!("{path}");
    }
    Ok(())
}

fn cmd_operate(socket: &Path, args: &[String]) -> io::Result<()> {
    let (json, rest) = split_json_flag(args);
    let Some((command, kv_args)) = rest.split_first() else {
        return Err(err("usage: dot1oscli operate [--json] <command> [<arg>=<value>...]"));
    };
    let kvs = parse_kv_args(kv_args)?;
    let kv_refs: Vec<(&str, &str)> = kvs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut client = connect(socket)?;
    let out = client.operate(command, &kv_refs)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&out).map_err(io::Error::other)?);
    } else {
        for (k, v) in out {
            println!("{k} = {v}");
        }
    }
    Ok(())
}

fn cmd_events(socket: &Path, args: &[String]) -> io::Result<()> {
    let mut json = false;
    let mut op_args: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--since" => {
                let v = args.get(i + 1).ok_or_else(|| err("--since requires a value"))?;
                op_args.push(("Since".into(), v.clone()));
                i += 1;
            }
            "--until" => {
                let v = args.get(i + 1).ok_or_else(|| err("--until requires a value"))?;
                op_args.push(("Until".into(), v.clone()));
                i += 1;
            }
            "--filter" => {
                let v = args.get(i + 1).ok_or_else(|| err("--filter requires a prefix"))?;
                op_args.push(("ReferenceList".into(), v.clone()));
                i += 1;
            }
            other => return Err(err(format!("unknown events flag '{other}'"))),
        }
        i += 1;
    }
    let op_refs: Vec<(&str, &str)> = op_args.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut client = connect(socket)?;
    let out = client.operate(REPLAY_CMD, &op_refs)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&out).map_err(io::Error::other)?);
    } else {
        let count = out.get("EventCount").map_or("0", String::as_str);
        let start = out.get("BufferStart").map_or("", String::as_str);
        let truncated = out.get("Truncated").map_or("false", String::as_str);
        println!("events={count} buffer_start={start} truncated={truncated}");
        if let Some(raw) = out.get("Events")
            && let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(raw)
        {
            for item in items {
                println!(
                    "  #{} {} {} {:?}",
                    item.get("seq").and_then(serde_json::Value::as_u64).unwrap_or(0),
                    item.get("last_time").and_then(serde_json::Value::as_str).unwrap_or(""),
                    item.get("path").and_then(serde_json::Value::as_str).unwrap_or(""),
                    item.get("values").unwrap_or(&serde_json::Value::Null)
                );
            }
        }
    }
    Ok(())
}

fn cmd_leds(socket: &Path, args: &[String]) -> io::Result<()> {
    match args {
        [sub] if sub == "probe" => leds_probe(socket, false, 0),
        [sub, flag] if sub == "probe" && flag == "--auto" => leds_probe(socket, true, 3),
        [sub, flag, secs] if sub == "probe" && flag == "--auto" => {
            let secs = secs.parse::<u64>().map_err(|_| err("--auto seconds must be a number"))?;
            leds_probe(socket, true, secs)
        }
        _ => Err(err("usage: dot1oscli leds probe [--auto [seconds]]")),
    }
}

fn leds_probe(socket: &Path, auto: bool, secs: u64) -> io::Result<()> {
    let mut client = connect(socket)?;
    let vals = client.get(&["Device.LEDs.LED."])?;
    let mut rows: BTreeMap<String, (String, String, String)> = BTreeMap::new();
    for (k, v) in vals {
        let Some(rest) = k.strip_prefix("Device.LEDs.LED.") else { continue };
        let Some((idx, leaf)) = rest.split_once('.') else { continue };
        let entry = rows.entry(format!("Device.LEDs.LED.{idx}.")).or_default();
        match leaf {
            "Alias" => entry.0 = v,
            "Enable" => entry.1 = v,
            "X_ISPX-CO_Trigger" => entry.2 = v,
            _ => {}
        }
    }
    if rows.is_empty() {
        println!("no LEDs found under Device.LEDs.LED.");
        return Ok(());
    }
    let set_all_off = |c: &mut Client| {
        let mut groups = BTreeMap::new();
        for row in rows.keys() {
            groups.insert(row.clone(), vec![("Enable".to_string(), "false".to_string())]);
        }
        let _ = c.set_grouped(&groups);
    };
    set_all_off(&mut client);

    let mut out_lines = vec!["[leds]".to_string()];
    let total = rows.len();
    let probe_res: io::Result<()> = (|| {
        for (i, (row, (alias, _, _))) in rows.iter().enumerate() {
            let mut g = BTreeMap::new();
            g.insert(
                row.clone(),
                vec![("Enable".to_string(), "true".to_string()), ("X_ISPX-CO_Trigger".to_string(), "timer".into())],
            );
            if client.set_grouped(&g).is_err() {
                g.insert(
                    row.clone(),
                    vec![
                        ("Enable".to_string(), "true".to_string()),
                        ("X_ISPX-CO_Trigger".to_string(), "default-on".into()),
                    ],
                );
                client.set_grouped(&g)?;
            }
            println!("[{}/{total}] {alias} ({row})", i + 1);
            if auto {
                if secs > 0 {
                    std::thread::sleep(Duration::from_secs(secs));
                }
                out_lines.push(format!("{} = {{ at = \"{alias}\" }}", i + 1));
            } else {
                print!("  label (empty to skip): ");
                let _ = io::stdout().flush();
                let mut label = String::new();
                io::stdin().lock().read_line(&mut label)?;
                let label = label.trim();
                if !label.is_empty() {
                    print!("  trigger (default-on, wan, wifi, netdev:<iface>, or empty): ");
                    let _ = io::stdout().flush();
                    let mut trig = String::new();
                    io::stdin().lock().read_line(&mut trig)?;
                    let trig = trig.trim();
                    if trig.is_empty() {
                        out_lines.push(format!("{} = {{ label = \"{label}\", at = \"{alias}\" }}", i + 1));
                    } else {
                        out_lines.push(format!(
                            "{} = {{ label = \"{label}\", at = \"{alias}\", X_ISPX-CO_Trigger = \"{trig}\" }}",
                            i + 1
                        ));
                    }
                }
            }
            let mut off = BTreeMap::new();
            off.insert(row.clone(), vec![("Enable".to_string(), "false".to_string())]);
            let _ = client.set_grouped(&off);
        }
        Ok(())
    })();

    // Always restore original Enable and X_ISPX-CO_Trigger values.
    let mut restore = BTreeMap::new();
    for (row, (_, enable, trig)) in &rows {
        restore.insert(
            row.clone(),
            vec![("Enable".to_string(), enable.clone()), ("X_ISPX-CO_Trigger".to_string(), trig.clone())],
        );
    }
    let _ = client.set_grouped(&restore);
    probe_res?;
    println!();
    for line in out_lines {
        println!("{line}");
    }
    Ok(())
}

fn read_opt(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).map_or_else(|_| String::new(), |s| s.trim_end().to_string())
}

fn build_capture() -> String {
    let mut out = String::new();
    let section = |out: &mut String, title: &str, body: &str| {
        *out += &format!("=== {title} ===\n");
        if !body.is_empty() {
            *out += body;
            if !body.ends_with('\n') {
                out.push('\n');
            }
        }
    };
    section(&mut out, "CMDLINE", &read_opt("/proc/cmdline"));
    section(&mut out, "VERSION", &read_opt("/proc/version"));
    section(&mut out, "CPUINFO", &read_opt("/proc/cpuinfo"));
    section(&mut out, "MEMINFO", &read_opt("/proc/meminfo"));
    section(&mut out, "MTD", &read_opt("/proc/mtd"));

    let mut ubi = String::new();
    if let Ok(entries) = fs::read_dir("/sys/class/ubi") {
        let mut names = entries.flatten().map(|e| e.path()).collect::<Vec<_>>();
        names.sort();
        for p in names {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            if p.join("name").exists() {
                ubi += &format!(
                    "{name}: name={} bytes={} corrupted={}\n",
                    read_opt(p.join("name")),
                    read_opt(p.join("data_bytes")),
                    read_opt(p.join("corrupted"))
                );
            }
        }
    }
    section(&mut out, "UBI", &ubi);

    let mut net = String::new();
    if let Ok(entries) = fs::read_dir("/sys/class/net") {
        let mut names = entries.flatten().map(|e| e.path()).collect::<Vec<_>>();
        names.sort();
        for p in names {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            net += &format!(
                "{name}: state={} mac={} carrier={} mtu={}\n",
                read_opt(p.join("operstate")),
                read_opt(p.join("address")),
                read_opt(p.join("carrier")),
                read_opt(p.join("mtu"))
            );
        }
    }
    section(&mut out, "NET", &net);

    let mut leds = String::new();
    if let Ok(entries) = fs::read_dir("/sys/class/leds") {
        let mut names = entries.flatten().map(|e| e.path()).collect::<Vec<_>>();
        names.sort();
        for p in names {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            leds += &format!(
                "{name}: brightness={}/{} trigger={}\n",
                read_opt(p.join("brightness")),
                read_opt(p.join("max_brightness")),
                read_opt(p.join("trigger"))
            );
        }
    }
    section(&mut out, "LEDS", &leds);
    section(&mut out, "STAT", &read_opt("/proc/stat"));
    section(&mut out, "INTERRUPTS", &read_opt("/proc/interrupts"));

    let mut pstore = String::new();
    if let Ok(entries) = fs::read_dir("/sys/fs/pstore") {
        for e in entries.flatten() {
            pstore += &format!("{}\n", e.file_name().to_string_lossy());
        }
    }
    section(&mut out, "PSTORE", &pstore);
    out
}

fn cmd_capture(args: &[String]) -> io::Result<()> {
    let data = build_capture();
    match args {
        [] => {
            print!("{data}");
            Ok(())
        }
        [file] => {
            fs::write(file, &data)?;
            println!("wrote {file} ({} bytes)", data.len());
            Ok(())
        }
        _ => Err(err("usage: dot1oscli capture [output-file]")),
    }
}

#[derive(Debug, PartialEq)]
struct NetconsoleCfg {
    target_ip: String,
    target_port: u16,
    iface: Option<String>,
    local_port: u16,
    mac: Option<String>,
}

fn parse_netconsole_enable(args: &[String]) -> io::Result<NetconsoleCfg> {
    let mut mac = None;
    let mut pos = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--mac" {
            let m = args.get(i + 1).ok_or_else(|| err("--mac requires an address"))?;
            mac = Some(m.clone());
            i += 1;
        } else {
            pos.push(args[i].clone());
        }
        i += 1;
    }
    let Some(target_ip) = pos.first().cloned() else {
        return Err(err(
            "usage: dot1oscli netconsole enable <target-ip> [target-port] [iface] [local-port] [--mac MAC]",
        ));
    };
    let target_port = match pos.get(1) {
        Some(p) => p.parse::<u16>().map_err(|_| err("invalid target-port"))?,
        None => 6666,
    };
    let iface = pos.get(2).cloned();
    let local_port = match pos.get(3) {
        Some(p) => p.parse::<u16>().map_err(|_| err("invalid local-port"))?,
        None => 6665,
    };
    Ok(NetconsoleCfg { target_ip, target_port, iface, local_port, mac })
}

fn arp_mac(ip: &str) -> Option<(String, String)> {
    let text = fs::read_to_string("/proc/net/arp").ok()?;
    for line in text.lines().skip(1) {
        let cols = line.split_whitespace().collect::<Vec<_>>();
        if cols.len() >= 6 && cols[0] == ip && cols[3] != "00:00:00:00:00:00" {
            return Some((cols[3].to_string(), cols[5].to_string()));
        }
    }
    None
}

fn cmd_netconsole(args: &[String]) -> io::Result<()> {
    let Some((sub, rest)) = args.split_first() else {
        return Err(err("usage: dot1oscli netconsole <status | enable ... | disable>"));
    };
    let dir = Path::new(NETCONSOLE_DIR);
    match sub.as_str() {
        "status" => {
            if !dir.exists() {
                println!("netconsole: disabled");
                return Ok(());
            }
            for f in ["enabled", "dev_name", "local_port", "remote_ip", "remote_port", "remote_mac"] {
                println!("{f} = {}", read_opt(dir.join(f)));
            }
            Ok(())
        }
        "disable" => {
            if dir.exists() {
                let _ = fs::write(dir.join("enabled"), "0\n");
                let _ = fs::remove_dir(dir);
            }
            println!("netconsole: disabled");
            Ok(())
        }
        "enable" => {
            let cfg = parse_netconsole_enable(rest)?;
            if !Path::new(CONFIGFS_ROOT).join("netconsole").exists() {
                let _ =
                    rustix::mount::mount("none", CONFIGFS_ROOT, "configfs", rustix::mount::MountFlags::empty(), None);
            }
            if !Path::new(CONFIGFS_ROOT).join("netconsole").exists() {
                return Err(err(
                    "dynamic netconsole is not available in this kernel (missing CONFIG_NETCONSOLE_DYNAMIC / configfs; use a diag image)",
                ));
            }
            let (mac, arp_iface) = match cfg.mac {
                Some(m) => (m, None),
                None => match arp_mac(&cfg.target_ip) {
                    Some((m, dev)) => (m, Some(dev)),
                    None => {
                        return Err(err(format!(
                            "no ARP entry for {}; pass --mac <mac> or ping target first",
                            cfg.target_ip
                        )));
                    }
                },
            };
            let iface =
                cfg.iface.or(arp_iface).ok_or_else(|| err("missing interface name; pass [iface] after target-port"))?;
            fs::create_dir_all(dir)?;
            let _ = fs::write(dir.join("enabled"), "0\n");
            fs::write(dir.join("dev_name"), format!("{iface}\n"))?;
            fs::write(dir.join("local_port"), format!("{}\n", cfg.local_port))?;
            fs::write(dir.join("remote_ip"), format!("{}\n", cfg.target_ip))?;
            fs::write(dir.join("remote_port"), format!("{}\n", cfg.target_port))?;
            fs::write(dir.join("remote_mac"), format!("{mac}\n"))?;
            fs::write(dir.join("enabled"), "1\n")?;
            println!("netconsole: enabled -> {}:{} via {} ({mac})", cfg.target_ip, cfg.target_port, iface);
            Ok(())
        }
        other => Err(err(format!("unknown netconsole command '{other}'"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_set_parameters_by_object() {
        let args = vec![
            "Device.WiFi.Radio.1.Channel=36".into(),
            "Device.WiFi.Radio.1.Enable=true".into(),
            "Device.LocalAgent.X_ISPX-CO_LocalCLIEnable=true".into(),
        ];
        let g = group_set_args(&args).unwrap();
        assert_eq!(g["Device.WiFi.Radio.1."], vec![("Channel".into(), "36".into()), ("Enable".into(), "true".into())]);
        assert_eq!(g["Device.LocalAgent."], vec![("X_ISPX-CO_LocalCLIEnable".into(), "true".into())]);
        assert!(group_set_args(&["bad".into()]).is_err());
        assert!(group_set_args(&["NoDot=1".into()]).is_err());
        assert!(group_set_args(&["Trailing.=1".into()]).is_err());
    }

    #[test]
    fn parses_netconsole_enable_arguments() {
        let args = vec![
            "192.0.2.10".into(),
            "7777".into(),
            "eth0".into(),
            "6000".into(),
            "--mac".into(),
            "aa:bb:cc:dd:ee:ff".into(),
        ];
        assert_eq!(
            parse_netconsole_enable(&args).unwrap(),
            NetconsoleCfg {
                target_ip: "192.0.2.10".into(),
                target_port: 7777,
                iface: Some("eth0".into()),
                local_port: 6000,
                mac: Some("aa:bb:cc:dd:ee:ff".into()),
            }
        );
        let minimal = parse_netconsole_enable(&["192.0.2.10".into()]).unwrap();
        assert_eq!((minimal.target_port, minimal.local_port, minimal.iface), (6666, 6665, None));
        assert!(parse_netconsole_enable(&[]).is_err());
    }

    #[test]
    fn parses_supported_flags_and_paths() {
        let args = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse_supported_args(&args(&["--json", "--first-level", "Device."])).unwrap(),
            (true, true, vec!["Device.".into()])
        );
        assert_eq!(
            parse_supported_args(&args(&["Device.WiFi.", "--first-level", "Device.IP."])).unwrap(),
            (false, true, vec!["Device.WiFi.".into(), "Device.IP.".into()])
        );
        assert!(parse_supported_args(&args(&["--json"])).is_err());
    }

    #[test]
    fn capture_includes_core_sections() {
        let out = build_capture();
        for section in ["=== CMDLINE ===", "=== CPUINFO ===", "=== MEMINFO ===", "=== NET ==="] {
            assert!(out.contains(section), "missing {section}");
        }
    }
}

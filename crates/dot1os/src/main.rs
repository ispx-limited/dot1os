//! One executable for every process. The first argument says which one to be:
//! `core` starts the others. As the first program of a kernel it is `init`,
//! whatever its arguments.

mod settings;

use dot1os_core::Manager;
use settings::SETTINGS;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() -> ExitCode {
    let mut arguments = std::env::args();
    // The kernel hands its first program every word that the bootloader said and it
    // did not understand itself, so what follows the name means nothing here.
    if std::process::id() == 1 && arguments.next().is_some_and(|program| program.ends_with("/init")) {
        dot1os_init::run();
    }
    let name = std::env::args().nth(1).unwrap_or_default();
    let result = match name.as_str() {
        "core" => core(),
        "dhcp" => dot1os_dhcp::run(),
        "dhcp-server" => dot1os_dhcp::server::run(),
        "firewall" => dot1os_firewall::run(),
        "lan" => dot1os_lan::run(),
        "wan" => dot1os_wan::run(),
        "proof" => dot1os_init::proof(),
        "slot" => dot1os_init::slot::run(),
        "ssh" => dot1os_management::ssh::run(),
        "device" => dot1os_device::run(),
        "usp" => dot1os_management::usp::run(),
        _ => {
            eprintln!("usage: dot1os core\n       dot1os slot [1|2|write FILE]\n\nSettings, from the environment:");
            for setting in SETTINGS {
                eprintln!("  {:<26}{:<13}{}", setting.name, setting.reader, setting.meaning.replace('`', ""));
            }
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{name}: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Our own managers. A maker's are in the same form, in a folder.
const OURS: [&str; 9] = [
    include_str!("../managers/device.json"),
    include_str!("../managers/usp.json"),
    include_str!("../managers/wan.json"),
    include_str!("../managers/dhcp.json"),
    include_str!("../managers/firewall.json"),
    include_str!("../managers/lan.json"),
    include_str!("../managers/dhcp-server.json"),
    include_str!("../managers/ssh.json"),
    include_str!("../managers/proof.json"),
];

fn core() -> io::Result<()> {
    let setting = |name: &str| std::env::var(name).ok();
    let state = setting("DOT1OS_STATE").unwrap_or_else(|| "/var/lib/dot1os".into());
    let folder = setting("DOT1OS_MANAGERS").unwrap_or_else(|| "/etc/dot1os/managers".into());
    let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());

    let mut managers =
        OURS.map(|text| Manager::read(text).map_err(io::Error::other)).into_iter().collect::<Result<Vec<_>, _>>()?;
    for theirs in from_folder(Path::new(&folder)) {
        // One with the name of ours takes its place.
        match managers.iter_mut().find(|ours| ours.name == theirs.name) {
            Some(ours) => *ours = theirs,
            None => managers.push(theirs),
        }
    }
    managers.retain(|manager| match manager.when.as_deref().map(|when| when.split_once('=').ok_or(when)) {
        None => true,
        Some(Ok((name, value))) => setting(name).is_some_and(|set| set == value),
        Some(Err(name)) => setting(name).is_some(),
    });
    for manager in &mut managers {
        manager.environment = manager.settings.iter().filter_map(|name| Some((name.clone(), setting(name)?))).collect();
        manager.environment.push(("DOT1OS_STARTED".into(), started.to_string()));
        if manager.name == "lan" {
            // The ports to the home are rows of a table that `wan` has the first one of. This
            // goes when `network` has the whole table (decision 0023).
            let ports = setting("DOT1OS_LAN").unwrap_or_default();
            let row = |(_, row)| format!("Device.Ethernet.Interface.{row}.");
            manager.owns.extend(ports.split_whitespace().zip(2..).map(row));
        }
    }
    dot1os_core::run(std::env::current_exe()?, &state, managers)
}

/// The managers that a maker put in the image, by the names of their files. One that is
/// wrong is left out, and the rest go on.
fn from_folder(folder: &Path) -> Vec<Manager> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().filter_map(|entry| Some(entry.ok()?.path()));
    let mut files = entries.filter(|path| path.extension().is_some_and(|kind| kind == "json")).collect::<Vec<_>>();
    files.sort();
    let read = |path: &PathBuf| {
        let manager =
            std::fs::read_to_string(path).map_err(|error| error.to_string()).and_then(|text| Manager::read(&text));
        manager.map_err(|wrong| eprintln!("core: {} is left out: {wrong}", path.display())).ok()
    };
    files.iter().filter_map(read).collect()
}

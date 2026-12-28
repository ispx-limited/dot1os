//! One executable for every process. The first argument says which one to be:
//! `core` starts the others. As the first program of a kernel it is `init`,
//! whatever its arguments.

mod settings;

use dot1os_core::{FirstRow, Manager};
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
        "network" => dot1os_network::run(),
        "parts" => {
            print!("{}", parts(dot1os_network::sockets(), dot1os_wifi::radios()));
            Ok(())
        }
        "proof" => dot1os_init::proof(),
        "slot" => dot1os_init::slot::run(),
        "ssh" => dot1os_management::ssh::run(),
        "device" => dot1os_device::run(),
        "usp" => dot1os_management::usp::run(),
        "wifi" => dot1os_wifi::run(),
        _ => {
            eprintln!(
                "usage: dot1os core\n       dot1os slot [1|2|write FILE]\n       dot1os parts\n\nSettings, from the environment:"
            );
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

/// The sockets and radios of this router, as the file of its model has them.
fn parts(sockets: Vec<(String, String)>, radios: Vec<(String, Vec<String>)>) -> String {
    let mut out =
        String::from("# What is in this router. Give each socket the label that is printed beside it.\n[ports]\n");
    for (index, (name, at)) in sockets.iter().enumerate() {
        out += &format!("{} = {{ label = \"{name}\", at = \"{at}\" }}\n", index + 1);
    }
    out += "\n[radios]\n";
    for (index, (at, bands)) in radios.iter().enumerate() {
        out += &format!("{} = {{ at = \"{at}\" }} # {}\n", index + 1, bands.join(", "));
    }
    out
}

/// Our own managers. A maker's are in the same form, in a folder.
const OURS: [&str; 9] = [
    include_str!("../managers/device.json"),
    include_str!("../managers/usp.json"),
    include_str!("../managers/network.json"),
    include_str!("../managers/wifi.json"),
    include_str!("../managers/dhcp.json"),
    include_str!("../managers/firewall.json"),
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
    }
    let first = setting("DOT1OS_FIRST").unwrap_or_else(|| "/etc/dot1os/first.json".into());
    dot1os_core::run(std::env::current_exe()?, &state, managers, first_rows(Path::new(&first)))
}

fn first_rows(file: &Path) -> Vec<FirstRow> {
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    serde_json::from_str(&text).unwrap_or_else(|error| {
        eprintln!("core: {} is left out: {error}", file.display());
        Vec::new()
    })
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

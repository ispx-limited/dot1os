//! One executable for every process. The first argument says which one to be:
//! `core` starts the others. As the first program of a kernel it is `init`,
//! whatever its arguments.

mod cli;
mod managers;
mod settings;

use dot1os_core::{FirstRow, Manager, Right};
use managers::OURS;
use settings::SETTINGS;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    let mut arguments = std::env::args();
    let argv0 = arguments.next().unwrap_or_default();
    // The kernel hands its first program every word that the bootloader said and it
    // did not understand itself, so what follows the name means nothing here.
    if std::process::id() == 1 && argv0.ends_with("/init") {
        dot1os_init::run();
    }
    let result = if Path::new(&argv0).file_name().is_some_and(|n| n == "dot1oscli") {
        cli::run(arguments)
    } else {
        let name = arguments.next().unwrap_or_default();
        match name.as_str() {
            "core" => core(),
            "cli" => cli::run(arguments),
            "parts" => {
                print!("{}", parts(dot1os_network::sockets(), dot1os_wifi::radios(), dot1os_led::leds()));
                Ok(())
            }
            dot1os_wifi::HOSTAPD => dot1os_hostapd::run(arguments),
            dot1os_wifi::WPA_SUPPLICANT => dot1os_hostapd::run_client(arguments),
            dot1os_ppp::DOOR => dot1os_ppp::door(),
            "slot" => dot1os_init::slot::run(),
            "modload" => match arguments.next() {
                Some(file) => {
                    let params = arguments.next().unwrap_or_default();
                    dot1os_init::modules::load_file(Path::new(&file), &params)
                }
                None => Err(io::Error::other("usage: dot1os modload FILE [PARAMS]")),
            },
            "fetch" => dot1os_init::fetch::run(),
            "app-run" => dot1os_apps::run_container(),
            _ if let Some(ours) = OURS.iter().find(|ours| ours.name == name) => (ours.run)(),
            _ => {
                eprintln!(
                    "usage: dot1os core\n       dot1os cli <command> [args...]\n       dot1os slot [1|2|write FILE]\n       dot1os parts\n\nSettings, from the environment:"
                );
                for setting in SETTINGS {
                    eprintln!("  {:<26}{:<13}{}", setting.name, setting.reader, setting.meaning.replace('`', ""));
                }
                return ExitCode::FAILURE;
            }
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The sockets, radios and LEDs of this router, as the file of its model has them.
fn parts(sockets: Vec<(String, String)>, radios: Vec<(String, Vec<String>)>, leds: Vec<(String, u32)>) -> String {
    let mut out =
        String::from("# What is in this router. Give each socket the label that is printed beside it.\n[ports]\n");
    for (index, (name, at)) in sockets.iter().enumerate() {
        out += &format!("{} = {{ label = \"{name}\", at = \"{at}\" }}\n", index + 1);
    }
    out += "\n[radios]\n";
    for (index, (at, bands)) in radios.iter().enumerate() {
        out += &format!("{} = {{ at = \"{at}\" }} # {}\n", index + 1, bands.join(", "));
    }
    if !leds.is_empty() {
        out += "\n[leds]\n";
        for (index, (name, max)) in leds.iter().enumerate() {
            out += &format!("{} = {{ at = \"{name}\" }} # max {max}\n", index + 1);
        }
    }
    out
}

fn core() -> io::Result<()> {
    let setting = |name: &str| std::env::var(name).ok();
    let state = setting("DOT1OS_STATE").unwrap_or_else(|| "/var/lib/dot1os".into());
    let folder = setting("DOT1OS_MANAGERS").unwrap_or_else(|| "/etc/dot1os/managers".into());
    let started = dot1os_clock::running().as_secs();

    let mut managers =
        OURS.iter().map(|ours| Manager::read(ours.file).map_err(io::Error::other)).collect::<Result<Vec<_>, _>>()?;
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
    let clock = setting("DOT1OS_CLOCK").is_none_or(|clock| clock != "no");
    for manager in &mut managers {
        manager.rights.retain(|right| clock || *right != Right::Clock);
        manager.environment = manager.settings.iter().filter_map(|name| Some((name.clone(), setting(name)?))).collect();
        manager.environment.push(("DOT1OS_STARTED".into(), started.to_string()));
    }
    let undo = setting("DOT1OS_UNDO_SECONDS").and_then(|seconds| seconds.parse().ok()).unwrap_or(90);
    let undo = Duration::from_secs(undo);
    let first = setting("DOT1OS_FIRST").unwrap_or_else(|| "/etc/dot1os/first.json".into());
    let built = setting("DOT1OS_BUILT").filter(|_| clock).and_then(|built| built.parse().ok()).map(Duration::from_secs);
    let mut first = first_rows(Path::new(&first));
    first.extend(controller(&setting, &first));
    dot1os_core::run(std::env::current_exe()?, &state, managers, first, undo, built)
}

/// The broker and the controller of the settings, as the rows that they are. Rows of the image take their place.
fn controller(setting: &impl Fn(&str) -> Option<String>, first: &[FirstRow]) -> Vec<FirstRow> {
    const ROLES: &str = "Device.LocalAgent.ControllerTrust.Role.";
    const TABLES: [&str; 2] = ["Device.MQTT.Client.", "Device.LocalAgent.Controller."];
    let set = |name: &str| setting(name).filter(|value| !value.is_empty());
    let (Some(broker), Some(controller)) = (set("DOT1OS_USP_BROKER"), set("DOT1OS_USP_CONTROLLER")) else {
        return Vec::new();
    };
    if first.iter().any(|row| TABLES.contains(&row.table.as_str())) {
        return Vec::new();
    }
    let Some((is_tls, address)) = dot1os_management::usp::address(&broker) else {
        eprintln!("core: {broker} is no address of a broker. It is mqtt://name:port, or mqtts://name:port for TLS");
        return Vec::new();
    };
    let password = set("DOT1OS_USP_PASSWORD_FILE").map(|file| {
        std::fs::read_to_string(&file).unwrap_or_else(|error| {
            eprintln!("core: {file}: {error}");
            String::new()
        })
    });
    let (name, port) = address.rsplit_once(':').unwrap_or((&address, "1883"));
    let row = |table: &str, values: &[(&str, &str)]| {
        let values = values.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
        FirstRow { table: table.into(), number: Some(1), place: None, values }
    };
    // It may do everything, as before there were roles.
    let number = first.iter().filter(|row| row.table == ROLES).filter_map(|row| row.number).max().unwrap_or(0) + 1;
    let role = format!("{ROLES}{number}");
    vec![
        row(
            TABLES[0],
            &[
                ("Alias", "cpe-settings"),
                ("BrokerAddress", name),
                ("BrokerPort", port),
                ("TransportProtocol", if is_tls { "TLS" } else { "TCP/IP" }),
                ("Password", password.unwrap_or_default().trim()),
            ],
        ),
        FirstRow {
            number: Some(number),
            ..row(ROLES, &[("Alias", "cpe-settings"), ("Name", "Full Access"), ("Enable", "true")])
        },
        row(
            &format!("{role}.Permission."),
            &[
                ("Enable", "true"),
                ("Order", "1"),
                ("Targets", "Device."),
                ("Param", "rwxn"),
                ("Obj", "rwxn"),
                ("InstantiatedObj", "rwxn"),
                ("CommandEvent", "rwxn"),
            ],
        ),
        row(TABLES[1], &[("Alias", "cpe-settings"), ("EndpointID", &controller), ("AssignedRole", &role)]),
        row("Device.LocalAgent.Controller.1.MTP.", &[("MQTT.Reference", "Device.MQTT.Client.1")]),
    ]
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

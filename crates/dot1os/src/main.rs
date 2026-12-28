//! One executable for every process. The first argument says which one to be:
//! `core` starts the others.

mod settings;

use dot1os_core::Manager;
use settings::SETTINGS;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() -> ExitCode {
    let name = std::env::args().nth(1).unwrap_or_default();
    let result = match name.as_str() {
        "core" => core(),
        "system" => dot1os_system::run(),
        "usp" => dot1os_usp::run(),
        _ => {
            eprintln!("usage: dot1os core\n\nSettings, from the environment:");
            for setting in SETTINGS {
                eprintln!("  {:<26}{}", setting.name, setting.meaning.replace('`', ""));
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

fn core() -> io::Result<()> {
    let state = std::env::var("DOT1OS_STATE").unwrap_or_else(|_| "/var/lib/dot1os".into());
    let pass = |reader: &str| {
        let names = SETTINGS.iter().filter(|setting| setting.reader == reader).map(|setting| setting.name);
        names.filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?))).collect::<Vec<_>>()
    };
    let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    let mut system = pass("system");
    system.push(("DOT1OS_STARTED".into(), started.to_string()));

    let managers = vec![
        Manager { name: "system", owns: &["Device.DeviceInfo."], reads: &[], commits: false, environment: system },
        Manager {
            name: "usp",
            owns: &["Device.LocalAgent.", "usp."],
            reads: &["Device.", "usp."],
            commits: true,
            environment: pass("usp"),
        },
    ];
    dot1os_core::run(std::env::current_exe()?, &PathBuf::from(state), managers)
}

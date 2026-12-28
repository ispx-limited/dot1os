//! One executable for every process. The first argument says which one to be:
//! `core` starts the others.

use dot1os_core::Manager;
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
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "usage: dot1os core")),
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
    let pass = |names: &[&str]| {
        let found = names.iter().filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?)));
        found.collect::<Vec<_>>()
    };
    let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    let mut system = pass(&["DOT1OS_OUI", "DOT1OS_SERIAL", "DOT1OS_MODEL", "DOT1OS_HARDWARE"]);
    system.push(("DOT1OS_STARTED".into(), started.to_string()));

    let managers = vec![
        Manager { name: "system", owns: &["Device.DeviceInfo."], reads: &[], commits: false, environment: system },
        Manager {
            name: "usp",
            owns: &["Device.LocalAgent.", "usp."],
            reads: &["Device.", "usp."],
            commits: true,
            environment: pass(&["DOT1OS_USP_BROKER", "DOT1OS_USP_CONTROLLER", "DOT1OS_USP_PASSWORD_FILE"]),
        },
    ];
    dot1os_core::run(std::env::current_exe()?, &PathBuf::from(state), managers)
}

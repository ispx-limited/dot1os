//! One executable for every process. The first argument says which one to be:
//! `core` starts the others. As the first program of a kernel it is `init`,
//! whatever its arguments.

mod settings;

use dot1os_core::{Manager, paths};
use settings::SETTINGS;
use std::io;
use std::path::PathBuf;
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
    let mut device = pass("device");
    device.push(("DOT1OS_STARTED".into(), started.to_string()));

    let mut managers = vec![
        Manager {
            name: "device",
            owns: paths(&["Device.DeviceInfo."]),
            reads: paths(&[]),
            commits: false,
            user: Some(101),
            environment: device,
        },
        Manager {
            name: "usp",
            owns: paths(&["Device.LocalAgent.", "usp."]),
            reads: paths(&["Device.", "usp."]),
            commits: true,
            user: Some(102),
            environment: pass("usp"),
        },
    ];
    // The rest is for a gateway that is a whole machine, and starts when asked for.
    if std::env::var_os("DOT1OS_WAN").is_some() {
        managers.push(Manager {
            name: "wan",
            owns: paths(&["Device.Ethernet.Interface.1."]),
            reads: paths(&["Device.DHCPv4.Client."]),
            commits: false,
            user: None,
            environment: pass("wan"),
        });
        managers.push(Manager {
            name: "dhcp",
            owns: paths(&["Device.DHCPv4.Client."]),
            reads: paths(&["Device.Ethernet.Interface.1."]),
            commits: false,
            user: Some(103),
            environment: pass("dhcp"),
        });
        managers.push(Manager {
            name: "firewall",
            owns: paths(&["Device.Firewall.", "Device.NAT."]),
            reads: paths(&["Device.Ethernet.Interface.1.", "Device.IP.Interface.2.", "ssh."]),
            commits: false,
            user: None,
            environment: vec![],
        });
    }
    if let Ok(lan) = std::env::var("DOT1OS_LAN") {
        // The first row of the table is the port to the provider.
        let row = |(_, row)| format!("Device.Ethernet.Interface.{row}.");
        let lan_ports = lan.split_whitespace().zip(2..).map(row).collect::<Vec<_>>();
        managers.push(Manager {
            name: "lan",
            owns: [lan_ports, paths(&["Device.IP.Interface.2."])].concat(),
            reads: paths(&[]),
            commits: false,
            user: None,
            environment: pass("lan"),
        });
        managers.push(Manager {
            name: "dhcp-server",
            owns: paths(&["Device.DHCPv4.Server."]),
            reads: paths(&["Device.IP.Interface.2.", "Device.DHCPv4.Client.", "Device.NAT."]),
            commits: false,
            user: Some(104),
            environment: pass("dhcp-server"),
        });
    }
    if std::env::var("DOT1OS_SSH").is_ok_and(|ssh| ssh == "yes") {
        managers.push(Manager {
            name: "ssh",
            owns: paths(&["ssh."]),
            reads: paths(&[]),
            commits: false,
            user: None,
            environment: pass("ssh"),
        });
    }
    if std::env::var_os("DOT1OS_PROOF").is_some() {
        managers.push(Manager {
            name: "proof",
            owns: paths(&[]),
            reads: paths(&["usp.", "ssh.", "Device.Firewall."]),
            commits: false,
            user: None,
            environment: pass("proof"),
        });
    }
    dot1os_core::run(std::env::current_exe()?, &PathBuf::from(state), managers)
}

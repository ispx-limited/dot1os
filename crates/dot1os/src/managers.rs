//! Our own managers. A new one is a line here and its file in `managers`, which is of the same
//! kind as a maker's. The users in an image, the reference and the pictures follow from these.

use dot1os_bus::Def;
use std::io;

/// The program does not use `defs`, and the tests of the documents do not use `run`.
#[allow(dead_code)]
pub struct Ours {
    pub name: &'static str,
    /// Its file, which says what it may do.
    pub file: &'static str,
    pub run: fn() -> io::Result<()>,
    /// What it answers for.
    pub defs: fn() -> Vec<Def>,
}

macro_rules! ours {
    ($($(#[$attr:meta])* $name:literal: $run:path, $defs:expr;)*) => {
        &[$($(#[$attr])* Ours {
            name: $name,
            file: include_str!(concat!("../managers/", $name, ".json")),
            run: $run,
            defs: $defs,
        }),*]
    };
}

pub const OURS: &[Ours] = ours! {
    "device": dot1os_device::run, dot1os_device::defs;
    "usp": dot1os_management::usp::run, dot1os_management::usp::defs;
    "network": dot1os_network::run, dot1os_network::defs;
    "wifi": dot1os_wifi::run, dot1os_wifi::defs;
    "dhcp": dot1os_dhcp::run, dot1os_dhcp::defs;
    "ppp": dot1os_ppp::run, dot1os_ppp::defs;
    "time": dot1os_time::run, dot1os_time::defs;
    "firewall": dot1os_firewall::run, dot1os_firewall::defs;
    "dhcp-server": dot1os_dhcp::server::run, dot1os_dhcp::server::defs;
    "ssh": dot1os_management::ssh::run, dot1os_management::ssh::defs;
    "proof": dot1os_init::proof, dot1os_init::defs;
    "apps": dot1os_apps::run, dot1os_apps::defs;
    "diag": dot1os_diag::run, dot1os_diag::defs;
    "led": dot1os_led::run, dot1os_led::defs;
    "mesh": dot1os_mesh::run, dot1os_mesh::defs;
    #[cfg(feature = "voice")]
    "voice": dot1os_voice::run, dot1os_voice::defs;
    "broker": dot1os_management::usp::broker::run, Vec::new;
    "local": dot1os_management::usp::local::run, Vec::new;
};

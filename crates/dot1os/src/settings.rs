//! Every setting taken from the environment, and who gets to see it. The
//! reference in `docs/` is made from this list.

pub struct Setting {
    pub name: &'static str,
    /// The process that reads it. No other one is given it.
    pub reader: &'static str,
    pub meaning: &'static str,
}

const fn setting(name: &'static str, reader: &'static str, meaning: &'static str) -> Setting {
    Setting { name, reader, meaning }
}

pub const SETTINGS: &[Setting] = &[
    setting("DOT1OS_STATE", "core", "Where the configuration is kept. `/var/lib/dot1os` if not set."),
    setting("DOT1OS_OUI", "system", "The maker's six hexadecimal digits, the first part of the gateway's name."),
    setting("DOT1OS_SERIAL", "system", "The serial number, the second part of the gateway's name."),
    setting("DOT1OS_MODEL", "system", "The model name. `container` if not set."),
    setting("DOT1OS_HARDWARE", "system", "The hardware version."),
    setting("DOT1OS_USP_BROKER", "usp", "Host and port of the MQTT broker. No connection is made without it."),
    setting("DOT1OS_USP_CONTROLLER", "usp", "The endpoint ID of the one controller that is answered."),
    setting("DOT1OS_USP_PASSWORD_FILE", "usp", "A file with the broker password. The user name is the gateway's name."),
];

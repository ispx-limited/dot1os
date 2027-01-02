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
    setting(
        "DOT1OS_STATE",
        "core",
        "Where the configuration is kept: a folder, `flash:<part>`, or `ubi:<part>:<volume>`. `/var/lib/dot1os` if not set.",
    ),
    setting(
        "DOT1OS_LOCAL_USP",
        "local",
        "`yes` to open the root-only local TR-369 Unix domain socket at boot. Off by default; see docs/hardening.md.",
    ),
    setting(
        "DOT1OS_LOCAL_USP_SOCKET",
        "local",
        "Path of the local TR-369 Unix domain socket. `/run/dot1os/local.sock` if not set.",
    ),
    setting(
        "DOT1OS_FIRST",
        "core",
        "A file with the rows and values that a gateway starts with. Those that nobody changed follow it. `/etc/dot1os/first.json` if not set.",
    ),
    setting("DOT1OS_MANAGERS", "core", "A folder with files of more managers. `/etc/dot1os/managers` if not set."),
    setting(
        "DOT1OS_UNDO_SECONDS",
        "core",
        "How long the controller has to answer after a change that may cut the gateway off, before it is undone. 90 if not set.",
    ),
    setting(
        "DOT1OS_CLOCK",
        "core",
        "`no` if something else sets the clock of this machine, as in a container. Then dot1os only says whether it is right.",
    ),
    setting(
        "DOT1OS_BUILT",
        "time, usp",
        "When this system was made, in seconds since 1970. It is never earlier than that, and the clock starts there.",
    ),
    setting("DOT1OS_CONSOLE", "init", "`yes` puts a shell on the serial port, in an image that has one."),
    setting("DOT1OS_SSH", "core", "`yes` runs the SSH server, in an image that has one."),
    setting("DOT1OS_PROOF", "proof", "Names on the bus that must all be true before a start counts as good."),
    setting(
        "DOT1OS_START_COUNT",
        "proof",
        "The part of the flash where the bootloader counts starts. Set to zero after a good one.",
    ),
    setting(
        "DOT1OS_SLOT_SETTING",
        "slot, proof",
        "The part of the flash with the bootloader's settings, and the one that says which system it starts.",
    ),
    setting(
        "DOT1OS_SLOTS",
        "slot, proof",
        "The parts of the flash that hold the two systems, with a comma between them.",
    ),
    setting(
        "DOT1OS_SINGLE_SLOT",
        "proof",
        "Single-slot UBI upgrade target (`ubi:<mtd>:<kernel-vol>:<rootfs-vol>`). Enables atomic staged upgrades when `Device.DeviceInfo.X_ISPX-CO_AllowSingleSlotUpgrade` is true.",
    ),
    setting(
        "DOT1OS_SYSTEM_STORE",
        "slot, proof",
        "Where read-only SquashFS system slots live for split images: `ubi:<part>` or `block:<slot1>,<slot2>`.",
    ),
    setting(
        "DOT1OS_PROOF_SECONDS",
        "init",
        "How long a start has to be proven good before the router restarts when `DOT1OS_PROOF` is set. 300 if not set.",
    ),
    setting("DOT1OS_OUI", "device", "The maker's six hexadecimal digits, the first part of the gateway's name."),
    setting(
        "DOT1OS_SERIAL",
        "device",
        "The serial number, the second part of the gateway's name. What the factory wrote if not set.",
    ),
    setting(
        "DOT1OS_FACTORY_SERIAL",
        "init",
        "The part of the flash where the factory wrote about this unit, and what it calls the serial number there.",
    ),
    setting("DOT1OS_MANUFACTURER", "device", "The name of the maker."),
    setting("DOT1OS_MODEL", "device", "The model name. `container` if not set."),
    setting(
        "DOT1OS_CLASS",
        "device",
        "The product class, in which no two serial numbers are the same. The model name if not set.",
    ),
    setting("DOT1OS_HARDWARE", "device", "The hardware version."),
    setting("DOT1OS_VERSION", "device, proof", "The version of the system in this image. That of dot1os if not set."),
    setting(
        "DOT1OS_PROVIDER",
        "proof",
        "Whose image this is. A controller can then only bring images of the same provider.",
    ),
    setting(
        "DOT1OS_ALLOW_NO_PROFILE",
        "pack.sh",
        "Set to `1` to allow packing an image with `DOT1OS_PROVIDER` set and no `--profile` or `settings/first.json`.",
    ),
    setting(
        "DOT1OS_OLDEST",
        "proof",
        "An image that was made before this, in seconds since 1970, cannot take the place of this one.",
    ),
    setting(
        "DOT1OS_USP_BROKER",
        "core",
        "Address of the MQTT broker: `mqtts://name:port` for TLS, or `mqtt://name:port`, which is also what `name:port` means. It is the first row of `Device.MQTT.Client.`, unless the image has rows there.",
    ),
    setting(
        "DOT1OS_USP_CONTROLLER",
        "core",
        "The endpoint ID of the first controller, unless the image has rows for them.",
    ),
    setting(
        "DOT1OS_USP_PASSWORD_FILE",
        "core",
        "A file with the password for that broker. The user name is the gateway's name.",
    ),
    setting(
        "DOT1OS_USP_AUTHORITY",
        if cfg!(feature = "voice") { "usp, proof, apps, diag, voice" } else { "usp, proof, apps, diag" },
        "For TLS: a file with the certificates of the authorities that may vouch for the broker, and no others. Without it a few public ones may.",
    ),
    setting(
        "DOT1OS_USP_CERTIFICATE",
        "usp",
        "For TLS: a file with the gateway's own certificate and its key, to show to the broker. None is shown if not set.",
    ),
    setting(
        "DOT1OS_APPS",
        "apps, broker",
        "Where app images and saved data are kept: a folder, or `ubi:` and a part of the flash. Enables `Device.SoftwareModules.` and the USP Broker when set.",
    ),
    setting(
        "DOT1OS_FLASH_CYCLES",
        "apps",
        "Rated erase cycles of the apps flash part, used to compute the shared daily flash write budget. Defaults to 100000 on UBI and 10000 on a folder.",
    ),
    setting("DOT1OS_LEDS", "led", "Folder of LED sysfs entries, for testing. Defaults to /sys/class/leds."),
    setting(
        "DOT1OS_BULKDATA_MAX_PROFILES",
        "usp",
        "Maximum number of `Device.BulkData.Profile.{i}.` instances (`-1` for unbounded). Defaults to `8`.",
    ),
    setting(
        "DOT1OS_BULKDATA_MAX_PARAMS",
        "usp",
        "Maximum total referenced and wildcard-expanded parameters across all BulkData profiles (`-1` for unbounded). Defaults to `128`.",
    ),
    setting(
        "DOT1OS_BULKDATA_MIN_INTERVAL",
        "usp",
        "Minimum `ReportingInterval` in seconds for BulkData profiles (`0` for no minimum). Defaults to `10`.",
    ),
];

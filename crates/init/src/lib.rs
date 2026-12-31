//! The first program the kernel starts.
//!
//! It mounts what every program expects, starts the core, and brings it back
//! if it dies. It also decides whether this start is any good. The hardware
//! watchdog is running from the first second, and a start that is not proven in
//! time is ended, so that the bootloader can try the other system.

mod count;
mod factory;
pub mod fetch;
mod image;
mod label;
pub mod modules;
pub mod slot;
mod upgrade;

use dot1os_sdk::{Bus, Gather, Next};
use rustix::io::Errno;
use rustix::mount::{MountFlags, mount};
use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType, bind, netlink, recv, socket_with};
use rustix::process::{WaitOptions, wait};
use rustix::system::{RebootCommand, reboot};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use upgrade::Upgrades;

pub use upgrade::defs;

const SETTINGS: &str = "/etc/dot1os.conf";
/// Made by the core once everything named in `DOT1OS_PROOF` is true.
pub const PROVEN: &str = "/run/dot1os/proven";
/// Watches the bus for the names in `DOT1OS_PROOF`. Once all of them are true it
/// tells the bootloader that this system works, and leaves a file for `init`.
///
/// If the bootloader cannot be told, the start is not good. It would be counted as
/// failed anyway, and the router should not find that out days later.
///
/// After that it looks after upgrades.
pub fn proof() -> io::Result<()> {
    let names = std::env::var("DOT1OS_PROOF").unwrap_or_default();
    let mut missing = names.split(',').filter(|name| !name.is_empty()).map(str::to_string).gather::<BTreeSet<_>>();
    let watched = names.split(',').chain(upgrade::WATCHED).collect::<Vec<_>>();
    let mut bus = Bus::<upgrade::Event>::open(upgrade::defs(), &watched, || {})?;
    let mut upgrades = None::<Upgrades>;
    let mut is_open = false;
    loop {
        let is_leaving = upgrades.as_ref().is_some_and(Upgrades::is_leaving);
        let next = bus.next(Duration::from_secs(if is_leaving { 5 } else { 3600 }))?;
        missing.retain(|name| bus.values.get(name).is_none_or(|value| value != "true"));
        if missing.is_empty() && !Path::new(PROVEN).exists() {
            if let Ok(part) = std::env::var("DOT1OS_START_COUNT")
                && !part.is_empty()
            {
                count::reset(&part)
                    .map_err(|error| io::Error::other(format!("cannot reset the count of starts: {error}")))?;
            }
            // When it was, because `init` looks only now and then.
            fs::write(PROVEN, fs::read_to_string("/proc/uptime")?)?;
        }
        if !is_open && missing.is_empty() {
            is_open = true;
            upgrades = Upgrades::open(std::env::vars().collect(), &bus.values);
            upgrades.iter().try_for_each(|upgrades| upgrades.show(&mut bus))?;
        }
        match (next, &mut upgrades) {
            (Next::Changed, Some(upgrades)) => upgrades.changed(&mut bus)?,
            (Next::Check(id, wanted), upgrades) => {
                let wrong = upgrades.as_ref().and_then(|upgrades| upgrades.check(&bus.values, &wanted));
                bus.answer(id, wrong)?;
            }
            (Next::Run(id, path, given), Some(upgrades)) => {
                if let Err(why) = upgrades.run(&mut bus, id, &path, &given) {
                    bus.ran(id, Err(why))?;
                }
            }
            (Next::Run(id, ..), None) => {
                bus.ran(id, Err("this router has no slots, or its start is not proven yet".into()))?
            }
            (Next::Own(event), Some(upgrades)) => upgrades.heard(&mut bus, event)?,
            (Next::Quiet, Some(upgrades)) => upgrades.is_late(),
            _ => {}
        }
    }
}

const PET_EVERY: Duration = Duration::from_secs(5);

/// Runs as the first program. It never returns.
pub fn run() -> ! {
    mounts();
    modules::load_all();
    if let Ok(passwd) = fs::read_to_string("/etc/passwd")
        && let Some((uid, gid)) = passwd_user(&passwd, "led")
    {
        chown_leds_in(Path::new("/sys/class/leds"), uid, gid);
    }
    let mut settings = settings(&fs::read_to_string(SETTINGS).unwrap_or_default());
    let limit = proof_limit(&settings);
    let watch_settings = settings.clone();
    thread::spawn(move || watch(limit, watch_settings));

    slot::remember(&settings);
    factory::add(&mut settings);
    // For the connections over PPPoE. The kernel itself lets only those open it who may change the network.
    let everybody = std::fs::Permissions::from_mode(0o666);
    if let Err(error) = std::fs::set_permissions("/dev/ppp", everybody)
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!("init: /dev/ppp: {error}");
    }
    // A program without rights may then use the ports that DHCP needs.
    let _ = fs::write("/proc/sys/net/ipv4/ip_unprivileged_port_start", "0");
    // Allow unprivileged ping sockets (used by sandboxed apps with ShareParentNetwork).
    let _ = fs::write("/proc/sys/net/ipv4/ping_group_range", "0 2147483647");
    let _ = fs::write("/proc/sys/kernel/hostname", "dot1os");
    let cpus = fs::read_to_string("/sys/devices/system/cpu/online").map_or(1, |s| online_cpus(&s));
    watch_rps(cpus);
    let console = settings.iter().any(|(name, value)| name == "DOT1OS_CONSOLE" && value == "yes");
    let (mut core, mut shell) = (None, None);
    loop {
        if core.is_none() {
            let program = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("/init"));
            match Command::new(program)
                .arg("core")
                .env_clear()
                .envs(settings.iter().cloned())
                // Ports, addresses and rules are ours to set. In a container they are not.
                .env("DOT1OS_MACHINE", "yes")
                .stdin(Stdio::null())
                .spawn()
            {
                Ok(child) => core = Some(child.id()),
                Err(error) => restart(&format!("cannot start the core: {error}")),
            }
        }
        if console && shell.is_none() {
            // On the serial port, which only somebody with the router open can reach.
            let started = Command::new("/bin/sh").env("PATH", "/bin").env("PS1", "dot1os# ").spawn();
            shell = started.map(|child| child.id()).ok();
        }
        // Whatever loses its parent becomes ours, and must be waited for.
        let Ok(Some((process, _))) = wait(WaitOptions::empty()) else { continue };
        let ended = Some(process.as_raw_nonzero().get().unsigned_abs());
        if ended == core {
            eprintln!("init: the core stopped, starting it again");
            core = None;
        } else if ended == shell {
            shell = None;
        } else {
            continue;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn mounts() {
    let quiet = MountFlags::NOSUID | MountFlags::NOEXEC | MountFlags::NODEV;
    for (kind, place, flags, data) in [
        ("proc", "/proc", quiet, None),
        ("sysfs", "/sys", quiet, None),
        ("devtmpfs", "/dev", MountFlags::NOSUID | MountFlags::NOEXEC, None),
        ("devpts", "/dev/pts", MountFlags::NOSUID | MountFlags::NOEXEC, None),
        ("cgroup2", "/sys/fs/cgroup", quiet, None),
        ("tmpfs", "/run", quiet, Some(c"mode=755")),
        ("tmpfs", "/tmp", quiet, None),
        ("tmpfs", "/var/lib", quiet, Some(c"mode=755")),
    ] {
        let _ = fs::create_dir_all(place);
        if let Err(error) = mount(kind, place, kind, flags, data) {
            eprintln!("init: cannot mount {place}: {error}");
        }
    }
    for place in ["/run/dot1os", "/var/lib/dot1os"] {
        let _ = fs::create_dir_all(place);
    }
    let _ = fs::create_dir_all("/run/dropbear");
    let _ = fs::set_permissions("/run/dropbear", fs::Permissions::from_mode(0o700));
    let resolv = "/run/dot1os/resolv.conf";
    if !Path::new(resolv).exists() {
        let _ = fs::write(resolv, "");
        let _ = fs::set_permissions(resolv, fs::Permissions::from_mode(0o644));
    }
    if let Ok(passwd) = fs::read_to_string("/etc/passwd")
        && let Some((uid, gid)) = passwd_user(&passwd, "network")
    {
        let _ = std::os::unix::fs::chown(resolv, Some(uid), Some(gid));
    }
}

fn passwd_user(passwd: &str, name: &str) -> Option<(u32, u32)> {
    passwd.lines().find_map(|line| {
        let mut parts = line.split(':');
        if parts.next()? == name {
            let _ = parts.next();
            Some((parts.next()?.parse::<u32>().ok()?, parts.next()?.parse::<u32>().ok()?))
        } else {
            None
        }
    })
}

fn chown_leds_in(root: &Path, uid: u32, gid: u32) {
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        for attr in [
            "brightness",
            "trigger",
            "delay_on",
            "delay_off",
            "device_name",
            "link",
            "tx",
            "rx",
            "invert",
            "multi_intensity",
        ] {
            let file = dir.join(attr);
            if file.exists() {
                let _ = std::os::unix::fs::chown(file, Some(uid), Some(gid));
            }
        }
    }
}

/// Lines of `NAME=value`. Later lines override earlier lines with the same name.
fn settings(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines().filter(|text| !text.trim_start().starts_with('#')) {
        let Some((name, value)) = line.split_once('=') else { continue };
        let (name, value) = (name.trim().to_string(), value.trim().to_string());
        if let Some(existing) = out.iter_mut().find(|(k, _)| k == &name) {
            existing.1 = value;
        } else {
            out.push((name, value));
        }
    }
    out
}

fn online_cpus(text: &str) -> usize {
    text.trim().split(',').fold(0, |n, part| match part.split_once('-') {
        Some((a, b)) => match (a.parse::<usize>(), b.parse::<usize>()) {
            (Ok(a), Ok(b)) if b >= a => n + (b - a + 1),
            _ => n,
        },
        None => n + usize::from(part.parse::<usize>().is_ok()),
    })
}

const RTMGRP_LINK: u32 = 1;

fn open_link_watcher() -> io::Result<OwnedFd> {
    let socket = socket_with(AddressFamily::NETLINK, SocketType::RAW, SocketFlags::CLOEXEC, None)?;
    bind(&socket, &netlink::SocketAddrNetlink::new(0, RTMGRP_LINK))?;
    Ok(socket)
}

/// Applies RPS on boot and on subsequent link events so dynamically created
/// interfaces (such as `wifi*`) receive the same mask as boot-time NICs.
fn watch_rps(cpus: usize) {
    if cpus <= 1 {
        return;
    }
    let watcher = open_link_watcher();
    let mut applied = BTreeSet::new();
    enable_rps_in(Path::new("/sys/class/net"), cpus, &mut applied);
    match watcher {
        Ok(socket) => {
            thread::spawn(move || {
                let mut buf = [0u8; 512];
                loop {
                    match recv(&socket, &mut buf[..], RecvFlags::empty()) {
                        Ok(_) | Err(Errno::NOBUFS | Errno::INTR) => {
                            enable_rps_in(Path::new("/sys/class/net"), cpus, &mut applied);
                        }
                        Err(error) => {
                            eprintln!("init: rps watcher stopped: {error}");
                            break;
                        }
                    }
                }
            });
        }
        Err(error) => eprintln!("init: rps watcher unavailable: {error}"),
    }
}

/// Spreads receive packet processing across secondary CPUs on multi-core
/// hardware when a physical NIC has only one receive queue. Tracks applied
/// `ifindex` values so later manual overrides are left untouched.
fn enable_rps_in(sys_net: &Path, cpus: usize, applied: &mut BTreeSet<u32>) {
    if cpus <= 1 {
        return;
    }
    let mut mask = (if cpus >= 64 { u64::MAX } else { (1u64 << cpus) - 1 }) & !1;
    let mut buf = [0u8; 16];
    let mut i = buf.len();
    while mask != 0 {
        i -= 1;
        let d = (mask & 0xf) as u8;
        buf[i] = if d < 10 { b'0' + d } else { b'a' + (d - 10) };
        mask >>= 4;
    }
    let hex = &buf[i..];
    let Ok(entries) = fs::read_dir(sys_net) else { return };
    let mut present = BTreeSet::new();
    for entry in entries.flatten() {
        let iface = entry.path();
        let ifindex = fs::read_to_string(iface.join("ifindex")).ok().and_then(|s| s.trim().parse::<u32>().ok());
        if let Some(index) = ifindex {
            present.insert(index);
            if applied.contains(&index) {
                continue;
            }
        }
        if !iface.join("device").exists() {
            continue;
        }
        let Ok(queues) = fs::read_dir(iface.join("queues")) else { continue };
        let mut single = None;
        let mut many = false;
        for queue in queues.flatten() {
            if queue.file_name().as_encoded_bytes().starts_with(b"rx-") {
                if single.is_some() {
                    many = true;
                    break;
                }
                single = Some(queue.path());
            }
        }
        if !many
            && let Some(q) = single
            && fs::write(q.join("rps_cpus"), hex).is_ok()
            && let Some(index) = ifindex
        {
            applied.insert(index);
        }
    }
    applied.retain(|id| present.contains(id));
}

/// Returns the deadline for proving a start when `DOT1OS_PROOF` is configured.
fn proof_limit(settings: &[(String, String)]) -> Option<Duration> {
    let has_proof = settings.iter().any(|(name, value)| name == "DOT1OS_PROOF" && !value.is_empty());
    if !has_proof {
        return None;
    }
    let seconds = settings
        .iter()
        .find(|(name, _)| name == "DOT1OS_PROOF_SECONDS")
        .and_then(|(_, value)| value.parse().ok())
        .unwrap_or(300);
    Some(Duration::from_secs(seconds))
}

/// Keeps the watchdog quiet while there is hope, and after that only if the
/// start was proven or no `DOT1OS_PROOF` check is configured.
fn watch(limit: Option<Duration>, settings: Vec<(String, String)>) {
    let started = Instant::now();
    let mut watchdog = OpenOptions::new().write(true).open("/dev/watchdog");
    if let Err(error) = &watchdog {
        eprintln!("init: no watchdog: {error}");
    }
    let mut proven = false;
    let mut petted = None::<Instant>;
    loop {
        if petted.is_none_or(|at| at.elapsed() >= PET_EVERY) {
            if let Ok(watchdog) = &mut watchdog {
                let _ = watchdog.write_all(b".");
            }
            petted = Some(Instant::now());
        }
        if let Some(limit) = limit {
            // It is there a moment before there is something in it.
            if !proven && let Some(up) = fs::read_to_string(PROVEN).ok().filter(|up| !up.is_empty()) {
                proven = true;
                println!(
                    "init: this start is good, {} s after the kernel started",
                    up.split(' ').next().unwrap_or_default()
                );
            }
            if !proven && started.elapsed() > limit {
                rollback_without_start_count(&settings);
                restart("this start was not proven in time");
            }
        }
        thread::sleep(if limit.is_none() || proven { PET_EVERY } else { Duration::from_millis(100) });
    }
}

/// On dual-slot routers without a bootloader start counter, flip back to the other intact slot
/// when a start fails to prove itself in time.
fn rollback_without_start_count(settings: &[(String, String)]) {
    let has_counter = settings.iter().any(|(k, v)| k == "DOT1OS_START_COUNT" && !v.is_empty());
    if has_counter {
        return;
    }
    let Some(running) = slot::running() else { return };
    let count = slot::count(settings);
    if count <= 1 {
        return;
    }
    let other = running % count + 1;
    if slot::is_whole(settings, other).is_ok() {
        eprintln!("init: rolling back to slot {other}");
        if let Err(err) = slot::choose(settings, Some(&other.to_string())) {
            eprintln!("init: rollback to slot {other} failed: {err}");
        }
    }
}

/// Restarts the router. If the kernel will not, the watchdog does, because
/// nobody pets it after this.
fn restart(why: &str) -> ! {
    eprintln!("init: restarting: {why}");
    // `proof` runs with stderr piped to `core`; on a single-CPU VM reboot can halt the
    // kernel before `core`'s reader thread forwards stderr, so flush stdout directly too.
    if std::process::id() != 1 {
        println!("init: restarting: {why}");
        let _ = io::stdout().flush();
    }
    rustix::fs::sync();
    let _ = reboot(RebootCommand::Restart);
    loop {
        thread::sleep(Duration::from_secs(60));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_lines_with_an_equals_sign() {
        let text = "# lab\nDOT1OS_OUI=02D105\n\nOTHER = a=b \nnonsense\n";
        let expected = [("DOT1OS_OUI", "02D105"), ("OTHER", "a=b")];
        assert_eq!(settings(text), expected.map(|(name, value)| (name.to_string(), value.to_string())));
    }

    #[test]
    fn passwd_user_parses_uid_and_gid() {
        let text = "root:x:0:0::/:/bin/sh\nnetwork:x:106:106::/:/bin/false\nled:x:113:113::/:/bin/false\n";
        assert_eq!(passwd_user(text, "network"), Some((106, 106)));
        assert_eq!(passwd_user(text, "led"), Some((113, 113)));
        assert_eq!(passwd_user(text, "missing"), None);
        chown_leds_in(Path::new("/nonexistent/dot1os-leds-test"), 113, 113);
    }

    #[test]
    fn settings_later_lines_override_earlier() {
        assert_eq!(settings("A=1\nB=2\nA=3\n"), vec![("A".into(), "3".into()), ("B".into(), "2".into())]);
    }

    #[test]
    fn proof_limit_requires_non_empty_proof() {
        assert_eq!(proof_limit(&[]), None);
        assert_eq!(proof_limit(&settings("DOT1OS_PROOF=\nDOT1OS_PROOF_SECONDS=60\n")), None);
        assert_eq!(proof_limit(&settings("DOT1OS_PROOF=ssh.Listening\n")), Some(Duration::from_secs(300)));
        assert_eq!(
            proof_limit(&settings("DOT1OS_PROOF=ssh.Listening\nDOT1OS_PROOF_SECONDS=60\n")),
            Some(Duration::from_secs(60))
        );
    }

    #[test]
    fn enable_rps_targets_only_single_queue_physical_nics() {
        let root = std::env::temp_dir().join(format!("dot1os-rps-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mk = |name: &str, device: bool, rx: &[&str]| {
            let dir = root.join(name);
            fs::create_dir_all(dir.join("queues")).unwrap();
            if device {
                fs::create_dir_all(dir.join("device")).unwrap();
            }
            for q in rx {
                let qdir = dir.join("queues").join(q);
                fs::create_dir_all(&qdir).unwrap();
                fs::write(qdir.join("rps_cpus"), "0").unwrap();
            }
        };
        mk("single", true, &["rx-0"]);
        mk("multi", true, &["rx-0", "rx-1"]);
        mk("virtual", false, &["rx-0"]);

        assert_eq!(online_cpus("0"), 1);
        assert_eq!(online_cpus("0-3\n"), 4);
        assert_eq!(online_cpus("0,2-3"), 3);

        enable_rps_in(&root, 1, &mut BTreeSet::new());
        assert_eq!(fs::read_to_string(root.join("single/queues/rx-0/rps_cpus")).unwrap(), "0");

        enable_rps_in(&root, 4, &mut BTreeSet::new());
        assert_eq!(fs::read_to_string(root.join("single/queues/rx-0/rps_cpus")).unwrap(), "e");
        assert_eq!(fs::read_to_string(root.join("multi/queues/rx-0/rps_cpus")).unwrap(), "0");
        assert_eq!(fs::read_to_string(root.join("multi/queues/rx-1/rps_cpus")).unwrap(), "0");
        assert_eq!(fs::read_to_string(root.join("virtual/queues/rx-0/rps_cpus")).unwrap(), "0");

        enable_rps_in(&root, 64, &mut BTreeSet::new());
        assert_eq!(fs::read_to_string(root.join("single/queues/rx-0/rps_cpus")).unwrap(), "fffffffffffffffe");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn enable_rps_applies_to_dynamic_wifi_interfaces_and_respects_overrides() {
        let root = std::env::temp_dir().join(format!("dot1os-rps-dynamic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mk = |name: &str, ifindex: u32, device: bool| {
            let dir = root.join(name);
            fs::create_dir_all(dir.join("queues/rx-0")).unwrap();
            fs::write(dir.join("ifindex"), ifindex.to_string()).unwrap();
            if device {
                fs::create_dir_all(dir.join("device")).unwrap();
            }
            fs::write(dir.join("queues/rx-0/rps_cpus"), "0").unwrap();
        };
        let mut applied = BTreeSet::new();

        mk("eth0", 2, true);
        enable_rps_in(&root, 4, &mut applied);
        assert_eq!(fs::read_to_string(root.join("eth0/queues/rx-0/rps_cpus")).unwrap(), "e");
        assert!(applied.contains(&2));

        // Simulate an operator override on an already configured interface.
        fs::write(root.join("eth0/queues/rx-0/rps_cpus"), "4").unwrap();

        mk("wifi1", 8, true);
        mk("wifi2", 9, true);
        mk("br1", 10, false);
        enable_rps_in(&root, 4, &mut applied);
        assert_eq!(fs::read_to_string(root.join("wifi1/queues/rx-0/rps_cpus")).unwrap(), "e");
        assert_eq!(fs::read_to_string(root.join("wifi2/queues/rx-0/rps_cpus")).unwrap(), "e");
        assert_eq!(fs::read_to_string(root.join("br1/queues/rx-0/rps_cpus")).unwrap(), "0");
        assert_eq!(fs::read_to_string(root.join("eth0/queues/rx-0/rps_cpus")).unwrap(), "4");

        fs::remove_dir_all(root.join("wifi1")).unwrap();
        enable_rps_in(&root, 4, &mut applied);
        assert!(!applied.contains(&8));

        mk("wifi1", 11, true);
        enable_rps_in(&root, 4, &mut applied);
        assert_eq!(fs::read_to_string(root.join("wifi1/queues/rx-0/rps_cpus")).unwrap(), "e");
        assert!(applied.contains(&11));

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn open_link_watcher_sets_cloexec() {
        let fd = open_link_watcher().unwrap();
        assert!(rustix::io::fcntl_getfd(&fd).unwrap().contains(rustix::io::FdFlags::CLOEXEC));
    }
}

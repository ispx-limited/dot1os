//! Tiny stage-1 init inside split-image kernel FITs (decision 0043).
//!
//! Reads `/etc/dot1os.verity`, locates slot 1 or 2, exposes the read-only SquashFS
//! backing device (`ubiblock` on raw NAND or a plain block device on eMMC/NVMe),
//! wraps it in `dm-verity` with `restart_on_corruption`, mounts it read-only with no
//! writable overlay, and executes `/init` from the verified root.

mod dm;

use dm::VerityParams;
use dot1os_flash::read_slot;
use dot1os_flash::ubi::Ubi;
use rustix::mount::{MountFlags, UnmountFlags, mount, unmount};
use rustix::system::{RebootCommand, reboot};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const VERITY_CONF: &str = "/etc/dot1os.verity";
const NEW_ROOT: &str = "/newroot";
const DEV_WAIT: Duration = Duration::from_secs(5);
const DEV_STEP: Duration = Duration::from_millis(20);

fn main() {
    if let Err(err) = boot() {
        fail(&err.to_string());
    }
}

fn boot() -> io::Result<()> {
    mount_early();
    if let Ok(mut wdt) = OpenOptions::new().write(true).open("/dev/watchdog") {
        let _ = wdt.write_all(b".");
    }

    let conf = parse_kv(&fs::read_to_string(VERITY_CONF)?);
    let get = |k: &str| {
        conf.get(k).cloned().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("missing {k}")))
    };
    let get_u64 = |k: &str| {
        get(k)?.parse::<u64>().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("invalid {k}")))
    };

    let cmdline = fs::read_to_string("/proc/cmdline").unwrap_or_default();
    let slot = resolve_slot(&cmdline, conf.get("SLOT_SETTING").map(String::as_str))?;
    let store = get("SYSTEM_STORE")?;
    let backing = open_backing(&store, slot)?;

    let params = VerityParams {
        data_block_size: get_u64("DATA_BLOCK_SIZE")?,
        hash_block_size: get_u64("HASH_BLOCK_SIZE")?,
        data_blocks: get_u64("DATA_BLOCKS")?,
        hash_start_block: get_u64("HASH_START_BLOCK")?,
        root_hash: get("ROOT_HASH")?,
        salt: get("SALT")?,
    };
    let verity_dev = dm::open_verity("dot1os-root", &backing, &params)?;

    fs::create_dir_all(NEW_ROOT)?;
    mount(verity_dev.as_path(), NEW_ROOT, "squashfs", MountFlags::RDONLY | MountFlags::NODEV, None::<&std::ffi::CStr>)
        .map_err(|err| io::Error::other(format!("cannot mount verified squashfs: {err}")))?;

    switch_to_root(NEW_ROOT)
}

fn mount_early() {
    let quiet = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
    for (kind, place, flags) in [
        ("proc", "/proc", quiet),
        ("sysfs", "/sys", quiet),
        ("devtmpfs", "/dev", MountFlags::NOSUID | MountFlags::NOEXEC),
    ] {
        let _ = fs::create_dir_all(place);
        let _ = mount(kind, place, kind, flags, None::<&std::ffi::CStr>);
    }
}

fn parse_kv(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

fn cmdline_slot(cmdline: &str) -> Option<u8> {
    for token in cmdline.split_whitespace() {
        if let Some(val) = token.strip_prefix("dot1os.slot=") {
            return match val {
                "1" => Some(b'1'),
                "2" => Some(b'2'),
                _ => None,
            };
        }
    }
    None
}

fn resolve_slot(cmdline: &str, slot_setting: Option<&str>) -> io::Result<u8> {
    if let Some(slot) = cmdline_slot(cmdline) {
        return Ok(slot);
    }
    if let Some(setting) = slot_setting
        && let Some((part, key)) = setting.rsplit_once(' ')
    {
        return read_slot(part, key);
    }
    Ok(b'1')
}

fn wait_for_path(path: &Path) -> io::Result<()> {
    let deadline = Instant::now() + DEV_WAIT;
    while !path.exists() {
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, format!("missing {}", path.display())));
        }
        thread::sleep(DEV_STEP);
    }
    Ok(())
}

fn parse_ubi_store(rest: &str, slot: u8) -> (&str, String) {
    match rest.split_once(':') {
        Some((mtd, vol)) => (mtd, vol.to_string()),
        None => (rest, format!("system-{}", slot as char)),
    }
}

fn find_mtd_index(proc_mtd: &str, name: &str) -> Option<u32> {
    let want = format!("\"{name}\"");
    for line in proc_mtd.lines().skip(1) {
        let Some((dev, rest)) = line.split_once(':') else { continue };
        let Some(idx) = dev.trim().strip_prefix("mtd") else { continue };
        if rest.trim_end().ends_with(&want)
            && let Ok(n) = idx.parse::<u32>()
        {
            return Some(n);
        }
    }
    None
}

fn select_mtd_name(spec: &str, slot: u8) -> io::Result<&str> {
    let mut parts = spec.split(',').map(str::trim).filter(|s| !s.is_empty());
    let first = parts.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty mtd store"))?;
    if slot == b'2'
        && let Some(second) = parts.next()
    {
        return Ok(second);
    }
    Ok(first)
}

fn open_backing(store: &str, slot: u8) -> io::Result<PathBuf> {
    if let Some(rest) = store.strip_prefix("ubi:") {
        let (mtd_name, vol_name) = parse_ubi_store(rest, slot);
        let ubi = Ubi::open_mtd(mtd_name)?;
        let (vol_id, _, _) = ubi
            .find(&vol_name)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("missing UBI volume {vol_name}")))?;
        return ubi.create_block(vol_id);
    }
    if let Some(mtd_spec) = store.strip_prefix("mtd:") {
        let mtd_name = select_mtd_name(mtd_spec, slot)?;
        let mtd_table = fs::read_to_string("/proc/mtd")?;
        let idx = find_mtd_index(&mtd_table, mtd_name)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("missing MTD partition {mtd_name}")))?;
        let path = PathBuf::from(format!("/dev/mtdblock{idx}"));
        wait_for_path(&path)?;
        return Ok(path);
    }
    if let Some(devs) = store.strip_prefix("block:") {
        let mut parts = devs.split(',').filter(|s| !s.is_empty());
        let idx = if slot == b'2' { 1 } else { 0 };
        let path_str = parts
            .nth(idx)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing block device for slot"))?;
        let path = PathBuf::from(path_str.trim());
        wait_for_path(&path)?;
        return Ok(path);
    }
    Err(io::Error::new(io::ErrorKind::InvalidInput, format!("unsupported SYSTEM_STORE: {store}")))
}

#[allow(unsafe_code)]
fn switch_to_root(new_root: &str) -> io::Result<()> {
    for mount_pt in ["/proc", "/sys", "/dev"] {
        let _ = unmount(mount_pt, UnmountFlags::DETACH);
    }
    clean_initramfs(Path::new("/"));
    std::env::set_current_dir(new_root)?;
    rustix::mount::mount_move(".", "/").map_err(|err| io::Error::other(format!("MS_MOVE failed: {err}")))?;
    let dot = CString::new(".").unwrap();
    // SAFETY: `dot` is a valid NUL-terminated string, and we run as PID 1 right after moving
    // the verified read-only SquashFS root over `/`.
    if unsafe { libc::chroot(dot.as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    std::env::set_current_dir("/")?;
    let init = CString::new("/init").unwrap();
    let argv: [*const libc::c_char; 2] = [init.as_ptr(), std::ptr::null()];
    // SAFETY: `init` and `argv` are valid NUL-terminated C strings; execv replaces PID 1.
    unsafe { libc::execv(init.as_ptr(), argv.as_ptr()) };
    Err(io::Error::last_os_error())
}

/// Frees initramfs contents (including early `/lib/firmware`) on the same device before `MS_MOVE`.
fn clean_initramfs(root: &Path) {
    let Ok(meta) = fs::metadata(root) else { return };
    clean_dir_same_dev(root, meta.dev());
}

fn clean_dir_same_dev(dir: &Path, root_dev: u64) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if meta.dev() != root_dev {
            continue;
        }
        if meta.is_dir() {
            clean_dir_same_dev(&path, root_dev);
            let _ = fs::remove_dir(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

fn fail(why: &str) -> ! {
    let _ = writeln!(io::stderr(), "stage1: {why}");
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
    fn parses_verity_config_and_cmdline_slot() {
        let conf = parse_kv("# split\nSYSTEM_STORE=ubi:system\nDATA_BLOCKS=512\nROOT_HASH=abc\n");
        assert_eq!(conf.get("SYSTEM_STORE").map(String::as_str), Some("ubi:system"));
        assert_eq!(conf.get("DATA_BLOCKS").map(String::as_str), Some("512"));
        assert_eq!(cmdline_slot("console=ttyS0 dot1os.slot=2 quiet"), Some(b'2'));
        assert_eq!(cmdline_slot("console=ttyS0 dot1os.slot=1"), Some(b'1'));
        assert_eq!(cmdline_slot("console=ttyS0 dot1os.slot=9"), None);
        assert_eq!(resolve_slot("dot1os.slot=2", None).unwrap(), b'2');
        assert_eq!(resolve_slot("", None).unwrap(), b'1');
        assert_eq!(parse_ubi_store("system", b'1'), ("system", "system-1".to_string()));
        assert_eq!(parse_ubi_store("system", b'2'), ("system", "system-2".to_string()));
        assert_eq!(parse_ubi_store("ubi:rootfs", b'1'), ("ubi", "rootfs".to_string()));
        let sample_mtd = "dev:    size   erasesize  name\nmtd0: 00040000 00020000 \"bootloader\"\nmtd4: 02400000 00020000 \"rootfs\"\n";
        assert_eq!(find_mtd_index(sample_mtd, "rootfs"), Some(4));
        assert_eq!(find_mtd_index(sample_mtd, "missing"), None);
        assert_eq!(select_mtd_name("rootfs", b'1').unwrap(), "rootfs");
        assert_eq!(select_mtd_name("rootfs", b'2').unwrap(), "rootfs");
        assert_eq!(select_mtd_name("rootfs,rootfs_alt", b'1').unwrap(), "rootfs");
        assert_eq!(select_mtd_name("rootfs,rootfs_alt", b'2').unwrap(), "rootfs_alt");
    }

    #[test]
    fn cleans_initramfs_nested_entries() {
        let dir = std::env::temp_dir().join(format!("dot1os-stage1-clean-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let fw = dir.join("lib/firmware/radio");
        fs::create_dir_all(&fw).unwrap();
        fs::write(fw.join("firmware-5.bin"), b"fw").unwrap();
        fs::write(dir.join("init"), b"bin").unwrap();
        clean_initramfs(&dir);
        assert!(dir.exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }
}

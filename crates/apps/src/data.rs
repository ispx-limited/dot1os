//! Per-app `ApplicationData` volumes and daily flash write budget (decision 0039).
//!
//! Apps write into a memory-backed `tmpfs` folder capped at `Capacity` MiB. `apps`
//! packs the folder into one POSIX ustar tar archive and saves it whole through the
//! `BlobStore`, either a few seconds after a change (within the app's daily share of
//! flash writes) or once when the app stops.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
use std::path::Path;

const BLOCK: usize = 512;
const DAY_SECS: u64 = 86_400;
const MIN_AUTO_BUDGET: u64 = 4096;
const MAX_HASH_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Fallback partition size for folder-backed stores (matches WHW03 V2 apps room ~8 MiB).
pub const DEFAULT_FOLDER_PART_BYTES: u64 = 8 * 1024 * 1024;

/// Builds a deterministic, filesystem- and UBI-safe key for one `(euid, volume_name)` pair.
pub fn data_key(euid: &str, vol_name: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' }).collect()
    };
    let raw = format!("{}-{}", clean(euid), clean(vol_name));
    if raw.len() <= 108 {
        return raw;
    }
    let digest = crate::store::sha256_hex(format!("{euid}\0{vol_name}").as_bytes());
    format!("{}-{}", &raw[..90], &digest[..16])
}

/// Validates an `ApplicationData` `AccessPath` so it cannot shadow container system mounts.
pub fn validate_access_path(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || !trimmed.starts_with('/') {
        return Err("ApplicationData AccessPath must be an absolute path".into());
    }
    let norm = dot1os_jail::safe_mount_dest(trimmed).map_err(|e| format!("invalid AccessPath: {e}"))?;
    let clean = format!("/{}", norm.to_string_lossy());
    for reserved in ["/proc", "/dev", "/tmp", "/sys", "/run/usp", "/var/run/usp"] {
        if clean == reserved || clean.starts_with(&format!("{reserved}/")) {
            return Err(format!("ApplicationData AccessPath {clean} overlaps reserved path {reserved}"));
        }
    }
    Ok(clean)
}

/// Mounts a memory-backed `tmpfs` capped at `cap_mib` MiB for one `ApplicationData` volume.
/// Returns `Ok(true)` if `tmpfs` was mounted, or `Ok(false)` when unprivileged (host tests).
pub fn mount_data_dir(dir: &Path, cap_mib: u32, uid_outside: u32) -> io::Result<bool> {
    use rustix::mount::{MountFlags, mount};
    use std::ffi::CString;

    let _ = rustix::mount::unmount(dir, rustix::mount::UnmountFlags::DETACH);
    fs::create_dir_all(dir)?;
    let bytes = u64::from(cap_mib.max(1)).saturating_mul(1024 * 1024);
    let opts = CString::new(format!("mode=0755,size={bytes},uid={uid_outside},gid={uid_outside}"))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad tmpfs options"))?;
    match mount(
        "tmpfs",
        dir,
        "tmpfs",
        MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC,
        Some(opts.as_c_str()),
    ) {
        Ok(()) => Ok(true),
        Err(err) if err == rustix::io::Errno::PERM => {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
            Ok(false)
        }
        Err(err) => Err(err.into()),
    }
}

/// Detaches (if mounted) and removes a host `ApplicationData` staging directory.
pub fn unmount_data_dir(dir: &Path, was_mounted: bool) {
    if was_mounted {
        let _ = rustix::mount::unmount(dir, rustix::mount::UnmountFlags::DETACH);
    }
    let _ = fs::remove_dir_all(dir);
}

/// Total logical size in bytes of regular files inside `dir`.
pub fn dir_usage_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = collect_entries(dir) else { return 0 };
    for (_, path) in entries {
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_file()
        {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

/// Deterministic content and metadata fingerprint of `dir`, used to detect dirty volumes.
pub fn dir_fingerprint(dir: &Path) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    let Ok(entries) = collect_entries(dir) else { return h };
    for (rel, path) in entries {
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        mix(&mut h, rel.as_bytes());
        mix(&mut h, &[0]);
        let ft = meta.file_type();
        let tag = if ft.is_dir() {
            b'd'
        } else if ft.is_symlink() {
            b'l'
        } else if ft.is_file() {
            b'f'
        } else {
            b'?'
        };
        mix(&mut h, &[tag]);
        mix(&mut h, &(meta.mode() & 0o777).to_le_bytes());
        mix(&mut h, &meta.len().to_le_bytes());
        if ft.is_symlink() {
            if let Ok(target) = fs::read_link(&path) {
                mix(&mut h, target.as_os_str().as_bytes());
            }
        } else if ft.is_file() {
            if meta.len() <= MAX_HASH_FILE_BYTES
                && let Ok(mut f) = File::open(&path)
            {
                let mut buf = [0u8; 4096];
                while let Ok(n) = f.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    mix(&mut h, &buf[..n]);
                }
            } else {
                mix(&mut h, &meta.mtime().to_le_bytes());
                mix(&mut h, &meta.mtime_nsec().to_le_bytes());
            }
        }
    }
    h
}

/// Packs `dir` into a deterministic uncompressed POSIX ustar tar archive.
/// Refuses special files (devices, FIFOs, sockets) and enforces `max_bytes`.
pub fn pack_dir(dir: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let entries = collect_entries(dir).map_err(|err| format!("cannot scan data folder: {err}"))?;
    let mut out = Vec::new();
    for (rel, path) in entries {
        let meta = fs::symlink_metadata(&path).map_err(|err| format!("cannot stat {rel}: {err}"))?;
        let ft = meta.file_type();
        let mode = meta.mode() & 0o777;
        if ft.is_dir() {
            let name = format!("{rel}/");
            append_tar_entry(&mut out, &name, b'5', mode, &[], "", max_bytes)?;
        } else if ft.is_symlink() {
            let target = fs::read_link(&path).map_err(|err| format!("cannot read link {rel}: {err}"))?;
            let link = target.to_string_lossy();
            append_tar_entry(&mut out, &rel, b'2', 0o777, &[], &link, max_bytes)?;
        } else if ft.is_file() {
            let size = usize::try_from(meta.len()).map_err(|_| format!("{rel} exceeds memory cap"))?;
            if size > max_bytes || out.len().saturating_add(size) > max_bytes {
                return Err(format!("ApplicationData archive exceeds {max_bytes} bytes"));
            }
            let mut data = Vec::with_capacity(size);
            File::open(&path)
                .map_err(|err| format!("cannot open {rel}: {err}"))?
                .take((max_bytes as u64).saturating_add(1))
                .read_to_end(&mut data)
                .map_err(|err| format!("cannot read {rel}: {err}"))?;
            append_tar_entry(&mut out, &rel, b'0', mode, &data, "", max_bytes)?;
        }
    }
    if out.len().saturating_add(BLOCK * 2) > max_bytes {
        return Err(format!("ApplicationData archive exceeds {max_bytes} bytes"));
    }
    out.resize(out.len() + BLOCK * 2, 0);
    Ok(out)
}

/// Restores a previously saved tar archive into `dir` using the safe OCI unpacker.
pub fn restore_dir(dir: &Path, archive: &[u8], max_bytes: usize, uid_outside: u32) -> Result<(), String> {
    if archive.is_empty() {
        return Ok(());
    }
    crate::unpack::unpack_layer_bytes(archive, dir, max_bytes)?;
    chown_tree(dir, uid_outside);
    Ok(())
}

fn chown_tree(dir: &Path, uid: u32) {
    let _ = chown(dir, Some(uid), Some(uid));
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&p) {
            if meta.file_type().is_dir() {
                chown_tree(&p, uid);
            } else if !meta.file_type().is_symlink() {
                let _ = chown(&p, Some(uid), Some(uid));
            }
        }
    }
}

fn collect_entries(root: &Path) -> io::Result<Vec<(String, std::path::PathBuf)>> {
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn walk(root: &Path, cur: &Path, out: &mut Vec<(String, std::path::PathBuf)>) -> io::Result<()> {
    let entries = match fs::read_dir(cur) {
        Ok(e) => e,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let rel = path.strip_prefix(root).map_err(|_| io::Error::other("path escaped data root"))?;
        let rel_str = rel.to_string_lossy().into_owned();
        let meta = fs::symlink_metadata(&path)?;
        out.push((rel_str, path.clone()));
        if meta.file_type().is_dir() {
            walk(root, &path, out)?;
        }
    }
    Ok(())
}

fn append_tar_entry(
    out: &mut Vec<u8>,
    name: &str,
    typeflag: u8,
    mode: u32,
    data: &[u8],
    linkname: &str,
    max_bytes: usize,
) -> Result<(), String> {
    if name.len() > 100 {
        let mut long_hdr = make_ustar_header("././@LongLink", b'L', 0o644, name.len() + 1, "");
        finish_checksum(&mut long_hdr);
        push_checked(out, &long_hdr, max_bytes)?;
        let mut name_bytes = name.as_bytes().to_vec();
        name_bytes.push(0);
        push_padded(out, &name_bytes, max_bytes)?;
    }
    if linkname.len() > 100 {
        let mut long_hdr = make_ustar_header("././@LongLink", b'K', 0o644, linkname.len() + 1, "");
        finish_checksum(&mut long_hdr);
        push_checked(out, &long_hdr, max_bytes)?;
        let mut link_bytes = linkname.as_bytes().to_vec();
        link_bytes.push(0);
        push_padded(out, &link_bytes, max_bytes)?;
    }
    let short_name = &name[..name.len().min(100)];
    let short_link = &linkname[..linkname.len().min(100)];
    let mut hdr = make_ustar_header(short_name, typeflag, mode, data.len(), short_link);
    finish_checksum(&mut hdr);
    push_checked(out, &hdr, max_bytes)?;
    if !data.is_empty() {
        push_padded(out, data, max_bytes)?;
    }
    Ok(())
}

fn make_ustar_header(name: &str, typeflag: u8, mode: u32, size: usize, linkname: &str) -> [u8; BLOCK] {
    let mut h = [0u8; BLOCK];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..107].copy_from_slice(format!("{mode:07o}").as_bytes());
    h[108..115].copy_from_slice(b"0000000");
    h[116..123].copy_from_slice(b"0000000");
    h[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
    h[136..147].copy_from_slice(b"00000000000");
    h[156] = typeflag;
    h[157..157 + linkname.len()].copy_from_slice(linkname.as_bytes());
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h
}

fn finish_checksum(h: &mut [u8; BLOCK]) {
    h[148..156].fill(b' ');
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    h[148..154].copy_from_slice(format!("{sum:06o}").as_bytes());
    h[154] = 0;
    h[155] = b' ';
}

fn push_checked(out: &mut Vec<u8>, bytes: &[u8], max_bytes: usize) -> Result<(), String> {
    if out.len().saturating_add(bytes.len()) > max_bytes {
        return Err(format!("ApplicationData archive exceeds {max_bytes} bytes"));
    }
    out.extend_from_slice(bytes);
    Ok(())
}

fn push_padded(out: &mut Vec<u8>, bytes: &[u8], max_bytes: usize) -> Result<(), String> {
    let rem = bytes.len() % BLOCK;
    let pad = if rem == 0 { 0 } else { BLOCK - rem };
    if out.len().saturating_add(bytes.len()).saturating_add(pad) > max_bytes {
        return Err(format!("ApplicationData archive exceeds {max_bytes} bytes"));
    }
    out.extend_from_slice(bytes);
    out.resize(out.len() + pad, 0);
    Ok(())
}

/// Computes the total daily flash write budget shared by all apps.
/// If `override_kib > 0`, uses that value directly; otherwise spreads
/// `(part_bytes * erase_cycles) / (life_years * 365 * 2)` (2x write amplification factor).
pub fn daily_budget_bytes(part_bytes: u64, erase_cycles: u32, life_years: u32, override_kib: u32) -> u64 {
    if override_kib > 0 {
        return u64::from(override_kib).saturating_mul(1024);
    }
    if part_bytes == 0 || erase_cycles == 0 {
        return MIN_AUTO_BUDGET;
    }
    let denom = u128::from(life_years.max(1)) * 365 * 2;
    let bytes = (u128::from(part_bytes) * u128::from(erase_cycles)) / denom;
    (bytes as u64).max(MIN_AUTO_BUDGET)
}

/// Equal share of the daily budget for each installed app.
pub fn per_app_share_bytes(daily_budget: u64, installed_apps: usize) -> u64 {
    daily_budget / (installed_apps.max(1) as u64)
}

/// Tracks per-app daily flash writes (both `ApplicationData` saves and app commits).
#[derive(Debug, Default)]
pub struct FlashBudget {
    day: u64,
    written_by_app: BTreeMap<String, u64>,
    exceeded: BTreeSet<String>,
}

impl FlashBudget {
    pub fn current_day() -> u64 {
        dot1os_clock::read().as_secs() / DAY_SECS
    }

    /// Resets counters when the UTC day rolls over. Returns true if reset occurred.
    pub fn roll_day_if_needed(&mut self, now_day: u64) -> bool {
        if self.day == 0 {
            self.day = now_day;
            return false;
        }
        if now_day > self.day {
            self.day = now_day;
            self.written_by_app.clear();
            self.exceeded.clear();
            return true;
        }
        false
    }

    pub fn written(&self, euid: &str) -> u64 {
        self.written_by_app.get(euid).copied().unwrap_or(0)
    }

    pub fn is_exceeded(&self, euid: &str) -> bool {
        self.exceeded.contains(euid)
    }

    pub fn mark_exceeded(&mut self, euid: &str) {
        self.exceeded.insert(euid.to_string());
    }

    pub fn total_written_today(&self) -> u64 {
        self.written_by_app.values().copied().fold(0u64, u64::saturating_add)
    }

    /// Returns true if a periodic save of `size` bytes fits inside `share`.
    pub fn can_save_periodic(&self, euid: &str, size: u64, share: u64) -> bool {
        !self.exceeded.contains(euid) && self.written(euid).saturating_add(size) <= share
    }

    /// Records `bytes` written for `euid`. Returns true if the app has now exceeded `share`.
    pub fn record_write(&mut self, euid: &str, bytes: u64, share: u64) -> bool {
        let entry = self.written_by_app.entry(euid.to_string()).or_insert(0);
        *entry = entry.saturating_add(bytes);
        if *entry >= share {
            self.exceeded.insert(euid.to_string());
            true
        } else {
            self.exceeded.contains(euid)
        }
    }

    /// Forgets tracking for an uninstalled app.
    pub fn remove_app(&mut self, euid: &str) {
        self.written_by_app.remove(euid);
        self.exceeded.remove(euid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dot1os-data-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn tar_pack_and_restore_round_trip() {
        let src = tmp_dir("src");
        let dst = tmp_dir("dst");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("state.txt"), b"hello-state").unwrap();
        fs::write(src.join("sub/nested.dat"), b"123456").unwrap();

        let tar = pack_dir(&src, 1024 * 1024).unwrap();
        restore_dir(&dst, &tar, 1024 * 1024, 65534).unwrap();

        assert_eq!(fs::read(dst.join("state.txt")).unwrap(), b"hello-state");
        assert_eq!(fs::read(dst.join("sub/nested.dat")).unwrap(), b"123456");
        assert_eq!(dir_usage_bytes(&dst), 17);

        let before = dir_fingerprint(&dst);
        fs::write(dst.join("state.txt"), b"hello-stat2").unwrap();
        assert_ne!(before, dir_fingerprint(&dst), "same-size overwrite must change fingerprint");

        assert!(pack_dir(&src, 100).unwrap_err().contains("exceeds"));
        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst);
    }

    #[test]
    fn validates_access_paths() {
        assert_eq!(validate_access_path("/data").unwrap(), "/data");
        assert_eq!(validate_access_path("/var/lib/app").unwrap(), "/var/lib/app");
        assert!(validate_access_path("relative").is_err());
        assert!(validate_access_path("/../escape").is_err());
        assert!(validate_access_path("/proc/self").is_err());
        assert!(validate_access_path("/var/run/usp").is_err());
        assert!(validate_access_path("/run/usp/sock").is_err());
    }

    #[test]
    fn flash_budget_auto_override_share_and_rollover() {
        // 8 MiB * 100,000 cycles / (10 * 365 * 2) = 114,912,876 bytes/day (~112 MiB/day).
        let auto = daily_budget_bytes(8 * 1024 * 1024, 100_000, 10, 0);
        assert!(auto > 100_000_000 && auto < 120_000_000, "got {auto}");
        assert_eq!(daily_budget_bytes(8 * 1024 * 1024, 100_000, 10, 4), 4096);
        assert_eq!(per_app_share_bytes(4096, 2), 2048);

        let mut b = FlashBudget::default();
        b.roll_day_if_needed(100);
        assert!(b.can_save_periodic("a", 1500, 2048));
        assert!(!b.record_write("a", 1500, 2048));
        assert!(!b.can_save_periodic("a", 1000, 2048));
        assert!(b.record_write("a", 600, 2048));
        assert!(b.is_exceeded("a"));
        assert!(!b.is_exceeded("b"));
        assert_eq!(b.total_written_today(), 2100);

        assert!(b.roll_day_if_needed(101));
        assert!(!b.is_exceeded("a"));
        assert_eq!(b.written("a"), 0);
    }
}

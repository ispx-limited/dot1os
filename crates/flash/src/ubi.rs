//! Whole named blobs stored as Linux UBI volumes on raw NAND flash (decision 0039).
//!
//! Writes go into a staging volume (`~<name>`) via `UBI_IOCVOLUP`, are synced, and
//! then replace `<name>` with a single atomic `UBI_IOCRNVOL`. A power cut at any
//! moment leaves the previous volume intact and any interrupted `~` or `!` staging
//! volume is removed on the next start.

use rustix::ioctl::{Ioctl, IoctlOutput, Opcode, Setter, ioctl, opcode};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::raw::c_void;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const UBI_DEV_NUM_AUTO: i32 = -1;
const UBI_VOL_NUM_AUTO: i32 = -1;
/// Static volumes preserve exact `data_bytes` and carry per-LEB CRC-32 checks in the kernel.
const UBI_STATIC_VOLUME: i8 = 4;
const UBI_MAX_VOLUME_NAME: usize = 127;
const UBI_MAX_RNVOL: usize = 32;
/// Reserves room for the 1-byte `~` or `!` staging prefix plus NUL terminator.
pub const MAX_NAME_LEN: usize = UBI_MAX_VOLUME_NAME - 1;

const UBI_IOCATT_OP: Opcode = opcode::write::<UbiAttachReq>(b'o', 64);
const UBI_IOCMKVOL_OP: Opcode = opcode::write::<UbiMkvolReq>(b'o', 0);
const UBI_IOCRMVOL_OP: Opcode = opcode::write::<i32>(b'o', 1);
const UBI_IOCRNVOL_OP: Opcode = opcode::write::<UbiRnvolReq>(b'o', 3);
const UBI_IOCVOLUP_OP: Opcode = opcode::write::<i64>(b'O', 0);
const UBI_IOCVOLCRBLK_OP: Opcode = opcode::write::<UbiBlkcreateReq>(b'O', 7);

const WAIT_DEV_LIMIT: Duration = Duration::from_secs(2);
const WAIT_DEV_STEP: Duration = Duration::from_millis(20);

/// `struct ubi_attach_req` from `<mtd/ubi-user.h>`.
#[repr(C)]
struct UbiAttachReq {
    ubi_num: i32,
    mtd_num: i32,
    vid_hdr_offset: i32,
    max_beb_per1024: i16,
    disable_fm: i8,
    need_resv_pool: i8,
    padding: [i8; 8],
}

/// `struct ubi_mkvol_req` from `<mtd/ubi-user.h>`.
#[repr(C, packed)]
struct UbiMkvolReq {
    vol_id: i32,
    alignment: i32,
    bytes: i64,
    vol_type: i8,
    flags: u8,
    name_len: i16,
    padding2: [i8; 4],
    name: [u8; UBI_MAX_VOLUME_NAME + 1],
}

/// Entry of `struct ubi_rnvol_req.ents` from `<mtd/ubi-user.h>`.
#[repr(C, packed)]
#[derive(Copy, Clone)]
struct UbiRnvolEnt {
    vol_id: i32,
    name_len: i16,
    padding2: [i8; 2],
    name: [u8; UBI_MAX_VOLUME_NAME + 1],
}

/// `struct ubi_rnvol_req` from `<mtd/ubi-user.h>`.
#[repr(C, packed)]
struct UbiRnvolReq {
    count: i32,
    padding1: [i8; 12],
    ents: [UbiRnvolEnt; UBI_MAX_RNVOL],
}

/// `struct ubi_blkcreate_req` from `<mtd/ubi-user.h>`.
#[repr(C)]
struct UbiBlkcreateReq {
    padding: [i8; 128],
}

struct AttachIoctl(UbiAttachReq);

// SAFETY: `UBI_IOCATT_OP` matches `_IOW('o', 64, struct ubi_attach_req)`, `UbiAttachReq`
// has the exact C layout, and the kernel returns the assigned UBI device number as the
// ioctl return value without writing past the struct.
#[allow(unsafe_code)]
unsafe impl Ioctl for AttachIoctl {
    type Output = i32;
    const IS_MUTATING: bool = false;

    fn opcode(&self) -> Opcode {
        UBI_IOCATT_OP
    }

    fn as_ptr(&mut self) -> *mut c_void {
        (&mut self.0 as *mut UbiAttachReq).cast()
    }

    unsafe fn output_from_ptr(out: IoctlOutput, _extract_output: *mut c_void) -> rustix::io::Result<i32> {
        Ok(out)
    }
}

struct MkVolIoctl(UbiMkvolReq);

// SAFETY: `UBI_IOCMKVOL_OP` matches `_IOW('o', 0, struct ubi_mkvol_req)`, `UbiMkvolReq`
// has the exact packed C layout, and the kernel writes the assigned `vol_id` back into
// the first 4 bytes of `req` on success.
#[allow(unsafe_code)]
unsafe impl Ioctl for MkVolIoctl {
    type Output = i32;
    const IS_MUTATING: bool = true;

    fn opcode(&self) -> Opcode {
        UBI_IOCMKVOL_OP
    }

    fn as_ptr(&mut self) -> *mut c_void {
        (&mut self.0 as *mut UbiMkvolReq).cast()
    }

    unsafe fn output_from_ptr(_out: IoctlOutput, extract_output: *mut c_void) -> rustix::io::Result<i32> {
        // SAFETY: `extract_output` points to `self.0` (`UbiMkvolReq`), whose `vol_id` is initialized.
        let req = unsafe { &*(extract_output.cast::<UbiMkvolReq>()) };
        Ok(req.vol_id)
    }
}

/// Space and wear counters reported by sysfs for an attached UBI device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UbiStats {
    pub leb_size: u64,
    pub total_bytes: u64,
    pub avail_bytes: u64,
    pub max_ec: u32,
    pub bad_blocks: u32,
}

/// An attached Linux UBI device (for example `/dev/ubi0`).
pub struct Ubi {
    ubi_num: i32,
    sysfs: PathBuf,
    dev: File,
}

impl Ubi {
    /// Opens the UBI device attached to the MTD partition named `part_name`, attaching it first if needed.
    pub fn open_mtd(part_name: &str) -> io::Result<Ubi> {
        let mtd_num = find_mtd_num(part_name)?;
        let ubi_num = match find_attached_ubi(mtd_num)? {
            Some(n) => n,
            None => attach_mtd(mtd_num)?,
        };
        let dev_path = PathBuf::from(format!("/dev/ubi{ubi_num}"));
        wait_for_path(&dev_path)?;
        let dev = OpenOptions::new().read(true).write(true).open(&dev_path)?;
        let sysfs = PathBuf::from(format!("/sys/class/ubi/ubi{ubi_num}"));
        Ok(Ubi { ubi_num, sysfs, dev })
    }

    /// Opens the UBI device on `part_name`, erasing stale non-UBI contents once if attach fails.
    pub fn open_or_format_mtd(part_name: &str) -> io::Result<Ubi> {
        match Ubi::open_mtd(part_name) {
            Ok(ubi) => Ok(ubi),
            Err(err) => {
                let mtd_num = find_mtd_num(part_name)?;
                if find_attached_ubi(mtd_num)?.is_some() {
                    return Err(err);
                }
                let part = crate::Part::open(part_name)?;
                part.erase_all()?;
                Ubi::open_mtd(part_name)
            }
        }
    }

    /// Returns the numeric UBI device index (`N` in `/dev/ubiN`).
    pub fn device_number(&self) -> i32 {
        self.ubi_num
    }

    /// Reads total/available space, max erase counter, and bad block count from sysfs.
    pub fn stats(&self) -> io::Result<UbiStats> {
        let eb_size = read_u64(&self.sysfs, "eraseblock_size")?;
        let total_eb = read_u64(&self.sysfs, "total_eraseblocks")?;
        let avail_eb = read_u64(&self.sysfs, "avail_eraseblocks")?;
        let max_ec = read_u64(&self.sysfs, "max_ec").unwrap_or(0) as u32;
        let bad_blocks = read_u64(&self.sysfs, "bad_peb_count").unwrap_or(0) as u32;
        Ok(UbiStats {
            leb_size: eb_size,
            total_bytes: total_eb.saturating_mul(eb_size),
            avail_bytes: avail_eb.saturating_mul(eb_size),
            max_ec,
            bad_blocks,
        })
    }

    /// Lists all volumes as `(vol_id, name, data_bytes, corrupted)`.
    pub fn list_all(&self) -> io::Result<Vec<(i32, String, u64, bool)>> {
        let prefix = format!("ubi{}_", self.ubi_num);
        let mut out = Vec::new();
        for entry in fs::read_dir("/sys/class/ubi")? {
            let entry = entry?;
            let fname = entry.file_name();
            let Some(name_str) = fname.to_str() else { continue };
            let Some(id_str) = name_str.strip_prefix(&prefix) else { continue };
            let Ok(vol_id) = id_str.parse::<i32>() else { continue };
            let path = entry.path();
            let Ok(vol_name) = read_trimmed(&path, "name") else { continue };
            let data_bytes = read_u64(&path, "data_bytes").unwrap_or(0);
            let corrupted = read_trimmed(&path, "corrupted").is_ok_and(|v| v == "1");
            out.push((vol_id, vol_name, data_bytes, corrupted));
        }
        Ok(out)
    }

    /// Lists intact (non-corrupted) volumes as `(vol_id, name, data_bytes)`.
    pub fn list(&self) -> io::Result<Vec<(i32, String, u64)>> {
        Ok(self.list_all()?.into_iter().filter(|(_, _, _, c)| !c).map(|(id, n, b, _)| (id, n, b)).collect())
    }

    /// Looks up a volume by exact name, returning `(vol_id, data_bytes, corrupted)`.
    pub fn find(&self, name: &str) -> io::Result<Option<(i32, u64, bool)>> {
        Ok(self.list_all()?.into_iter().find(|(_, n, _, _)| n == name).map(|(id, _, b, c)| (id, b, c)))
    }

    /// Reads the entire contents of `name` if it exists and is not corrupted.
    pub fn read_volume(&self, name: &str, max_bytes: usize) -> io::Result<Option<Vec<u8>>> {
        let Some((vol_id, data_bytes, corrupted)) = self.find(name)? else { return Ok(None) };
        if corrupted {
            return Ok(None);
        }
        let len = usize::try_from(data_bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "volume size overflows"))?;
        if len > max_bytes {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("volume {name} exceeds {max_bytes} bytes")));
        }
        let mut vol = OpenOptions::new().read(true).open(self.vol_dev_path(vol_id))?;
        let mut buf = vec![0u8; len];
        vol.read_exact(&mut buf)?;
        Ok(Some(buf))
    }

    /// Replaces `name` atomically via a staging volume and a single `UBI_IOCRNVOL`.
    pub fn write_atomic(&self, name: &str, data: &[u8]) -> io::Result<()> {
        validate_name(name)?;
        let staging = format!("~{name}");
        let old_tmp = format!("!{name}");
        let _ = self.remove(&staging);
        let _ = self.remove(&old_tmp);

        let vol_bytes = data.len().max(1) as i64;
        let new_id = self.create_volume(&staging, vol_bytes)?;
        let write_res = self.update_volume(new_id, data);
        if let Err(err) = write_res {
            let _ = self.remove_id(new_id);
            return Err(err);
        }

        let existing = self.find(name)?.map(|(id, _, _)| id);
        let rename_res = match existing {
            Some(old_id) => self.rename_volumes(&[(old_id, old_tmp.as_str()), (new_id, name)]),
            None => self.rename_volumes(&[(new_id, name)]),
        };
        if let Err(err) = rename_res {
            let _ = self.remove_id(new_id);
            return Err(err);
        }
        if let Some(old_id) = existing {
            let _ = self.remove_id(old_id);
        }
        Ok(())
    }

    /// Deletes the volume named `name` if present.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        if let Some((vol_id, _, _)) = self.find(name)? {
            self.remove_id(vol_id)?;
        }
        Ok(())
    }

    /// Writes `data` into a static staging volume (`~<name>`) and verifies full readback equality.
    pub fn stage_volume(&self, staging_name: &str, data: &[u8]) -> io::Result<()> {
        if staging_name.is_empty() || staging_name.len() > UBI_MAX_VOLUME_NAME || staging_name.contains('\0') {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid staging volume name"));
        }
        if let Some((old_id, _, _)) = self.find(staging_name)? {
            self.remove_id(old_id)?;
        }
        let vol_bytes = data.len().max(1) as i64;
        let vol_id = self.create_volume(staging_name, vol_bytes)?;
        let res = (|| -> io::Result<()> {
            self.update_volume(vol_id, data)?;
            let back = self
                .read_volume(staging_name, data.len())?
                .ok_or_else(|| io::Error::other(format!("staged volume {staging_name} missing or corrupted")))?;
            if back != data {
                return Err(io::Error::other(format!("staged volume {staging_name} readback mismatch")));
            }
            Ok(())
        })();
        if let Err(err) = res {
            let _ = self.remove_id(vol_id);
            return Err(err);
        }
        Ok(())
    }

    /// Atomically swaps two staged volumes into their live names in a single `UBI_IOCRNVOL`.
    /// Existing live volumes are renamed to `!<live>` so mounted `ubiblock` users remain valid
    /// until the next reboot, when `clean_retired()` removes them.
    pub fn swap_pair(&self, first: (&str, &str), second: (&str, &str)) -> io::Result<()> {
        let mut pairs = Vec::with_capacity(4);
        let mut retired = Vec::with_capacity(2);
        for (staged, live) in [first, second] {
            validate_name(live)?;
            let (staged_id, _, corrupted) =
                self.find(staged)?.ok_or_else(|| io::Error::other(format!("missing staged volume {staged}")))?;
            if corrupted {
                return Err(io::Error::other(format!("staged volume {staged} is corrupted")));
            }
            if let Some((live_id, _, _)) = self.find(live)? {
                let tmp = format!("!{live}");
                retired.push((live_id, tmp));
            }
            pairs.push((staged_id, live));
        }
        let mut req_pairs: Vec<(i32, &str)> = Vec::with_capacity(retired.len() + pairs.len());
        for (id, name) in &retired {
            req_pairs.push((*id, name.as_str()));
        }
        req_pairs.extend_from_slice(&pairs);
        self.rename_volumes(&req_pairs)
    }

    /// Removes retired (`!*`) volumes left by a completed swap, keeping staged (`~*`) volumes.
    pub fn clean_retired(&self) -> io::Result<()> {
        for (vol_id, name, _, _) in self.list_all()? {
            if name.starts_with('!') {
                let _ = self.remove_id(vol_id);
            }
        }
        Ok(())
    }

    /// Removes staging (`~*`) and retired (`!*`) volumes left by interrupted writes.
    pub fn clean_temps(&self) -> io::Result<()> {
        for (vol_id, name, _, _) in self.list_all()? {
            if name.starts_with('~') || name.starts_with('!') {
                let _ = self.remove_id(vol_id);
            }
        }
        Ok(())
    }

    /// Removes staging (`~<prefix>*`) and retired (`!<prefix>*`) volumes matching one of `prefixes`.
    pub fn clean_temps_matching(&self, prefixes: &[&str]) -> io::Result<()> {
        for (vol_id, name, _, _) in self.list_all()? {
            if is_temp_for_prefixes(&name, prefixes) {
                let _ = self.remove_id(vol_id);
            }
        }
        Ok(())
    }

    /// Creates a read-only `ubiblock` device for `vol_id` (or reuses it if already present)
    /// and returns `/dev/ubiblock{ubi_num}_{vol_id}`.
    #[allow(unsafe_code)]
    pub fn create_block(&self, vol_id: i32) -> io::Result<PathBuf> {
        let blk = PathBuf::from(format!("/dev/ubiblock{}_{vol_id}", self.ubi_num));
        if blk.exists() {
            return Ok(blk);
        }
        let vol = OpenOptions::new().read(true).open(self.vol_dev_path(vol_id))?;
        let req = UbiBlkcreateReq { padding: [0; 128] };
        // SAFETY: `UBI_IOCVOLCRBLK_OP` matches `_IOW('O', 7, struct ubi_blkcreate_req)` and
        // reads one 128-byte zeroed struct without writing back.
        match unsafe { ioctl(&vol, Setter::<UBI_IOCVOLCRBLK_OP, UbiBlkcreateReq>::new(req)) } {
            Ok(()) => {}
            Err(err) if err == rustix::io::Errno::EXIST => {}
            Err(err) => return Err(err.into()),
        }
        wait_for_path(&blk)?;
        Ok(blk)
    }

    fn vol_dev_path(&self, vol_id: i32) -> PathBuf {
        PathBuf::from(format!("/dev/ubi{}_{vol_id}", self.ubi_num))
    }

    #[allow(unsafe_code)]
    fn create_volume(&self, name: &str, bytes: i64) -> io::Result<i32> {
        let mut req = UbiMkvolReq {
            vol_id: UBI_VOL_NUM_AUTO,
            alignment: 1,
            bytes,
            vol_type: UBI_STATIC_VOLUME,
            flags: 0,
            name_len: name.len() as i16,
            padding2: [0; 4],
            name: [0; UBI_MAX_VOLUME_NAME + 1],
        };
        req.name[..name.len()].copy_from_slice(name.as_bytes());
        // SAFETY: `MkVolIoctl` wraps `UbiMkvolReq` with exact UAPI layout and returns the kernel-assigned `vol_id`.
        let vol_id = unsafe { ioctl(&self.dev, MkVolIoctl(req))? };
        wait_for_path(&self.vol_dev_path(vol_id))?;
        Ok(vol_id)
    }

    #[allow(unsafe_code)]
    fn update_volume(&self, vol_id: i32, data: &[u8]) -> io::Result<()> {
        let mut vol = OpenOptions::new().write(true).open(self.vol_dev_path(vol_id))?;
        let total = data.len() as i64;
        // SAFETY: `UBI_IOCVOLUP_OP` matches `_IOW('O', 0, __s64)` and reads one `i64` byte count.
        unsafe { ioctl(&vol, Setter::<UBI_IOCVOLUP_OP, i64>::new(total))? };
        if !data.is_empty() {
            vol.write_all(data)?;
        }
        vol.sync_all()?;
        Ok(())
    }

    #[allow(unsafe_code)]
    fn rename_volumes(&self, pairs: &[(i32, &str)]) -> io::Result<()> {
        if pairs.is_empty() || pairs.len() > UBI_MAX_RNVOL {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid rename count"));
        }
        let empty = UbiRnvolEnt { vol_id: 0, name_len: 0, padding2: [0; 2], name: [0; UBI_MAX_VOLUME_NAME + 1] };
        let mut req = UbiRnvolReq { count: pairs.len() as i32, padding1: [0; 12], ents: [empty; UBI_MAX_RNVOL] };
        for (idx, &(vol_id, name)) in pairs.iter().enumerate() {
            if name.len() > UBI_MAX_VOLUME_NAME {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "volume name too long"));
            }
            let mut ent = empty;
            ent.vol_id = vol_id;
            ent.name_len = name.len() as i16;
            ent.name[..name.len()].copy_from_slice(name.as_bytes());
            req.ents[idx] = ent;
        }
        // SAFETY: `UBI_IOCRNVOL_OP` matches `_IOW('o', 3, struct ubi_rnvol_req)` and reads `req` without writing back.
        unsafe { ioctl(&self.dev, Setter::<UBI_IOCRNVOL_OP, UbiRnvolReq>::new(req))? };
        Ok(())
    }

    #[allow(unsafe_code)]
    fn remove_id(&self, vol_id: i32) -> io::Result<()> {
        // SAFETY: `UBI_IOCRMVOL_OP` matches `_IOW('o', 1, __s32)` and reads one `i32` volume id.
        unsafe { ioctl(&self.dev, Setter::<UBI_IOCRMVOL_OP, i32>::new(vol_id))? };
        Ok(())
    }
}

fn is_temp_for_prefixes(name: &str, prefixes: &[&str]) -> bool {
    let Some(rest) = name.strip_prefix('~').or_else(|| name.strip_prefix('!')) else {
        return false;
    };
    prefixes.iter().any(|p| rest.starts_with(p))
}

fn validate_name(name: &str) -> io::Result<()> {
    if name.is_empty() || name.len() > MAX_NAME_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid UBI volume name length"));
    }
    if name.starts_with('~') || name.starts_with('!') || name.contains('\0') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "reserved or invalid UBI volume name"));
    }
    Ok(())
}

fn find_mtd_num(part_name: &str) -> io::Result<i32> {
    let mut found = None;
    for entry in fs::read_dir("/sys/class/mtd")? {
        let folder = entry?.path();
        let dev = folder.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        if dev.ends_with("ro") {
            continue;
        }
        let Some(num_str) = dev.strip_prefix("mtd") else { continue };
        let Ok(num) = num_str.parse::<i32>() else { continue };
        if read_trimmed(&folder, "name").is_ok_and(|n| n == part_name) && found.replace(num).is_some() {
            return Err(io::Error::other(format!("two parts of the flash are called {part_name}")));
        }
    }
    found.ok_or_else(|| io::Error::other(format!("no part of the flash is called {part_name}")))
}

fn find_attached_ubi(mtd_num: i32) -> io::Result<Option<i32>> {
    let entries = match fs::read_dir("/sys/class/ubi") {
        Ok(e) => e,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    for entry in entries {
        let folder = entry?.path();
        let dev = folder.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let Some(num_str) = dev.strip_prefix("ubi") else { continue };
        if num_str.contains('_') {
            continue;
        }
        let Ok(ubi_num) = num_str.parse::<i32>() else { continue };
        if read_u64(&folder, "mtd_num").is_ok_and(|m| m as i32 == mtd_num) {
            return Ok(Some(ubi_num));
        }
    }
    Ok(None)
}

#[allow(unsafe_code)]
fn attach_mtd(mtd_num: i32) -> io::Result<i32> {
    let ctrl = OpenOptions::new().read(true).write(true).open("/dev/ubi_ctrl")?;
    let req = UbiAttachReq {
        ubi_num: UBI_DEV_NUM_AUTO,
        mtd_num,
        vid_hdr_offset: 0,
        max_beb_per1024: 0,
        disable_fm: 0,
        need_resv_pool: 0,
        padding: [0; 8],
    };
    // SAFETY: `AttachIoctl` wraps `UbiAttachReq` matching `<mtd/ubi-user.h>`.
    unsafe { ioctl(&ctrl, AttachIoctl(req))? };
    // Resolve the exact `ubiN` bound to `mtd_num` from sysfs rather than relying on the ioctl return word.
    find_attached_ubi(mtd_num)?
        .ok_or_else(|| io::Error::other(format!("UBI attached mtd{mtd_num}, but no /sys/class/ubi entry appeared")))
}

fn wait_for_path(path: &Path) -> io::Result<()> {
    let deadline = Instant::now() + WAIT_DEV_LIMIT;
    while !path.exists() {
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, format!("timed out waiting for {}", path.display())));
        }
        thread::sleep(WAIT_DEV_STEP);
    }
    Ok(())
}

fn read_trimmed(folder: &Path, file: &str) -> io::Result<String> {
    Ok(fs::read_to_string(folder.join(file))?.trim().to_string())
}

fn read_u64(folder: &Path, file: &str) -> io::Result<u64> {
    read_trimmed(folder, file)?.parse().map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn uapi_struct_sizes_match_linux_headers() {
        assert_eq!(size_of::<UbiAttachReq>(), 24);
        assert_eq!(size_of::<UbiMkvolReq>(), 152);
        assert_eq!(size_of::<UbiRnvolEnt>(), 136);
        assert_eq!(size_of::<UbiRnvolReq>(), 4368);
        assert_eq!(size_of::<UbiBlkcreateReq>(), 128);
    }

    #[test]
    fn validates_volume_names() {
        assert!(validate_name("b-abc").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name("~tmp").is_err());
        assert!(validate_name("!old").is_err());
        assert!(validate_name("a\0b").is_err());
        assert!(validate_name(&"x".repeat(MAX_NAME_LEN)).is_ok());
        assert!(validate_name(&"x".repeat(MAX_NAME_LEN + 1)).is_err());
    }

    #[test]
    fn matches_temp_volumes_by_prefix() {
        let prefixes = ["b-", "d-"];
        assert!(is_temp_for_prefixes("~b-abc", &prefixes));
        assert!(is_temp_for_prefixes("!d-eu1", &prefixes));
        assert!(!is_temp_for_prefixes("~kernel", &prefixes));
        assert!(!is_temp_for_prefixes("~rootfs", &prefixes));
        assert!(!is_temp_for_prefixes("!config", &prefixes));
        assert!(!is_temp_for_prefixes("b-abc", &prefixes));
    }
}

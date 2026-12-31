//! Which of its two systems the bootloader starts next.
//!
//! The bootloader keeps its settings in a part of the flash: a checksum, then
//! `name=value` texts that end with a zero byte. One of them is the slot. Changing
//! it is a change of one digit and of the checksum.

use dot1os_flash::{Part, checksum, decode_eb_flag, parse_eb_spec, read_slot};
use openssl::hash::{MessageDigest, hash};
use std::io;
use std::path::Path;

const CHECKSUM: usize = 4;
/// Maximum size of a single-slot upgrade bundle fetched into RAM before staging.
const SINGLE_SLOT_ROOM: usize = 40 * 1024 * 1024;

/// Which slot this system came from. Kept from the start, because the setting can be
/// changed after it.
const STARTED: &str = "/run/dot1os/slot";

/// `dot1os slot` says which slot is next, `dot1os slot 2` changes it, and `dot1os slot
/// write FILE` puts a new image in the slot that this system did not come from.
pub fn run() -> io::Result<()> {
    let args = std::env::args().skip(2).collect::<Vec<_>>();
    run_args(&args)
}

/// Runs slot selection or slot flashing with explicit arguments (`[1|2|write FILE]`).
pub fn run_args(args: &[String]) -> io::Result<()> {
    let settings = crate::settings(&std::fs::read_to_string(crate::SETTINGS)?);
    match args {
        [cmd, file] if cmd == "write" => write(&settings, Path::new(file)),
        [] => choose(&settings, None),
        [slot] => choose(&settings, Some(slot.as_str())),
        _ => Err(io::Error::other("say nothing, 1, 2, or write FILE")),
    }
}

/// Keeps which slot the bootloader used. For the first program, before anything else.
pub fn remember(settings: &[(String, String)]) {
    // Most machines have no slots, and that is no fault. The bootloader checked its settings
    // a moment ago, so look only at the relevant setting or eraseblock byte.
    let started = || {
        let place = settings.iter().find(|(name, _)| name == "DOT1OS_SLOT_SETTING").map(|(_, value)| value.as_str())?;
        let (part, name) = place.rsplit_once(' ')?;
        read_slot(part, name).ok()
    };
    if let Some(slot) = started() {
        let _ = std::fs::write(STARTED, [slot]);
    }
}

fn place_name(settings: &[(String, String)]) -> io::Result<(&str, &str)> {
    let place = settings.iter().find(|(name, _)| name == "DOT1OS_SLOT_SETTING").map(|(_, value)| value.as_str());
    place.and_then(|place| place.rsplit_once(' ')).ok_or_else(|| io::Error::other("this router has no slots"))
}

fn place(settings: &[(String, String)]) -> io::Result<(Part, &str)> {
    let (part, name) = place_name(settings)?;
    Ok((Part::open(part)?, name))
}

fn read(settings: &[(String, String)]) -> io::Result<(Part, Vec<u8>, usize)> {
    let (part, name) = place(settings)?;
    let mut bytes = vec![0; part.size as usize];
    part.read(0, &mut bytes)?;
    let at = find(&bytes, name)?;
    Ok((part, bytes, at))
}

pub fn choose(settings: &[(String, String)], slot: Option<&str>) -> io::Result<()> {
    let (part_name, name) = place_name(settings)?;
    if let Some((eb_idx, byte_off)) = parse_eb_spec(name) {
        let part = Part::open(part_name)?;
        let selected = choose_eb(&part, eb_idx, byte_off, slot)?;
        println!("the next start is from slot {}", selected as char);
        return Ok(());
    }
    let (part, mut bytes, at) = read(settings)?;
    if let Some(slot) = slot {
        let slot = match slot {
            "1" => b'1',
            "2" => b'2',
            _ => return Err(io::Error::other("a slot is 1 or 2")),
        };
        let old = bytes.clone();
        set(&mut bytes, at, slot);
        replace(&part, &old, &bytes)?;
    }
    println!("the next start is from slot {}", bytes[at] as char);
    Ok(())
}

/// Reads or updates a single ASCII `'0'`/`'1'` boot flag in an otherwise erased (`0xff`) eraseblock.
fn choose_eb(part: &Part, eb_idx: u32, byte_off: usize, slot: Option<&str>) -> io::Result<u8> {
    let eb_start =
        eb_idx.checked_mul(part.block).ok_or_else(|| io::Error::other("boot flag eraseblock offset overflows"))?;
    let eb_end = eb_start.checked_add(part.block).ok_or_else(|| io::Error::other("boot flag eraseblock overflows"))?;
    if part.size < eb_end || byte_off >= part.block as usize {
        return Err(io::Error::other("boot flag offset is outside the partition"));
    }
    let mut eb = vec![0u8; part.block as usize];
    part.read(eb_start, &mut eb)?;
    check_eb_contents(&eb, byte_off)?;
    let current = decode_eb_flag(eb[byte_off])?;
    let Some(target) = slot else {
        return Ok(current);
    };
    let (new_byte, new_slot) = match target {
        "1" => (b'0', b'1'),
        "2" => (b'1', b'2'),
        _ => return Err(io::Error::other("a slot is 1 or 2")),
    };
    if eb[byte_off] == new_byte {
        return Ok(new_slot);
    }
    eb[byte_off] = new_byte;
    part.erase(eb_start, part.block)?;
    part.write(eb_start, &eb)?;
    let mut back = vec![0u8; eb.len()];
    part.read(eb_start, &mut back)?;
    if back != eb {
        return Err(io::Error::other("the bootloader's settings did not take. Do not restart, and try again"));
    }
    Ok(new_slot)
}

fn check_eb_contents(eb: &[u8], byte_off: usize) -> io::Result<()> {
    if byte_off >= eb.len() {
        return Err(io::Error::other("boot flag offset is outside the eraseblock"));
    }
    decode_eb_flag(eb[byte_off])?;
    if eb.iter().enumerate().any(|(i, &b)| i != byte_off && b != 0xff) {
        return Err(io::Error::other("the boot flag eraseblock contains unexpected data, so nothing was changed"));
    }
    Ok(())
}

/// The slot that the running system came from, if this router has slots.
pub fn running() -> Option<usize> {
    std::fs::read_to_string(STARTED).ok()?.parse().ok().filter(|slot| *slot > 0)
}

/// The slots of this model.
fn names(settings: &[(String, String)]) -> impl Iterator<Item = &str> {
    let slots = settings.iter().find(|(name, _)| name == "DOT1OS_SLOTS").map_or("", |(_, value)| value.as_str());
    slots.split(',').filter(|name| !name.is_empty())
}

pub fn count(settings: &[(String, String)]) -> usize {
    names(settings).count()
}

fn part(settings: &[(String, String)], slot: usize) -> io::Result<Part> {
    let name = slot.checked_sub(1).and_then(|index| names(settings).nth(index));
    Part::open(name.ok_or_else(|| io::Error::other("this router has no such slot"))?)
}

/// How much fits in one upgrade file (kernel slot, plus system payload cap when split images are used).
pub fn room(settings: &[(String, String)], slot: usize) -> io::Result<usize> {
    if single_slot(settings).is_some() {
        return Ok(SINGLE_SLOT_ROOM);
    }
    let kernel_room = part(settings, slot)?.size as usize;
    let sys_store = setting(settings, "DOT1OS_SYSTEM_STORE");
    if sys_store.is_empty() || sys_store.starts_with("mtd:") {
        return Ok(kernel_room);
    }
    Ok(kernel_room.saturating_add(32 * 1024 * 1024))
}

/// Parsed `DOT1OS_SINGLE_SLOT` value of the form `ubi:<mtd>:<kernel-vol>:<rootfs-vol>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SingleSlot<'a> {
    pub mtd: &'a str,
    pub kernel_vol: &'a str,
    pub rootfs_vol: &'a str,
}

pub fn single_slot(settings: &[(String, String)]) -> Option<SingleSlot<'_>> {
    let raw = setting(settings, "DOT1OS_SINGLE_SLOT");
    let rest = raw.strip_prefix("ubi:")?;
    let mut parts = rest.split(':');
    let mtd = parts.next().filter(|s| !s.is_empty())?;
    let kernel_vol = parts.next().filter(|s| !s.is_empty())?;
    let rootfs_vol = parts.next().filter(|s| !s.is_empty())?;
    if parts.next().is_some() {
        return None;
    }
    Some(SingleSlot { mtd, kernel_vol, rootfs_vol })
}

pub fn clean_single_slot_retired(settings: &[(String, String)]) {
    if let Some(spec) = single_slot(settings)
        && let Ok(ubi) = dot1os_flash::ubi::Ubi::open_mtd(spec.mtd)
    {
        let _ = ubi.clean_retired();
    }
}

fn sha256_hex(bytes: &[u8]) -> io::Result<String> {
    let sum = hash(MessageDigest::sha256(), bytes).map_err(|_| io::Error::other("SHA-256 failed"))?;
    Ok(sum.iter().map(|b| format!("{b:02x}")).collect())
}

fn round_up_leb(bytes: usize, leb_size: u64) -> u64 {
    if leb_size == 0 {
        return bytes as u64;
    }
    let b = bytes as u64;
    b.div_ceil(leb_size).saturating_mul(leb_size)
}

/// Stages a verified split image (`kernel` FIT + `rootfs` SquashFS/dm-verity) into
/// `~<kernel>` and `~<rootfs>` static UBI volumes with headroom and SHA-256 readback checks.
pub fn stage_single_slot(settings: &[(String, String)], file: &[u8], label: &crate::label::Label) -> io::Result<()> {
    let spec = single_slot(settings).ok_or_else(|| io::Error::other("this router has no single-slot UBI store"))?;
    let (kernel, _label_bytes, system) = parts(file);
    is_for_us(kernel).map_err(|wrong| io::Error::other(format!("{wrong}, so nothing was written")))?;
    if system.is_empty() || !system.starts_with(b"hsqs") || !system.len().is_multiple_of(4096) {
        return Err(io::Error::other("invalid system image payload, so nothing was written"));
    }
    let staging_k = format!("~{}", spec.kernel_vol);
    let staging_r = format!("~{}", spec.rootfs_vol);
    let ubi = dot1os_flash::ubi::Ubi::open_mtd(spec.mtd)?;
    let _ = ubi.clean_retired();
    let _ = ubi.remove(&staging_k);
    let _ = ubi.remove(&staging_r);

    let stats = ubi.stats()?;
    let need = round_up_leb(kernel.len(), stats.leb_size)
        .saturating_add(round_up_leb(system.len(), stats.leb_size))
        .saturating_add(stats.leb_size.saturating_mul(2));
    if stats.avail_bytes < need {
        return Err(io::Error::other("not enough free UBI space for staged upgrade, so nothing was written"));
    }

    ubi.stage_volume(&staging_k, kernel)?;
    let k_back = ubi.read_volume(&staging_k, kernel.len())?;
    if k_back.as_deref().is_none_or(|b| sha256_hex(b).ok().as_deref() != Some(label.sha256.as_str())) {
        let _ = ubi.remove(&staging_k);
        return Err(io::Error::other("staged kernel readback checksum mismatch"));
    }

    if let Err(err) = ubi.stage_volume(&staging_r, system) {
        let _ = ubi.remove(&staging_k);
        return Err(err);
    }
    let r_back = ubi.read_volume(&staging_r, system.len())?;
    if r_back.as_deref().is_none_or(|b| sha256_hex(b).ok().as_deref() != Some(label.system_sha256.as_str())) {
        let _ = ubi.remove(&staging_k);
        let _ = ubi.remove(&staging_r);
        return Err(io::Error::other("staged rootfs readback checksum mismatch"));
    }
    Ok(())
}

/// Checks that both staged volumes exist, are intact, and optionally match expected SHA-256 digests.
pub fn single_slot_staged_ok(settings: &[(String, String)], expected: Option<(&str, &str)>) -> io::Result<()> {
    let spec = single_slot(settings).ok_or_else(|| io::Error::other("this router has no single-slot UBI store"))?;
    let ubi = dot1os_flash::ubi::Ubi::open_mtd(spec.mtd)?;
    let staging_k = format!("~{}", spec.kernel_vol);
    let staging_r = format!("~{}", spec.rootfs_vol);
    let (_, k_bytes, k_bad) =
        ubi.find(&staging_k)?.ok_or_else(|| io::Error::other(format!("missing staged volume {staging_k}")))?;
    let (_, r_bytes, r_bad) =
        ubi.find(&staging_r)?.ok_or_else(|| io::Error::other(format!("missing staged volume {staging_r}")))?;
    if k_bad || r_bad {
        return Err(io::Error::other("a staged volume is corrupted"));
    }
    if let Some((k_sha, r_sha)) = expected {
        let k_data = ubi
            .read_volume(&staging_k, k_bytes as usize)?
            .ok_or_else(|| io::Error::other(format!("missing staged volume {staging_k}")))?;
        let r_data = ubi
            .read_volume(&staging_r, r_bytes as usize)?
            .ok_or_else(|| io::Error::other(format!("missing staged volume {staging_r}")))?;
        if sha256_hex(&k_data)? != k_sha || sha256_hex(&r_data)? != r_sha {
            return Err(io::Error::other("staged volumes no longer match the verified upgrade"));
        }
    }
    Ok(())
}

/// Atomically swaps `~<kernel>`/`~<rootfs>` into `<kernel>`/`<rootfs>` in a single `UBI_IOCRNVOL`.
pub fn activate_single_slot(settings: &[(String, String)], expected: Option<(&str, &str)>) -> io::Result<()> {
    single_slot_staged_ok(settings, expected)?;
    let spec = single_slot(settings).ok_or_else(|| io::Error::other("this router has no single-slot UBI store"))?;
    let ubi = dot1os_flash::ubi::Ubi::open_mtd(spec.mtd)?;
    let staging_k = format!("~{}", spec.kernel_vol);
    let staging_r = format!("~{}", spec.rootfs_vol);
    ubi.swap_pair((&staging_k, spec.kernel_vol), (&staging_r, spec.rootfs_vol))
}

fn setting<'a>(settings: &'a [(String, String)], name: &str) -> &'a str {
    settings.iter().find(|(k, _)| k == name).map_or("", |(_, v)| v.as_str())
}

/// The image and the label behind it. An image says itself how long it is.
pub fn split(bytes: &[u8]) -> (&[u8], &[u8]) {
    bytes.split_at(crate::image::length(bytes).filter(|length| *length <= bytes.len()).unwrap_or(bytes.len()))
}

/// Splits an upgrade file into `(kernel_fit, label_bytes, system_payload)` (decision 0043).
pub fn parts(bytes: &[u8]) -> (&[u8], &[u8], &[u8]) {
    let (kernel, behind) = split(bytes);
    let sys_size = crate::label::read(behind).map_or(0, |l| l.system_size);
    if sys_size > 0 && sys_size <= behind.len() {
        let (label, system) = behind.split_at(behind.len() - sys_size);
        (kernel, label, system)
    } else {
        (kernel, behind, &[])
    }
}

/// What is behind the image in a slot.
pub fn label(settings: &[(String, String)], slot: usize) -> Option<crate::label::Label> {
    let part = part(settings, slot).ok()?;
    let mut start = [0; 12];
    part.read(0, &mut start).ok()?;
    let at = crate::image::length(&start).and_then(|length| u32::try_from(length).ok())?;
    let mut bytes = vec![0; crate::label::LONGEST.min(part.size.checked_sub(at)? as usize)];
    part.read(at, &mut bytes).ok()?;
    crate::label::read(&bytes)
}

/// Whether something in a slot looks like an image. One of root may have no label.
pub fn is_there(settings: &[(String, String)], slot: usize) -> bool {
    let mut start = [0; 12];
    part(settings, slot).and_then(|part| part.read(0, &mut start)).is_ok() && crate::image::length(&start).is_some()
}

/// The image in a slot, without what is behind it.
pub fn image(settings: &[(String, String)], slot: usize) -> io::Result<Vec<u8>> {
    let part = part(settings, slot)?;
    let mut start = [0; 12];
    part.read(0, &mut start)?;
    let length = crate::image::length(&start).filter(|length| *length <= part.size as usize);
    let mut image = vec![0; length.ok_or_else(|| io::Error::other("there is no image in this slot"))?];
    part.read(0, &mut image)?;
    Ok(image)
}

/// Whether there is a whole image for this router in a slot (and matching system volume when split).
pub fn is_whole(settings: &[(String, String)], slot: usize) -> io::Result<()> {
    is_for_us(&image(settings, slot)?).map_err(io::Error::other)?;
    let sys_store = setting(settings, "DOT1OS_SYSTEM_STORE");
    if let Some(lbl) = label(settings, slot)
        && lbl.system_size > 0
        && !sys_store.is_empty()
        && !sys_store.starts_with("mtd:")
    {
        verify_system_present(sys_store, slot, lbl.system_size)?;
    }
    Ok(())
}

fn verify_system_present(sys_store: &str, slot: usize, expected_size: usize) -> io::Result<()> {
    if let Some(mtd_name) = sys_store.strip_prefix("ubi:") {
        let ubi = dot1os_flash::ubi::Ubi::open_mtd(mtd_name)?;
        let vol_name = format!("system-{slot}");
        let (_, bytes, corrupted) =
            ubi.find(&vol_name)?.ok_or_else(|| io::Error::other(format!("missing system volume {vol_name}")))?;
        if corrupted || bytes as usize != expected_size {
            return Err(io::Error::other(format!("system volume {vol_name} is corrupted or has unexpected size")));
        }
        return Ok(());
    }
    if let Some(devs) = sys_store.strip_prefix("block:") {
        let dev = devs
            .split(',')
            .filter(|s| !s.is_empty())
            .nth(slot - 1)
            .ok_or_else(|| io::Error::other("missing block device for slot"))?;
        if !Path::new(dev.trim()).exists() {
            return Err(io::Error::other(format!("missing block device {}", dev.trim())));
        }
        return Ok(());
    }
    Err(io::Error::other("unsupported DOT1OS_SYSTEM_STORE"))
}

fn write_system(sys_store: &str, slot: usize, system: &[u8]) -> io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    if let Some(mtd_name) = sys_store.strip_prefix("ubi:") {
        let ubi = dot1os_flash::ubi::Ubi::open_or_format_mtd(mtd_name)?;
        let _ = ubi.clean_temps();
        return ubi.write_atomic(&format!("system-{slot}"), system);
    }
    if let Some(devs) = sys_store.strip_prefix("block:") {
        let dev = devs
            .split(',')
            .filter(|s| !s.is_empty())
            .nth(slot - 1)
            .ok_or_else(|| io::Error::other("missing block device for slot"))?;
        let mut f = std::fs::OpenOptions::new().read(true).write(true).open(dev.trim())?;
        f.write_all(system)?;
        f.sync_all()?;
        f.seek(SeekFrom::Start(0))?;
        let mut back = vec![0u8; system.len()];
        f.read_exact(&mut back)?;
        if back != system {
            return Err(io::Error::other("the system image did not take"));
        }
        return Ok(());
    }
    Err(io::Error::other("unsupported DOT1OS_SYSTEM_STORE"))
}

fn is_for_us(image: &[u8]) -> Result<(), &'static str> {
    let router = std::fs::read_to_string("/proc/device-tree/compatible").unwrap_or_default();
    crate::image::check(image, router.split('\0').next().unwrap_or_default())
}

/// Writes an image to the slot that this system did not come from, and has the
/// bootloader try it next.
fn write(settings: &[(String, String)], file: &Path) -> io::Result<()> {
    let started = running().ok_or_else(|| io::Error::other("this router has no slots"))?;
    // The one after it, so that they take turns.
    let other = started % count(settings).max(1) + 1;
    put(settings, other, &std::fs::read(file)?)?;
    println!("slot {other} has the new image, and slot {started} is the way back");
    choose(settings, Some(&other.to_string()))
}

/// Writes an image to a slot that this system did not come from. The bootloader goes on with this one. The system that is running has shown that it works, and stays as it is: if the new one is tried and does not
/// prove itself, the bootloader comes back to this one.
pub fn put(settings: &[(String, String)], other: usize, file: &[u8]) -> io::Result<()> {
    let started = running().ok_or_else(|| io::Error::other("this router has no slots"))?;
    if !Path::new(crate::PROVEN).exists() {
        return Err(io::Error::other("this start is not proven good yet, so there would be no way back"));
    }
    if other == started {
        return Err(io::Error::other("the running system is in this slot, and there would be no way back"));
    }
    let (kernel, label_bytes, system) = parts(file);
    let sys_store = setting(settings, "DOT1OS_SYSTEM_STORE");
    if !system.is_empty() && sys_store.is_empty() {
        return Err(io::Error::other("split image received, but this router has no DOT1OS_SYSTEM_STORE"));
    }
    let part = part(settings, other)?;
    is_for_us(kernel).map_err(|wrong| io::Error::other(format!("{wrong}, so nothing was written")))?;
    let kernel_and_label_len = kernel.len() + label_bytes.len();
    if kernel_and_label_len > part.size as usize {
        return Err(io::Error::other("the image does not fit, so nothing was written"));
    }
    if part.bad_blocks()? > 0 {
        return Err(io::Error::other("the slot has blocks that are worn out, so nothing was written"));
    }
    // If the power goes while it is written, the next start is still from this system.
    choose(settings, Some(&started.to_string()))?;
    // Write the system volume/partition atomically first before touching the inactive kernel slot.
    if !system.is_empty() {
        write_system(sys_store, other, system)?;
    }
    let mut image = Vec::with_capacity(kernel_and_label_len);
    image.extend_from_slice(kernel);
    image.extend_from_slice(label_bytes);
    image.resize(image.len().next_multiple_of(part.page as usize), 0xff);
    for (index, piece) in image.chunks(part.block as usize).enumerate() {
        let at = index as u32 * part.block;
        part.erase(at, part.block)?;
        part.write(at, piece)?;
        let mut written = vec![0; piece.len()];
        part.read(at, &mut written)?;
        if written != piece {
            return Err(io::Error::other("the image did not take. The next start is from this system"));
        }
    }
    Ok(())
}

/// Where the digit of the slot is. An error if anything is not as expected, and
/// then nothing is written.
fn find(bytes: &[u8], name: &str) -> io::Result<usize> {
    let wrong = |what: &str| io::Error::other(format!("{what}, so nothing was changed"));
    let (sum, texts) = bytes.split_at_checked(CHECKSUM).ok_or_else(|| wrong("the settings are cut short"))?;
    if sum != checksum(texts).to_le_bytes() {
        return Err(wrong("the checksum of the bootloader's settings is wrong"));
    }
    match locate(bytes, name) {
        Some(Ok(at)) => Ok(at),
        Some(Err(())) => Err(wrong("the slot is neither 1 nor 2")),
        None => Err(wrong("the bootloader has no setting for the slot")),
    }
}

/// Where the value of a setting is, if it is there. `Err` when it is no slot.
fn locate(bytes: &[u8], name: &str) -> Option<Result<usize, ()>> {
    let mut at = CHECKSUM;
    for text in bytes.get(CHECKSUM..)?.split(|byte| *byte == 0).take_while(|text| !text.is_empty()) {
        if let Some(value) = text.strip_prefix(name.as_bytes()).and_then(|rest| rest.strip_prefix(b"=")) {
            return Some(if matches!(value, b"1" | b"2") { Ok(at + name.len() + 1) } else { Err(()) });
        }
        at += text.len() + 1;
    }
    None
}

fn set(bytes: &mut [u8], at: usize, slot: u8) {
    bytes[at] = slot;
    let sum = checksum(&bytes[CHECKSUM..]);
    bytes[..CHECKSUM].copy_from_slice(&sum.to_le_bytes());
}

/// Erases and writes only the blocks that differ, and reads them back. If the power
/// goes in between, the bootloader falls back to the settings it was built with.
fn replace(part: &Part, old: &[u8], new: &[u8]) -> io::Result<()> {
    let block = part.block as usize;
    for (index, (old, new)) in old.chunks(block).zip(new.chunks(block)).enumerate() {
        if old == new {
            continue;
        }
        let at = index as u32 * part.block;
        part.erase(at, part.block)?;
        part.write(at, new)?;
        let mut written = vec![0; new.len()];
        part.read(at, &mut written)?;
        if written != new {
            return Err(io::Error::other("the bootloader's settings did not take. Do not restart, and try again"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(texts: &str) -> Vec<u8> {
        let mut bytes = vec![0; 1024];
        bytes[CHECKSUM..CHECKSUM + texts.len()].copy_from_slice(texts.as_bytes());
        let sum = checksum(&bytes[CHECKSUM..]);
        bytes[..CHECKSUM].copy_from_slice(&sum.to_le_bytes());
        bytes
    }

    #[test]
    fn one_digit_and_the_checksum_change() {
        assert_eq!(checksum(b"123456789"), 0xcbf4_3926);
        let old =
            settings("bootcmd=if test $boot_part = 1; then a; fi\0boot_part_ready=3\0boot_part=2\0baudrate=115200\0");
        let mut new = old.clone();
        let at = find(&old, "boot_part").unwrap();
        set(&mut new, at, b'1');
        assert_eq!(find(&new, "boot_part").unwrap(), at, "it can be read again");
        let changed = (CHECKSUM..old.len()).filter(|at| old[*at] != new[*at]).collect::<Vec<_>>();
        assert_eq!((changed, old[at], new[at]), (vec![at], b'2', b'1'));
    }

    #[test]
    fn what_is_not_as_expected_is_left_alone() {
        let mut damaged = settings("boot_part=2\0");
        damaged[1000] = 1;
        assert!(find(&damaged, "boot_part").is_err());
        assert!(find(&[0xff; 1024], "boot_part").is_err(), "erased");
        assert!(find(&[], "boot_part").is_err());
        for texts in ["boot_part_ready=3\0", "boot_part=3\0", "boot_part=12\0", "boot_part=\0", "a=1\0\0boot_part=2\0"]
        {
            assert!(find(&settings(texts), "boot_part").is_err(), "{texts:?}");
        }
    }

    #[test]
    fn eb_boot_flag_guard_rejects_non_erased_bytes() {
        let mut eb = vec![0xffu8; 8192];
        assert!(check_eb_contents(&eb, 4095).is_ok());
        eb[4095] = b'0';
        assert!(check_eb_contents(&eb, 4095).is_ok());
        eb[4095] = b'1';
        assert!(check_eb_contents(&eb, 4095).is_ok());
        eb[4095] = b'9';
        assert!(check_eb_contents(&eb, 4095).is_err());
        eb[4095] = b'0';
        eb[0] = 0x42;
        assert!(check_eb_contents(&eb, 4095).is_err());
    }

    #[test]
    fn parses_single_slot_spec() {
        let make = |v: &str| vec![("DOT1OS_SINGLE_SLOT".to_string(), v.to_string())];
        assert_eq!(
            single_slot(&make("ubi:ubi:kernel:rootfs")),
            Some(SingleSlot { mtd: "ubi", kernel_vol: "kernel", rootfs_vol: "rootfs" })
        );
        assert_eq!(single_slot(&make("ubi:ubi:kernel")), None);
        assert_eq!(single_slot(&make("mtd:kernel:rootfs")), None);
        assert_eq!(single_slot(&[]), None);
        assert_eq!(room(&make("ubi:ubi:kernel:rootfs"), 2).unwrap(), SINGLE_SLOT_ROOM);
    }

    #[test]
    fn parts_splits_kernel_label_and_system_payload() {
        let mut kernel = vec![0xd0, 0x0d, 0xfe, 0xed, 0x00, 0x00, 0x00, 0x10];
        kernel.resize(16, 0xaa);
        let system = b"SYSIMG1234";
        let label = format!(
            "dot1os image\nsize 16\nsha256 00\nsystem_size {}\nsystem_sha256 11\nmade 1\nversion 1.0\nprovider p\nsignature AA\n",
            system.len()
        );
        let mut full = kernel.clone();
        full.extend_from_slice(label.as_bytes());
        full.extend_from_slice(system);
        let (k, l, s) = parts(&full);
        assert_eq!(k, kernel.as_slice());
        assert_eq!(l, label.as_bytes());
        assert_eq!(s, system.as_slice());
    }
}

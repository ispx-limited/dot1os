//! Which of its two systems the bootloader starts next.
//!
//! The bootloader keeps its settings in a part of the flash: a checksum, then
//! `name=value` texts that end with a zero byte. One of them is the slot. Changing
//! it is a change of one digit and of the checksum.

use dot1os_flash::Part;
use std::io;
use std::path::Path;

const CHECKSUM: usize = 4;

/// Which slot this system came from. Kept from the start, because the setting can be
/// changed after it.
const STARTED: &str = "/run/dot1os/slot";

/// `dot1os slot` says which slot is next, `dot1os slot 2` changes it, and `dot1os slot
/// write FILE` puts a new image in the slot that this system came from.
pub fn run() -> io::Result<()> {
    let settings = crate::settings(&std::fs::read_to_string(crate::SETTINGS)?);
    let mut arguments = std::env::args().skip(2);
    match (arguments.next().as_deref(), arguments.next()) {
        (Some("write"), Some(file)) => write(&settings, Path::new(&file)),
        (slot, None) => choose(&settings, slot),
        _ => Err(io::Error::other("say nothing, 1, 2, or write FILE")),
    }
}

/// Keeps which slot the bootloader used. For the first program, before anything else.
pub fn remember(settings: &[(String, String)]) {
    // Most machines have no slots, and that is no fault.
    if let Ok((_, bytes, at)) = read(settings) {
        let _ = std::fs::write(STARTED, [bytes[at]]);
    }
}

fn read(settings: &[(String, String)]) -> io::Result<(Part, Vec<u8>, usize)> {
    let place = settings.iter().find(|(name, _)| name == "DOT1OS_SLOT_SETTING").map(|(_, value)| value.as_str());
    let (part, name) =
        place.and_then(|place| place.rsplit_once(' ')).ok_or_else(|| io::Error::other("this router has no slots"))?;
    let part = Part::open(part)?;
    let mut bytes = vec![0; part.size as usize];
    part.read(0, &mut bytes)?;
    let at = find(&bytes, name)?;
    Ok((part, bytes, at))
}

fn choose(settings: &[(String, String)], slot: Option<&str>) -> io::Result<()> {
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

/// Writes an image to the slot that this system came from. It runs from memory, so it
/// does not notice. The other slot holds the way back, and is never written.
fn write(settings: &[(String, String)], file: &Path) -> io::Result<()> {
    let started = std::fs::read_to_string(STARTED).map_err(|_| io::Error::other("this router has no slots"))?;
    let slots = settings.iter().find(|(name, _)| name == "DOT1OS_SLOTS").map_or("", |(_, value)| value.as_str());
    let index = if started == "1" { 0 } else { 1 };
    let name = slots.split(',').nth(index).ok_or_else(|| io::Error::other("DOT1OS_SLOTS does not name both slots"))?;
    let part = Part::open(name)?;
    let mut image = std::fs::read(file)?;
    check(&image, part.size)?;
    if part.bad_blocks()? > 0 {
        return Err(io::Error::other("the slot has blocks that are worn out, so nothing was written"));
    }
    image.resize(image.len().next_multiple_of(part.page as usize), 0xff);
    for (index, piece) in image.chunks(part.block as usize).enumerate() {
        let at = index as u32 * part.block;
        part.erase(at, part.block)?;
        part.write(at, piece)?;
        let mut written = vec![0; piece.len()];
        part.read(at, &mut written)?;
        if written != piece {
            return Err(io::Error::other("the image did not take. Do not restart, and write it again"));
        }
    }
    println!("slot {started} has the new image. It is used at the next start");
    Ok(())
}

/// An image starts with a mark and its own length. That finds a wrong file and one that
/// was cut short. It says nothing about who made it.
fn check(image: &[u8], room: u32) -> io::Result<()> {
    let word = |at: usize| image.get(at..at + 4).map(|word| u32::from_be_bytes([word[0], word[1], word[2], word[3]]));
    if word(0) != Some(0xd00d_feed) || word(4) != u32::try_from(image.len()).ok() {
        return Err(io::Error::other("this is not a whole image, so nothing was written"));
    }
    if image.len() > room as usize {
        return Err(io::Error::other("the image does not fit, so nothing was written"));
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
    let mut at = CHECKSUM;
    for text in texts.split(|byte| *byte == 0).take_while(|text| !text.is_empty()) {
        if let Some(value) = text.strip_prefix(name.as_bytes()).and_then(|rest| rest.strip_prefix(b"=")) {
            return match value {
                b"1" | b"2" => Ok(at + name.len() + 1),
                _ => Err(wrong("the slot is neither 1 nor 2")),
            };
        }
        at += text.len() + 1;
    }
    Err(wrong("the bootloader has no setting for the slot"))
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

/// CRC-32, as in Ethernet and zlib.
fn checksum(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte), |sum, _| (sum >> 1) ^ (0xedb8_8320 & (sum & 1).wrapping_neg()))
    })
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
    fn only_a_whole_image_is_written() {
        let mut image = vec![0; 100];
        image[..8].copy_from_slice(&[0xd0, 0x0d, 0xfe, 0xed, 0, 0, 0, 100]);
        assert!(check(&image, 100).is_ok());
        assert!(check(&image, 99).is_err(), "no room");
        assert!(check(&image[..99], 100).is_err(), "cut short");
        assert!(check(&[0; 100], 100).is_err() && check(&[], 100).is_err());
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
}

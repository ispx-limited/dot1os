//! The bootloader's count of starts.
//!
//! Linksys routers with two systems keep it in a small part of the flash. The
//! bootloader adds a record with a higher count at each start, and uses the
//! other system when it gets too high. A system that works adds a record with
//! zero. The records follow each other, one to a page, until the part is full
//! and is erased.

use dot1os_flash::Part;
use std::io;

const MAGIC: u32 = 0x2011_0811;
const RECORD: usize = 12;

#[derive(Debug, PartialEq)]
enum Next {
    /// The count is zero already.
    Nothing,
    /// Write to this page.
    Write(u32),
    /// Every page is used.
    EraseFirst,
}

/// Sets the count to zero. Whatever is not as expected is left alone.
pub fn reset(name: &str) -> io::Result<()> {
    let part = Part::open(name)?;
    let step = part.page.max(16);
    let next = next(part.size / step, |page| {
        let mut record = [0; RECORD];
        part.read(page * step, &mut record)?;
        Ok(record)
    })?;
    let page = match next {
        Next::Nothing => return Ok(()),
        Next::Write(page) => page,
        Next::EraseFirst => {
            part.erase(0, part.size)?;
            0
        }
    };
    let mut bytes = vec![0xff; step as usize];
    bytes[..RECORD].copy_from_slice(&record(0));
    part.write(page * step, &bytes)?;
    let mut written = [0; RECORD];
    part.read(page * step, &mut written)?;
    if written != record(0) {
        return Err(io::Error::other("the count did not take"));
    }
    Ok(())
}

fn record(count: u32) -> [u8; RECORD] {
    let mut out = [0; RECORD];
    out[..4].copy_from_slice(&MAGIC.to_ne_bytes());
    out[4..8].copy_from_slice(&count.to_ne_bytes());
    out[8..].copy_from_slice(&MAGIC.wrapping_add(count).to_ne_bytes());
    out
}

fn next(pages: u32, read: impl Fn(u32) -> io::Result<[u8; RECORD]>) -> io::Result<Next> {
    let mut last = 0;
    for page in 0..pages {
        let found = read(page)?;
        let word = |at: usize| u32::from_ne_bytes([found[at], found[at + 1], found[at + 2], found[at + 3]]);
        if word(0) == u32::MAX {
            return Ok(if last == 0 { Next::Nothing } else { Next::Write(page) });
        }
        if found != record(word(4)) {
            return Err(io::Error::other(format!("page {page} is not a count of starts, so nothing was written")));
        }
        last = word(4);
    }
    Ok(if last == 0 { Next::Nothing } else { Next::EraseFirst })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: [u8; RECORD] = [0xff; RECORD];

    fn of(records: &[[u8; RECORD]]) -> io::Result<Next> {
        next(records.len() as u32, |page| Ok(records[page as usize]))
    }

    #[test]
    fn a_zero_follows_the_last_count() {
        assert_eq!(of(&[EMPTY; 4]).unwrap(), Next::Nothing);
        assert_eq!(of(&[record(1), EMPTY, EMPTY]).unwrap(), Next::Write(1));
        assert_eq!(of(&[record(1), record(2), EMPTY]).unwrap(), Next::Write(2));
        assert_eq!(of(&[record(1), record(0), EMPTY]).unwrap(), Next::Nothing);
    }

    #[test]
    fn a_full_part_is_erased_only_when_it_must_be() {
        assert_eq!(of(&[record(1), record(0), record(1)]).unwrap(), Next::EraseFirst);
        assert_eq!(of(&[record(1), record(2), record(0)]).unwrap(), Next::Nothing);
    }

    #[test]
    fn what_is_not_a_count_is_left_alone() {
        let mut damaged = record(2);
        damaged[4] = 3;
        assert!(of(&[record(1), damaged, EMPTY]).is_err());
        assert!(of(&[*b"boot_part=1\0", EMPTY]).is_err(), "settings of the bootloader");
    }

    #[test]
    fn a_record_is_what_the_bootloader_writes() {
        if cfg!(target_endian = "little") {
            assert_eq!(record(1), [0x11, 0x08, 0x11, 0x20, 1, 0, 0, 0, 0x12, 0x08, 0x11, 0x20]);
        }
    }
}

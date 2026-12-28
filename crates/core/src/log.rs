//! The configuration on raw flash, without a file system.
//!
//! Each save is a record of its own, written after the last one. When the end is
//! reached it goes on at the start. The record with the highest number that is whole is
//! the configuration, so a power cut in the middle of a save leaves the one before.

use dot1os_flash::{Part, checksum};
use std::io;

const MARK: [u8; 4] = *b"d1cf";
const HEAD: usize = 20;
/// The part of the flash that is used, in blocks. More of them wear out later.
const BLOCKS: u32 = 64;

/// Flash, or something that behaves like it.
pub trait Flash: Send {
    /// The size of a page, of a block, and of everything.
    fn shape(&self) -> (u32, u32, u32);
    fn read(&self, at: u32, into: &mut [u8]) -> io::Result<()>;
    fn write(&mut self, at: u32, bytes: &[u8]) -> io::Result<()>;
    fn erase(&mut self, at: u32) -> io::Result<()>;
}

impl Flash for Part {
    fn shape(&self) -> (u32, u32, u32) {
        (self.page, self.block, self.size)
    }

    fn read(&self, at: u32, into: &mut [u8]) -> io::Result<()> {
        Part::read(self, at, into)
    }

    fn write(&mut self, at: u32, bytes: &[u8]) -> io::Result<()> {
        Part::write(self, at, bytes)
    }

    fn erase(&mut self, at: u32) -> io::Result<()> {
        Part::erase(self, at, self.block)
    }
}

pub struct Log<F> {
    flash: F,
    page: u32,
    block: u32,
    /// Where the log starts. It is at the end, away from what may be before it.
    start: u32,
    blocks: u32,
    number: u64,
    /// Where the next record goes, counted from the start of the log.
    next: u32,
    /// Where the last whole record is. Nothing may be erased there.
    last: std::ops::Range<u32>,
}

impl<F: Flash> Log<F> {
    /// Finds the last configuration that is whole, if there is one.
    pub fn open(flash: F) -> io::Result<(Log<F>, Option<Vec<u8>>)> {
        let (page, block, size) = flash.shape();
        let blocks = (size / block).min(BLOCKS);
        if blocks < 4 || page < HEAD as u32 {
            return Err(io::Error::other("this part of the flash is too small for the configuration"));
        }
        let mut log =
            Log { flash, page, block, start: (size / block - blocks) * block, blocks, number: 0, next: 0, last: 0..0 };
        // A restart begins a new block, so the newest record is in the run that begins at the
        // block with the highest number. That is one look at each block, and not at each page.
        let starts = (0..blocks).map(|index| index * block);
        let mut starts = starts.filter_map(|at| Some((log.head(at)?.0, at))).collect::<Vec<_>>();
        starts.sort_unstable_by(|a, b| b.cmp(a));
        let mut found = None;
        for (_, start) in starts {
            let mut at = start;
            while at < blocks * block
                && let Some((number, length)) = log.head(at).filter(|(number, _)| *number > log.number)
                && let Some(body) = log.body(at, number, length)
            {
                log.number = number;
                log.last = at..at + log.room(length);
                at = log.last.end;
                // The rest of its last block may hold half of a record, so it is not used.
                log.next = at.next_multiple_of(block);
                found = Some(body);
            }
            if found.is_some() {
                break;
            }
        }
        Ok((log, found))
    }

    /// The largest configuration that can be saved. The last one must stay whole meanwhile.
    pub fn most(&self) -> usize {
        ((self.blocks / 2 - 1) * self.block) as usize - HEAD
    }

    pub fn save(&mut self, body: &[u8]) -> io::Result<()> {
        if body.len() > self.most() {
            return Err(io::Error::other("the configuration is too large to save"));
        }
        let number = self.number + 1;
        let mut record = head(number, body);
        record.extend(body);
        record.resize(self.room(body.len()) as usize, 0xff);
        // A block that is worn out is passed over.
        let mut last = None;
        for _ in 0..self.blocks {
            if self.next + record.len() as u32 > self.blocks * self.block {
                self.next = 0;
            }
            let (from, to) = (self.next / self.block * self.block, self.next + record.len() as u32);
            let (from, to) = (from, to.next_multiple_of(self.block));
            // Only a record in the same block, written before this one, may be beside it.
            let fresh = !self.next.is_multiple_of(self.block);
            if from < self.last.end && self.last.start < to && !(fresh && self.last.end <= self.next) {
                break;
            }
            match self.put(self.next, &record) {
                Ok(()) => {
                    self.number = number;
                    self.last = self.next..self.next + record.len() as u32;
                    self.next = self.last.end;
                    return Ok(());
                }
                Err(error) => {
                    last = Some(error);
                    self.next = (self.next + 1).next_multiple_of(self.block);
                }
            }
        }
        Err(last.unwrap_or_else(|| io::Error::other("no block of the flash can be written")))
    }

    fn put(&mut self, at: u32, record: &[u8]) -> io::Result<()> {
        for (index, page) in record.chunks(self.page as usize).enumerate() {
            let at = self.start + at + index as u32 * self.page;
            if at.is_multiple_of(self.block) {
                self.flash.erase(at)?;
            }
            self.flash.write(at, page)?;
        }
        let mut written = vec![0; record.len()];
        self.flash.read(self.start + at, &mut written)?;
        if written == record { Ok(()) } else { Err(io::Error::other("the flash did not keep what was written")) }
    }

    /// What a record takes, in whole pages.
    fn room(&self, length: usize) -> u32 {
        ((HEAD + length) as u32).next_multiple_of(self.page)
    }

    fn head(&self, at: u32) -> Option<(u64, usize)> {
        let mut head = [0; HEAD];
        // A page that lost its power half way cannot always be read.
        self.flash.read(self.start + at, &mut head).ok()?;
        let length = u32::from_be_bytes(head[12..16].try_into().ok()?) as usize;
        let fits = head[..4] == MARK && length <= self.most() && at + self.room(length) <= self.blocks * self.block;
        fits.then_some((u64::from_be_bytes(head[4..12].try_into().ok()?), length))
    }

    fn body(&self, at: u32, number: u64, length: usize) -> Option<Vec<u8>> {
        let mut record = vec![0; HEAD + length];
        self.flash.read(self.start + at, &mut record).ok()?;
        let body = record.split_off(HEAD);
        (record == head(number, &body)).then_some(body)
    }
}

fn head(number: u64, body: &[u8]) -> Vec<u8> {
    let start = [&MARK[..], &number.to_be_bytes(), &(body.len() as u32).to_be_bytes()].concat();
    let sum = checksum(&[&start, body].concat());
    [&start[..], &sum.to_be_bytes()].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const PAGE: u32 = 64;
    const BLOCK: u32 = 256;

    /// Flash in memory. It can only clear bits, and loses its power after so many bytes.
    #[derive(Clone)]
    struct Pretend(Arc<Mutex<State>>);

    struct State {
        bytes: Vec<u8>,
        power: usize,
        worn: Vec<u32>,
    }

    impl Pretend {
        fn new(blocks: u32) -> Pretend {
            // What another system left there.
            let bytes = (0..blocks * BLOCK).map(|at| (at * 31 + 7) as u8).collect();
            Pretend(Arc::new(Mutex::new(State { bytes, power: usize::MAX, worn: Vec::new() })))
        }

        fn change(&self, at: u32, with: impl Fn(usize, u8) -> u8, length: usize) -> io::Result<()> {
            let mut state = self.0.lock().unwrap();
            if state.worn.contains(&(at / BLOCK)) {
                return Err(io::Error::other("worn out"));
            }
            for index in 0..length {
                if state.power == 0 {
                    return Err(io::Error::other("no power"));
                }
                state.power -= 1;
                let at = at as usize + index;
                state.bytes[at] = with(index, state.bytes[at]);
            }
            Ok(())
        }
    }

    impl Flash for Pretend {
        fn shape(&self) -> (u32, u32, u32) {
            (PAGE, BLOCK, self.0.lock().unwrap().bytes.len() as u32)
        }
        fn read(&self, at: u32, into: &mut [u8]) -> io::Result<()> {
            into.copy_from_slice(&self.0.lock().unwrap().bytes[at as usize..at as usize + into.len()]);
            Ok(())
        }
        fn write(&mut self, at: u32, bytes: &[u8]) -> io::Result<()> {
            assert!(at.is_multiple_of(PAGE) && bytes.len() <= PAGE as usize);
            self.change(at, |index, old| old & bytes[index], bytes.len())
        }
        fn erase(&mut self, at: u32) -> io::Result<()> {
            assert!(at.is_multiple_of(BLOCK));
            self.change(at, |_, _| 0xff, BLOCK as usize)
        }
    }

    fn text(number: usize) -> Vec<u8> {
        format!("{number}:").into_bytes().into_iter().chain(vec![number as u8; number * 37 % 700]).collect()
    }

    #[test]
    fn the_last_one_is_found_again_and_again() {
        let flash = Pretend::new(10);
        assert_eq!(Log::open(flash.clone()).unwrap().1, None, "what was there before is no configuration");
        let (mut log, _) = Log::open(flash.clone()).unwrap();
        for number in 1..300 {
            log.save(&text(number)).unwrap();
            // Sometimes the router restarts in between.
            if number % 7 == 0 {
                let (again, found) = Log::open(flash.clone()).unwrap();
                assert_eq!(found, Some(text(number)));
                log = again;
            }
        }
        assert!(log.save(&vec![0; log.most() + 1]).is_err());
        assert_eq!(Log::open(flash).unwrap().1, Some(text(299)));
    }

    /// The power goes after every single byte, one after the other.
    #[test]
    fn a_power_cut_leaves_the_old_one_or_the_new_one() {
        for before in [0, 1, 5, 9, 14] {
            let mut cut = 0;
            loop {
                let flash = Pretend::new(10);
                let (mut log, _) = Log::open(flash.clone()).unwrap();
                (1..=before).for_each(|number| log.save(&text(number)).unwrap());
                flash.0.lock().unwrap().power = cut;
                let saved = log.save(b"the new one").is_ok();
                flash.0.lock().unwrap().power = usize::MAX;
                let (mut log, found) = Log::open(flash.clone()).unwrap();
                let old = (before > 0).then(|| text(before));
                let new = found.as_deref() == Some(b"the new one");
                assert!(new || !saved && found == old, "{before} before, power for {cut} bytes");
                log.save(b"after it").unwrap();
                assert_eq!(Log::open(flash).unwrap().1.unwrap(), b"after it");
                if saved {
                    break;
                }
                cut += 1;
            }
            assert!(cut > 60);
        }
    }

    #[test]
    fn blocks_that_are_worn_out_are_passed_over() {
        let flash = Pretend::new(10);
        flash.0.lock().unwrap().worn = vec![0, 3, 4, 9];
        let (mut log, _) = Log::open(flash.clone()).unwrap();
        for number in 1..60 {
            log.save(&text(number % 6)).unwrap();
            assert_eq!(Log::open(flash.clone()).unwrap().1, Some(text(number % 6)));
        }
        flash.0.lock().unwrap().worn = (0..10).collect();
        assert!(log.save(b"x").is_err());
        assert_eq!(Log::open(flash.clone()).unwrap().1, Some(text(59 % 6)), "the last one is still there");
        // Only the block that holds the last one still works, and it is not given up for a new one.
        let holds = |block: &u32| log.last.start / BLOCK <= *block && *block <= (log.last.end - 1) / BLOCK;
        flash.0.lock().unwrap().worn = (0..10).filter(|block| !holds(block)).collect();
        let (mut log, _) = Log::open(flash.clone()).unwrap();
        assert!(log.save(b"x").is_err());
        assert_eq!(Log::open(flash).unwrap().1, Some(text(59 % 6)));
    }
}

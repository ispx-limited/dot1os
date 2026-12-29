//! The one packet of NTP version 4 (RFC 5905, 7.3), both ways. It always has the same size, and
//! nothing in it says how long something else is.

use std::time::Duration;

pub const SIZE: usize = 48;
/// From 1900, where NTP begins, to 1970.
const TO_1970: u64 = 2_208_988_800;
/// A server that may be more wrong than this is of no use to us.
const FARTHEST: Duration = Duration::from_secs(1);

/// What a server says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Answer {
    Time(Stamps),
    /// It wants to be asked less often.
    LessOften,
    /// It does not want to be asked by us.
    Never,
}

/// When the question came to the server and when its answer left, by its clock, in seconds since
/// 1900 with 32 bits for the parts of one. The seconds start again in 2036.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stamps {
    pub came: u64,
    pub left: u64,
    /// How wrong it may be itself.
    pub error: Duration,
}

/// How far our clock is from the right time, in nanoseconds, and how wrong that may be. It is
/// more than nothing if our clock is behind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub offset: i64,
    pub error: i64,
}

/// `secret` is in the place of our own time. The server repeats it, so whoever did not see the
/// question cannot answer it, and nobody learns what our clock says.
pub fn question(secret: u64) -> [u8; SIZE] {
    let mut out = [0; SIZE];
    // Version 4, from a client.
    out[0] = 4 << 3 | 3;
    out[40..].copy_from_slice(&secret.to_be_bytes());
    out
}

/// Reads the answer to the question with this secret. Anything else is `None`.
pub fn read(bytes: &[u8], secret: u64) -> Option<Answer> {
    let bytes = <&[u8; SIZE]>::try_from(bytes).ok()?;
    let long = |at: usize| bytes[at..at + 8].iter().fold(0, |all, byte| all << 8 | u64::from(*byte));
    let short = |at: usize| {
        let parts = bytes[at..at + 4].iter().fold(0, |all, byte| all << 8 | u64::from(*byte));
        Duration::from_nanos((parts * 1_000_000_000) >> 16)
    };
    // Version 4, from a server.
    if bytes[0] & 0b11_1111 != 4 << 3 | 4 || long(24) != secret {
        return None;
    }
    let (is_set, layer) = (bytes[0] >> 6 != 3, bytes[1]);
    if layer == 0 {
        return match &bytes[12..16] {
            b"RATE" => Some(Answer::LessOften),
            b"DENY" | b"RSTR" => Some(Answer::Never),
            _ => None,
        };
    }
    let stamps = Stamps { came: long(32), left: long(40), error: short(4) / 2 + short(8) };
    let good = is_set && layer < 16 && stamps.came != 0 && stamps.left != 0 && stamps.error <= FARTHEST;
    good.then_some(Answer::Time(stamps))
}

impl Stamps {
    /// `heard` is what our clock said when the answer came, and `took` how long that was after the
    /// question, by a clock that nobody sets. `None` if the server says that it had it for longer.
    pub fn sample(&self, heard: Duration, took: Duration) -> Option<Sample> {
        let ours =
            (heard.as_secs().wrapping_add(TO_1970) << 32) | ((u64::from(heard.subsec_nanos()) << 32) / 1_000_000_000);
        // Both turn over in 2036 at the same moment, so what is between them is right (RFC 5905, 6).
        let kept = nanos(self.left.wrapping_sub(self.came) as i64);
        let way = i64::try_from(took.as_nanos()).ok()?.checked_sub(kept).filter(|way| kept >= 0 && *way >= 0)?;
        let apart = nanos(self.left.wrapping_sub(ours) as i64);
        Some(Sample { offset: apart + way / 2, error: way / 2 + self.error.as_nanos() as i64 })
    }
}

/// From parts of 2 to the power of 32. A second has fewer nanoseconds than that, so it always fits.
fn nanos(parts: i64) -> i64 {
    ((i128::from(parts) * 1_000_000_000) >> 32) as i64
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const SECRET: u64 = 0x0102_0304_0506_0708;

    /// What a server says whose clock has these seconds since 1970, and which answers at once.
    pub fn answer(seconds: u64) -> [u8; SIZE] {
        let mut out = [0; SIZE];
        (out[0], out[1]) = (4 << 3 | 4, 2);
        out[24..32].copy_from_slice(&SECRET.to_be_bytes());
        let stamp = (seconds.wrapping_add(TO_1970) << 32).to_be_bytes();
        out[32..40].copy_from_slice(&stamp);
        out[40..].copy_from_slice(&stamp);
        out
    }

    fn offset(theirs: u64, ours: u64) -> i64 {
        let Some(Answer::Time(stamps)) = read(&answer(theirs), SECRET) else { panic!("it is a good answer") };
        stamps.sample(Duration::from_secs(ours), Duration::ZERO).unwrap().offset / 1_000_000_000
    }

    #[test]
    fn a_question_says_nothing_about_us() {
        let sent = question(SECRET);
        assert_eq!((sent[0], &sent[1..40], &sent[40..]), (0x23, &[0; 39][..], &SECRET.to_be_bytes()[..]));
    }

    #[test]
    fn only_a_server_that_was_asked_and_knows_the_time_counts() {
        let good = answer(1_800_000_000);
        assert!(matches!(read(&good, SECRET), Some(Answer::Time(_))));
        assert_eq!(read(&good, SECRET + 1), None, "it was not asked this");
        for (what, at, value) in [
            ("version 3", 0, 3 << 3 | 4),
            ("from a client", 0, 4 << 3 | 3),
            ("its clock is not set", 0, 3 << 6 | 4 << 3 | 4),
            ("too far from a real clock", 1, 16),
            ("256 s wrong", 8, 1),
        ] {
            let mut bad = good;
            bad[at] = value;
            assert_eq!(read(&bad, SECRET), None, "{what}");
        }
        let mut bad = good;
        bad[40..].fill(0);
        assert_eq!(read(&bad, SECRET), None, "no time at all");
        assert!((0..SIZE).all(|end| read(&good[..end], SECRET).is_none()), "cut short");
        assert_eq!(read(&[&good[..], &[0]].concat(), SECRET), None, "too long");
    }

    #[test]
    fn a_server_can_ask_for_peace_and_nobody_else_can() {
        let mut said = answer(0);
        for (word, meaning) in [(b"RATE", Some(Answer::LessOften)), (b"DENY", Some(Answer::Never)), (b"INIT", None)] {
            said[1] = 0;
            said[12..16].copy_from_slice(word);
            assert_eq!(read(&said, SECRET), meaning);
            assert_eq!(read(&said, 9), None, "from somebody who did not see the question");
        }
    }

    #[test]
    fn the_way_there_and_back_is_taken_out() {
        let half = 1 << 31;
        let at = |seconds: u64| (seconds + TO_1970) << 32;
        // It took 3 s, of which the server had it for 1. So it left there a second before it came here.
        let stamps = Stamps { came: at(1000) + half, left: at(1001) + half, error: Duration::from_millis(10) };
        let sample = stamps.sample(Duration::from_secs(1000), Duration::from_secs(3)).unwrap();
        assert_eq!(sample, Sample { offset: 2_500_000_000, error: 1_010_000_000 });
        assert_eq!(stamps.sample(Duration::from_secs(1000), Duration::from_millis(900)), None, "longer than it took");
        let back = Stamps { came: stamps.left, left: stamps.came, ..stamps };
        assert_eq!(back.sample(Duration::from_secs(1000), Duration::from_secs(3)), None, "before it came");
    }

    /// The seconds of NTP are of 32 bits, and start again on 7 February 2036.
    #[test]
    fn it_goes_on_after_2036() {
        let turn = (1u64 << 32) - TO_1970;
        assert_eq!(offset(turn + 10, turn - 10), 20);
        assert_eq!(offset(turn - 10, turn + 10), -20);
        assert_eq!(offset(turn + 1_000_000_000, 1_800_000_000), (turn + 1_000_000_000 - 1_800_000_000) as i64);
    }
}

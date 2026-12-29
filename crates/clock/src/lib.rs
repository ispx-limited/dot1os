//! The clock of the kernel. It knows whether it is right, so every process can ask it, and nobody
//! has to guess that from the year. This holds the calls and nothing else: what the time is, and
//! whom to believe, is in `time`, which has no unsafe code.

use rustix::time::{ClockId, Timespec, clock_settime};
use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The most that `steer` takes, which is what the kernel does.
pub const MOST_TO_STEER: Duration = Duration::from_millis(500);

/// What it says, since 1970, right or not.
pub fn read() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// Since the machine started, in whole seconds. It is the same for every process, and nobody can set it.
pub fn running() -> Duration {
    let text = std::fs::read_to_string("/proc/uptime").unwrap_or_default();
    Duration::from_secs(text.split('.').next().and_then(|seconds| seconds.parse().ok()).unwrap_or(0))
}

/// Whether somebody set it and it is still right. The kernel stops believing so by itself, when it
/// was not told for some hours.
pub fn is_right() -> bool {
    call(|_| {}).is_ok_and(|now| now.status & libc::STA_UNSYNC == 0)
}

/// Sets it at once. It does not count as right until `steer` says so.
pub fn jump(to: Duration) -> io::Result<()> {
    let to = Timespec { tv_sec: to.as_secs() as _, tv_nsec: to.subsec_nanos() as _ };
    Ok(clock_settime(ClockId::Realtime, to)?)
}

/// It is right but for `offset`, in microseconds. The kernel moves it there little by little, and learns from it how fast
/// the clock runs. `every` is how often this is said, as a power of two in seconds, and `error` how
/// wrong the offset may be.
pub fn steer(offset: i64, every: u8, error: Duration) -> io::Result<()> {
    let most = MOST_TO_STEER.as_micros() as i64;
    call(|to| {
        to.modes = libc::ADJ_OFFSET | libc::ADJ_TIMECONST | libc::ADJ_STATUS | libc::ADJ_MAXERROR | libc::ADJ_ESTERROR;
        to.status = libc::STA_PLL;
        to.offset = offset.clamp(-most, most) as _;
        // The kernel adds the four again.
        to.constant = every.saturating_sub(4).into();
        to.maxerror = micros(error);
        to.esterror = micros(error);
    })
    .map(drop)
}

/// The same for more than `steer` takes. It moves half a second in a quarter of an hour, and
/// learns nothing from it.
pub fn creep(offset: i64) -> io::Result<()> {
    call(|to| {
        to.modes = libc::ADJ_OFFSET_SINGLESHOT;
        to.offset = offset as _;
    })
    .map(drop)
}

/// Nothing new was heard, and it is wrong by this at most.
pub fn still_right(error: Duration) -> io::Result<()> {
    call(|to| {
        to.modes = libc::ADJ_STATUS | libc::ADJ_MAXERROR;
        to.status = libc::STA_PLL;
        to.maxerror = micros(error);
    })
    .map(drop)
}

/// Nobody can say any more that it is right.
pub fn not_right() -> io::Result<()> {
    call(|to| {
        to.modes = libc::ADJ_STATUS;
        to.status = libc::STA_UNSYNC;
    })
    .map(drop)
}

fn micros(time: Duration) -> libc::c_long {
    time.as_micros().min(16_000_000) as _
}

/// Changes what `set` says, which needs `CAP_SYS_TIME`, and reads how it is, which needs nothing.
#[allow(unsafe_code)]
fn call(set: impl FnOnce(&mut libc::timex)) -> io::Result<libc::timex> {
    // SAFETY: `timex` is numbers and nothing else, and zero is a value of each.
    let mut timex = unsafe { std::mem::zeroed::<libc::timex>() };
    set(&mut timex);
    // SAFETY: the pointer is to a whole `timex` that nobody else has, and the call keeps none of it.
    if unsafe { libc::adjtimex(&mut timex) } < 0 { Err(io::Error::last_os_error()) } else { Ok(timex) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing here sets a clock, because it would be that of whoever runs the tests.
    #[test]
    fn it_is_read_without_any_right() {
        let now = call(|_| {}).unwrap();
        assert_eq!(is_right(), now.status & libc::STA_UNSYNC == 0);
        // What the kernel has beside it is the same clock, so every field is where it should be.
        assert!((now.time.tv_sec as i64 - read().as_secs() as i64).abs() <= 1);
        assert!(now.tick > 0 && now.tolerance > 0);
        let before = running();
        assert!(running() >= before && before > Duration::ZERO);
    }
}

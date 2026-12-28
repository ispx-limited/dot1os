//! How fast is this processor, at what dot1os does? The same program runs on a
//! real router and on the emulated one, and the profiles in `image/routers`
//! are set so that the two agree.

use dot1os_bus::{Hear, receive, send};
use std::collections::BTreeMap;
use std::hint::black_box;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const FOR: Duration = Duration::from_millis(400);

/// How often `work` runs in a second. The best of five, because a router has
/// other things to do as well.
fn rate(mut work: impl FnMut()) -> f64 {
    let mut best = 0f64;
    for _ in 0..5 {
        let (started, mut done) = (Instant::now(), 0u32);
        while started.elapsed() < FOR {
            work();
            done += 1;
        }
        best = best.max(f64::from(done) / started.elapsed().as_secs_f64());
    }
    best
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("nothing") {
        return;
    }
    let values = (0..40).map(|n| (format!("Device.WiFi.SSID.{n}.Status"), Some("Up".to_string())));
    let message = Hear::Changed { values: values.collect::<BTreeMap<_, _>>() };

    // Arithmetic that cannot be done ahead of time.
    let mut seed = 1u32;
    let sums = rate(|| {
        for _ in 0..10_000 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
        }
        black_box(seed);
    });
    println!("arithmetic {:.0} million steps a second", sums * 10_000.0 / 1e6);

    let mut wire = Vec::new();
    let words = rate(|| {
        wire.clear();
        send(&mut wire, black_box(&message)).unwrap();
        black_box(receive::<Hear>(&mut wire.as_slice()).unwrap());
    });
    println!("messages {words:.0} written and read a second");

    let (mut here, mut there) = UnixStream::pair().unwrap();
    std::thread::spawn(move || {
        while let Ok(message) = receive::<Hear>(&mut there) {
            if send(&mut there, &message).is_err() {
                break;
            }
        }
    });
    let small = Hear::Changed { values: BTreeMap::new() };
    let trips = rate(|| {
        send(&mut here, &small).unwrap();
        black_box(receive::<Hear>(&mut here).unwrap());
    });
    println!("bus {trips:.0} round trips a second");

    // As the only program in an emulated router there is no /proc to ask.
    let program = std::env::current_exe().unwrap_or_else(|_| "/init".into());
    let starts = rate(|| {
        Command::new(&program).arg("nothing").stdin(Stdio::null()).status().unwrap();
    });
    println!("programs {starts:.0} started and ended a second");
}

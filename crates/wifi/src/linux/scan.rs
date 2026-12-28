//! Listens for the access points of others, before a radio starts. It takes some seconds, so
//! it is in a thread of its own.

use super::kernel::{Found, Kernel, channel};
use crate::neighbours::{Heard, Neighbour};
use dot1os_net::{Netlink, attributes, number};
use std::io;
use std::time::Duration;

/// No radio needs this long to listen on all of its channels.
const LONGEST: Duration = Duration::from_secs(15);

/// The port that a radio listens with. It is gone afterwards.
pub fn port(radio: &Found) -> String {
    format!("look{}-{}", radio.device, radio.part.unwrap_or(0))
}

/// Listens on these frequencies, in MHz.
pub fn listen(radio: &Found, frequencies: &[u32]) -> io::Result<Heard> {
    let (kernel, name) = (Kernel::open()?, port(radio));
    kernel.add_listener(radio, &name)?;
    let index = number(&name)?;
    let heard = Netlink::open()?.up(index).and_then(|()| kernel.scan(index, frequencies, LONGEST));
    // Also when it did not work, or it would be in the way of the access point.
    kernel.remove_interface(index)?;
    heard
}

/// One access point, from what the kernel keeps of its beacon. Anybody can send one, so
/// nothing in it is taken as right.
pub fn neighbour(about: &[u8]) -> Option<Neighbour> {
    let find = |wanted: u16| attributes(about).find(|(kind, _)| *kind == wanted).map(|(_, value)| value);
    let whole = |value: &[u8]| Some(u32::from_ne_bytes(value.get(..4)?.try_into().ok()?));
    let own = channel(whole(find(2)?)?)?;
    // In hundredths of a dBm, or from 0 to 100 by a driver that knows no better.
    let signal = match (find(7).and_then(whole), find(8)) {
        (Some(signal), _) => signal as i32 / 100,
        (_, Some(part)) => i32::from(*part.first()?).min(100) * 7 / 10 - 100,
        _ => return None,
    };
    let covers = find(6).or(find(11)).and_then(|elements| wide(elements, own)).unwrap_or((own, own));
    Some(Neighbour { covers, signal })
}

/// The first and the last channel that it covers, if it says that it is wider than 20 MHz.
fn wide(elements: &[u8], own: u32) -> Option<(u32, u32)> {
    let find = |wanted: u8| all(elements).find(|(kind, _)| *kind == wanted).map(|(_, value)| value);
    // The fifth generation says where the middle is: of 80 MHz, and of 160 if there is a second one.
    if let Some([width, middle, second, ..]) = find(192)
        && *width > 0
    {
        let (middle, second) = (u32::from(*middle), u32::from(*second));
        let (middle, half) = if second.abs_diff(middle) == 8 { (second, 14) } else { (middle, 6) };
        let ends = (middle.checked_sub(half)?, middle + half);
        return (ends.0..=ends.1).contains(&own).then_some(ends);
    }
    // The fourth says on which side the other half is.
    match find(61)?.get(1)? & 3 {
        1 => Some((own, own + 4)),
        3 => Some((own.checked_sub(4)?, own)),
        _ => None,
    }
}

/// The elements of a beacon: a number, a length and as many bytes.
fn all(mut rest: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    std::iter::from_fn(move || {
        let [kind, length, ..] = *rest else { return None };
        let end = 2 + usize::from(length);
        let value = rest.get(2..end)?;
        rest = &rest[end..];
        Some((kind, value))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot1os_net::attribute;

    fn about(frequency: u32, signal: i32, elements: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        attribute(&mut out, 2, &frequency.to_ne_bytes());
        attribute(&mut out, 6, elements);
        attribute(&mut out, 7, &(signal * 100).to_ne_bytes());
        out
    }

    #[test]
    fn a_beacon_says_how_wide_it_is() {
        let covers = |frequency, elements: &[u8]| neighbour(&about(frequency, -61, elements)).unwrap().covers;
        // Its name first, as in all of them.
        let ht = |side: u8| [&[0, 2, b'h', b'i', 61, 22, 1, side][..], &[0; 20]].concat();
        assert_eq!(covers(2412, &ht(0)), (1, 1));
        assert_eq!(covers(2412, &ht(5)), (1, 5));
        assert_eq!(covers(2462, &ht(7)), (7, 11));
        assert_eq!(covers(5180, &[&ht(1)[..], &[192, 5, 1, 42, 0, 0, 0]].concat()), (36, 48));
        assert_eq!(covers(5180, &[&ht(1)[..], &[192, 5, 1, 42, 50, 0, 0]].concat()), (36, 64));
        // Nonsense is a narrow one.
        for wrong in [&[192, 5, 1, 200, 0, 0, 0][..], &[192, 5, 1, 2, 0, 0, 0], &[61, 200, 1], &[61, 1, 1], &[61]] {
            assert_eq!(covers(5180, wrong), (36, 36), "{wrong:?}");
        }
        assert_eq!(neighbour(&about(2412, -61, &[])).unwrap().signal, -61);
        assert_eq!(neighbour(&[]), None);
    }
}

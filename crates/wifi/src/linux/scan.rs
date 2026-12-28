//! Listens for the access points of others, before a radio starts and when somebody asks. It
//! takes some seconds, so it is in a thread of its own.

use super::kernel::{Found, Kernel, channel};
use crate::hardware::Channel;
use crate::neighbours::{Heard, Neighbour};
use dot1os_net::{Netlink, attributes, number};
use dot1os_sdk::Mac;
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
    let mut heard = heard?;
    for neighbour in &mut heard.neighbours {
        // The same number can be in several bands, and only the one that was listened to counts.
        let band = radio.bands.iter().find(|band| {
            let same = |(frequency, about): &(u32, Channel)| {
                about.number == neighbour.channel && frequencies.contains(frequency)
            };
            band.channels.iter().any(same)
        });
        neighbour.band = band.map(|band| band.name()).unwrap_or_default();
    }
    Ok(heard)
}

/// One access point, from what the kernel keeps of its beacon. Anybody can send one, so
/// nothing in it is taken as right.
pub fn neighbour(about: &[u8]) -> Option<Neighbour> {
    let find = |wanted: u16| attributes(about).find(|(kind, _)| *kind == wanted).map(|(_, value)| value);
    let whole = |value: &[u8]| Some(u32::from_ne_bytes(value.get(..4)?.try_into().ok()?));
    let half = |value: &[u8]| Some(u16::from_ne_bytes(value.get(..2)?.try_into().ok()?));
    let frequency = whole(find(2)?)?;
    let own = channel(frequency)?;
    // In hundredths of a dBm, or from 0 to 100 by a driver that knows no better.
    let signal = match (find(7).and_then(whole), find(8)) {
        (Some(signal), _) => signal as i32 / 100,
        (_, Some(part)) => i32::from(*part.first()?).min(100) * 7 / 10 - 100,
        _ => return None,
    };
    let elements = find(6).or(find(11)).unwrap_or_default();
    let has = |wanted: u8| all(elements).any(|(kind, _)| kind == wanted);
    let has_new = |wanted: u8| all(elements).any(|(kind, value)| kind == 255 && value.first() == Some(&wanted));
    let is_6 = (5945..7200).contains(&frequency);
    let mut standards = match frequency {
        2400..2500 => vec!["g"],
        5000..5945 => vec!["a"],
        _ => Vec::new(),
    };
    let newer = [(has(45), "n"), (has(191), "ac"), (has_new(35), "ax"), (has_new(108), "be")];
    standards.extend(newer.into_iter().filter(|(has, _)| *has).map(|(_, name)| name));
    let covers = wide(elements, own).unwrap_or((own, own));
    // The seventh generation has a place of its own for 320 MHz, which is not read here.
    let width = (!is_6 || !standards.contains(&"be")).then_some((covers.1 - covers.0) / 4 * 20 + 20);
    let name = all(elements).find(|(kind, _)| *kind == 0).map(|(_, name)| name).unwrap_or_default();
    Some(Neighbour {
        mac: Mac(find(1).and_then(|mac| mac.try_into().ok()).unwrap_or_default()),
        name: String::from_utf8_lossy(name).trim_matches('\0').chars().take(32).collect(),
        band: String::new(),
        channel: own,
        covers,
        signal,
        width,
        standards,
        security: security(elements, find(5).and_then(half).is_some_and(|can| can & 0x10 != 0)),
        beacons: find(4).and_then(half).unwrap_or(0).into(),
    })
}

/// What it asks of whoever joins. `locked` is that it encrypts at all, which is all that the
/// first generation says.
fn security(elements: &[u8], locked: bool) -> &'static str {
    let old = all(elements).any(|(kind, value)| kind == 221 && value.starts_with(&[0, 0x50, 0xf2, 1]));
    let newer = all(elements).find(|(kind, _)| *kind == 48).map(|(_, value)| ways(value).unwrap_or_default());
    let Some(ways) = newer else {
        return if old {
            "WPA"
        } else if locked {
            "WEP"
        } else {
            "None"
        };
    };
    // The numbers that the standard has for each way.
    let has = |wanted: &[u8]| ways.iter().any(|way| wanted.contains(way));
    let (password, newest) = (has(&[2, 4, 6]), has(&[8, 9, 24, 25]));
    match (password, newest) {
        (true, true) => "WPA2-PSK-WPA3-SAE",
        (false, true) => "WPA3-SAE",
        (true, false) if old => "WPA-WPA2",
        (true, false) => "WPA2",
        _ if has(&[18]) => "OWE",
        _ if has(&[12, 13]) => "WPA3-Enterprise",
        _ if old => "WPA-WPA2-Enterprise",
        _ => "WPA2-Enterprise",
    }
}

/// The ways to join, from what it says of its security.
fn ways(value: &[u8]) -> Option<Vec<u8>> {
    let count = |at: usize| Some(usize::from(u16::from_le_bytes(value.get(at..at + 2)?.try_into().ok()?)));
    // A version, a cipher for all, and a list of ciphers come first.
    let at = 8 + 4 * count(6)?;
    let listed = value.get(at + 2..)?.as_chunks::<4>().0;
    let ours = listed.iter().take(count(at)?).filter(|way| way.starts_with(&[0, 0x0f, 0xac]));
    Some(ours.map(|way| way[3]).collect())
}

/// The first and the last channel that it covers, if it says that it is wider than 20 MHz.
fn wide(elements: &[u8], own: u32) -> Option<(u32, u32)> {
    let find = |wanted: u8| all(elements).find(|(kind, _)| *kind == wanted).map(|(_, value)| value);
    // By the middle, and how far it reaches to each side.
    let around = |middle: u8, reach: u32| {
        let ends = (u32::from(middle).checked_sub(reach)?, u32::from(middle) + reach);
        (ends.0..=ends.1).contains(&own).then_some(ends)
    };
    // The fifth generation says where the middle is: of 80 MHz, and of 160 if there is a second one.
    if let Some([width, middle, second, ..]) = find(192)
        && *width > 0
    {
        return if second.abs_diff(*middle) == 8 { around(*second, 14) } else { around(*middle, 6) };
    }
    // In 6 GHz it is the sixth, behind parts that may be there or not.
    let sixth = all(elements).find(|(kind, value)| *kind == 255 && value.first() == Some(&36)).map(|(_, value)| value);
    if let Some(value) = sixth
        && let Some([_, second, third]) = value.get(1..4)
        && third & 2 != 0
    {
        let at = 7 + if second & 0x40 != 0 { 3 } else { 0 } + usize::from(second >> 7);
        let [_, control, middle, second, ..] = *value.get(at..)? else { return None };
        return match control & 3 {
            1 => around(middle, 2),
            2 => around(middle, 6),
            3 => around(second, 14),
            _ => None,
        };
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
        // 6 GHz: 80 MHz around channel 39, and the same behind a part that is not always there.
        let sixth = [255, 12, 36, 0, 0, 2, 0, 0, 0, 37, 2, 39, 0, 0];
        assert_eq!(covers(6135, &sixth), (33, 45));
        let longer = [255, 15, 36, 0, 0x40, 2, 0, 0, 0, 9, 9, 9, 37, 2, 39, 0, 0];
        assert_eq!(covers(6135, &longer), (33, 45));
        assert_eq!(neighbour(&about(2412, -61, &[])).unwrap().signal, -61);
        assert_eq!(neighbour(&[]), None);
    }

    #[test]
    fn a_beacon_says_who_it_is_and_what_it_asks() {
        let rsn = |ways: &[u8]| {
            let mut out = vec![1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, ways.len() as u8, 0];
            ways.iter().for_each(|way| out.extend([0, 0x0f, 0xac, *way]));
            [&[48, out.len() as u8][..], &out].concat()
        };
        let old = [221, 6, 0, 0x50, 0xf2, 1, 1, 0];
        for (elements, wanted) in [
            (rsn(&[2]), "WPA2"),
            (rsn(&[2, 6, 8]), "WPA2-PSK-WPA3-SAE"),
            (rsn(&[8]), "WPA3-SAE"),
            (rsn(&[1]), "WPA2-Enterprise"),
            (rsn(&[18]), "OWE"),
            ([&rsn(&[2])[..], &old].concat(), "WPA-WPA2"),
            (old.to_vec(), "WPA"),
            (vec![], "None"),
            (vec![48, 3, 1, 0, 0], "WPA2-Enterprise"),
        ] {
            assert_eq!(security(&elements, false), wanted);
        }
        assert_eq!(security(&[], true), "WEP");
        let found = neighbour(&about(5180, -61, &[0, 2, b'h', b'i', 45, 0, 191, 0, 255, 1, 35])).unwrap();
        assert_eq!((found.name.as_str(), found.channel, found.width), ("hi", 36, Some(20)));
        assert_eq!(found.standards, ["a", "n", "ac", "ax"]);
    }
}

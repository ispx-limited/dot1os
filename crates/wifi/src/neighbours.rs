//! Which channel is best, by who else is on the air. It touches nothing, so that any back end
//! can use it, and it can be tested with neighbours that do not exist.

use crate::hardware::Band;
use crate::plan::block;
use dot1os_sdk::Mac;
use std::collections::BTreeMap;

/// An access point of somebody else.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Neighbour {
    pub mac: Mac,
    /// Empty if it does not tell its name.
    pub name: String,
    pub band: String,
    pub channel: u32,
    /// The channels at the ends of what it covers. The same for one that is 20 MHz wide.
    pub covers: (u32, u32),
    /// How loud it is here, in dBm.
    pub signal: i32,
    /// In MHz, if it can be told.
    pub width: Option<u32>,
    pub standards: Vec<&'static str>,
    /// What somebody has to know or be to join, as TR-181 calls it.
    pub security: &'static str,
    /// How far apart its beacons are, in units of 1.024 ms.
    pub beacons: u32,
}

/// What a radio heard while it listened.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Heard {
    pub neighbours: Vec<Neighbour>,
    /// How much of the time each channel was in use, in percent, by anything. Not every radio says.
    pub busy: BTreeMap<u32, u32>,
}

/// Below this nobody is in the way.
const FAINT: i32 = -95;
/// Nobody counts for more than one at -30 dBm, which is in the same room.
const LOUD: i32 = -30;

/// The channels to choose from when nobody asked for one: those where it need not listen for
/// radar for a minute first. Where channels lie over each other, only those that do not: 1, 6
/// and 11. The one at the far end, which is often the emptiest, is heard badly because radios
/// hold back there. `every` leaves out those where devices do not look for a network.
pub fn choices(band: &Band, every: impl Fn(u32) -> bool) -> Vec<u32> {
    let first = band.channels.first().map_or(1, |channel| channel.number);
    let apart = |number: u32| !band.overlapping || number <= first + 10 && (number - first).is_multiple_of(5);
    let good = band.channels.iter().filter(|channel| channel.allowed && !channel.radar);
    good.map(|channel| channel.number).filter(|number| apart(*number) && every(*number)).collect()
}

/// How much less has to be in the way elsewhere before a radio that is on moves: a neighbour that can just be used.
const WORTH_IT: u32 = 20;

/// The best of these channels at this width, for a radio that is on this one. It stays where it is unless another one is
/// clearly better.
pub fn choose(band: &Band, choices: &[u32], width: u32, heard: &Heard, now: u32) -> Option<u32> {
    let heard = &Heard { neighbours: radios(&heard.neighbours), busy: heard.busy.clone() };
    let possible = choices.iter().filter_map(|channel| {
        let covers = block(band, *channel, width, true)?;
        // A wide channel is as bad as all of it. Its own 20 MHz count twice, because every
        // device uses them, and the rest only at their best.
        let all = covers.iter().map(|part| trouble(*part, heard)).sum::<u32>();
        Some((all + trouble(*channel, heard) + if *channel == now { 0 } else { WORTH_IT }, *channel))
    });
    possible.min_by_key(|(trouble, channel)| (*trouble, *channel != now)).map(|(_, channel)| channel)
}

/// One of each radio, the loudest. One that has several names sends as if it were several, and
/// takes the air of one. Their addresses differ in the first or the last byte.
fn radios(all: &[Neighbour]) -> Vec<Neighbour> {
    let mut radios = Vec::<Neighbour>::new();
    for one in all {
        let same = |other: &&mut Neighbour| other.channel == one.channel && other.mac.0[1..5] == one.mac.0[1..5];
        match radios.iter_mut().find(same) {
            Some(known) if known.signal < one.signal => *known = one.clone(),
            Some(_) => {}
            None => radios.push(one.clone()),
        }
    }
    radios
}

/// How much is in the way on 20 MHz around this channel.
fn trouble(channel: u32, heard: &Heard) -> u32 {
    // A channel of 20 MHz reaches two numbers to either side.
    let (low, high) = (i64::from(channel) - 2, i64::from(channel) + 2);
    let one = |neighbour: &Neighbour| {
        let (first, last) = neighbour.covers;
        let shared = high.min(i64::from(last) + 2) - low.max(i64::from(first) - 2);
        let loud = neighbour.signal.clamp(FAINT, LOUD) - FAINT;
        shared.clamp(0, 4) as u32 * loud as u32 / 4
    };
    heard.neighbours.iter().map(one).sum::<u32>() + heard.busy.get(&channel).copied().unwrap_or(0).min(100)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::Channel;

    fn band(numbers: impl IntoIterator<Item = u32>, overlapping: bool) -> Band {
        let channel = |number| Channel { number, allowed: true, radar: (52..=144).contains(&number) };
        Band { channels: numbers.into_iter().map(channel).collect(), overlapping, ..Band::default() }
    }

    fn heard(all: &[(u32, u32, i32)]) -> Heard {
        let one = |(index, (first, last, signal)): (usize, &(u32, u32, i32))| Neighbour {
            // Each is a radio of its own.
            mac: Mac([2, index as u8, 0, 0, 0, 1]),
            channel: *first,
            covers: (*first, *last),
            signal: *signal,
            ..Neighbour::default()
        };
        Heard { neighbours: all.iter().enumerate().map(one).collect(), ..Heard::default() }
    }

    #[test]
    fn it_keeps_away_from_the_neighbours() {
        let two = band(1..=13, true);
        let apart = choices(&two, |_| true);
        assert_eq!(apart, [1, 6, 11]);
        for (neighbours, best) in [
            (&[][..], 1),
            (&[(1, 1, -50)], 6),
            (&[(1, 1, -50), (6, 6, -80)], 11),
            // One that is loud is worse than two that are hardly heard.
            (&[(1, 1, -40), (6, 6, -88), (6, 6, -88), (11, 11, -60)], 6),
            // Between two channels, it is in the way of both.
            (&[(3, 3, -50)], 11),
            // As wide as 40 MHz, from 1 to 5.
            (&[(1, 5, -50)], 11),
            // Too faint to matter.
            (&[(1, 1, -97)], 1),
        ] {
            assert_eq!(choose(&two, &apart, 20, &heard(neighbours), 0), Some(best), "{neighbours:?}");
        }
    }

    /// As it was heard around a real home: five names of one access point on 6, and two others.
    #[test]
    fn one_radio_with_many_names_counts_once() {
        let two = band(1..=13, true);
        let mut heard = heard(&[(1, 1, -40), (6, 6, -50), (11, 11, -40)]);
        for first in [0x8a, 0x92, 0x8e, 0x96] {
            let mut name = heard.neighbours[1].clone();
            (name.mac.0[0], name.mac.0[5], name.signal) = (first, first, -51);
            heard.neighbours.push(name);
        }
        assert_eq!(choose(&two, &[1, 6, 11], 20, &heard, 0), Some(6));
        assert_eq!(radios(&heard.neighbours).iter().map(|one| one.signal).collect::<Vec<_>>(), [-40, -50, -40]);
        // Another radio on the same channel is one more.
        heard.neighbours.push(Neighbour { mac: Mac([2, 9, 9, 9, 9, 9]), ..heard.neighbours[1].clone() });
        assert_eq!(choose(&two, &[1, 6, 11], 20, &heard, 0), Some(1));
    }

    #[test]
    fn a_wide_channel_goes_where_all_of_it_is_quiet() {
        let five = band([36, 40, 44, 48, 52, 149, 153, 157, 161], false);
        let quick = choices(&five, |_| true);
        assert!(!quick.contains(&52), "it does not wait for radar");
        assert_eq!(choose(&five, &quick, 80, &heard(&[(44, 44, -50)]), 0), Some(149));
        // With somebody everywhere, its own part is where they are not.
        assert_eq!(choose(&five, &quick, 80, &heard(&[(36, 40, -50), (149, 161, -50)]), 0), Some(44));
        assert_eq!(choose(&five, &[], 80, &Heard::default(), 0), None);
    }

    /// A move is for something, because devices may lose a moment by it.
    #[test]
    fn a_radio_that_is_on_moves_only_to_a_clearly_better_channel() {
        let two = band(1..=13, true);
        let goes = |neighbours: &[(u32, u32, i32)]| choose(&two, &[1, 6, 11], 20, &heard(neighbours), 6);
        assert_eq!(goes(&[]), Some(6), "as good as the others");
        assert_eq!(goes(&[(6, 6, -90)]), Some(6), "somebody far away");
        assert_eq!(goes(&[(6, 6, -60)]), Some(1));
        assert_eq!(goes(&[(6, 6, -60), (1, 1, -50), (11, 11, -80)]), Some(11));
        assert_eq!(goes(&[(6, 6, -60), (1, 1, -60), (11, 11, -61)]), Some(6), "it is as bad everywhere");
    }

    #[test]
    fn a_high_five_ghz_radio_avoids_radar_and_picks_an_80_mhz_block() {
        let high = band([100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 149, 153, 157, 161, 165], false);
        let quick = choices(&high, |_| true);
        assert_eq!(quick, [149, 153, 157, 161, 165]);
        assert_eq!(choose(&high, &quick, 80, &Heard::default(), 0), Some(149));
        assert_eq!(choose(&high, &quick, 80, &heard(&[(149, 149, -50)]), 0), Some(153));
    }

    #[test]
    fn a_channel_that_is_busy_with_something_else_counts_too() {
        let two = band(1..=13, true);
        let busy = Heard { busy: [(1, 70), (6, 20), (11, 40)].into(), ..Heard::default() };
        assert_eq!(choose(&two, &[1, 6, 11], 20, &busy, 0), Some(6));
    }
}

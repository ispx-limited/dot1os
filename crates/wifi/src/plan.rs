//! From rows to what each radio should do, and which rows ask for what cannot be.
//!
//! It touches nothing, so it can be tested with radios that do not exist. What a radio can
//! do comes from the radio, and no name of a band means anything here.

use crate::hardware::{Band, Channel, Radio};
use dot1os_bus::rows::{follow, rows};
use std::collections::BTreeMap;

pub const RADIOS: &str = "Device.WiFi.Radio.";
pub const NAMES: &str = "Device.WiFi.SSID.";
pub const POINTS: &str = "Device.WiFi.AccessPoint.";

pub const WPA2: &str = "WPA2-Personal";
pub const WPA3: &str = "WPA3-Personal";
pub const BOTH: &str = "WPA3-Personal-Transition";

pub type Values = BTreeMap<String, String>;

/// What one radio should do.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OnAir {
    pub country: String,
    pub band: Band,
    /// Nothing leaves the choice to the back end.
    pub channel: Option<u32>,
    pub width: u32,
    pub standards: Vec<String>,
    pub networks: Vec<Network>,
}

/// One name on one radio.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Network {
    pub row: String,
    pub point: String,
    /// What Linux calls its port.
    pub device: String,
    pub mac: [u8; 6],
    pub name: String,
    pub shown: bool,
    pub isolated: bool,
    pub most: Option<u32>,
    /// The passwords. One that is not there is not a way in.
    pub wpa2: Option<String>,
    pub wpa3: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Wrong {
    pub why: String,
    /// It can never be, so a commit that asks for it is refused. The others are not ready,
    /// such as an access point whose password is still to come.
    pub never: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// By the row of the radio.
    pub radios: BTreeMap<String, OnAir>,
    /// By the row, and with the field where one is to blame.
    pub wrong: BTreeMap<String, Wrong>,
}

impl Plan {
    /// What is wrong with a row or one of its fields.
    pub fn wrong_with(&self, row: &str) -> Option<&Wrong> {
        self.wrong.range(row.to_string()..).next().filter(|(path, _)| path.starts_with(row)).map(|(_, wrong)| wrong)
    }
}

/// `now` is the country whose rules are in force. Only then do the radios know what is allowed.
pub fn draw(values: &Values, radios: &[Radio], now: &str) -> Plan {
    let mut drawing = Drawing { values, now, plan: Plan::default() };
    let rows = rows(values, RADIOS);
    let countries = rows.iter().filter_map(|row| country(drawing.get(row, "RegulatoryDomain"))).collect::<Vec<_>>();
    for row in &rows {
        if !drawing.yes(row, "Enable") {
            continue;
        }
        let Some(radio) = radios.iter().find(|radio| radio.row == *row) else {
            // Not there yet, or broken. Nothing can be said about what it is asked.
            continue;
        };
        if let Some(station) = drawing.radio(row, radio, countries.first()) {
            drawing.plan.radios.insert(row.clone(), station);
        }
    }
    drawing.networks(radios);
    drawing.plan
}

fn country(text: &str) -> Option<String> {
    let code = text.get(..2).filter(|code| code.bytes().all(|byte| byte.is_ascii_uppercase()))?;
    matches!(text.get(2..)?, "" | " " | "I" | "O").then(|| code.to_string())
}

struct Drawing<'a> {
    values: &'a Values,
    now: &'a str,
    plan: Plan,
}

impl Drawing<'_> {
    fn get(&self, row: &str, name: &str) -> &str {
        self.values.get(&format!("{row}{name}")).map_or("", String::as_str)
    }

    fn yes(&self, row: &str, name: &str) -> bool {
        matches!(self.get(row, name), "true" | "1")
    }

    fn never(&mut self, row: &str, field: &str, why: impl Into<String>) {
        self.plan.wrong.insert(format!("{row}{field}"), Wrong { why: why.into(), never: true });
    }

    fn not_yet(&mut self, row: &str, field: &str, why: impl Into<String>) {
        self.plan.wrong.insert(format!("{row}{field}"), Wrong { why: why.into(), never: false });
    }

    fn radio(&mut self, row: &str, radio: &Radio, first: Option<&String>) -> Option<OnAir> {
        let asked = self.get(row, "RegulatoryDomain");
        let Some(country) = country(asked) else {
            match asked {
                "" => self.not_yet(row, "RegulatoryDomain", "no country is set"),
                _ => self.never(row, "RegulatoryDomain", "a country is two capital letters, such as GB"),
            }
            return None;
        };
        if first.is_some_and(|first| *first != country) {
            self.never(row, "RegulatoryDomain", "all radios of a gateway are in one country");
            return None;
        }
        let names = radio.names();
        let asked = self.get(row, "OperatingFrequencyBand").to_string();
        let index = if asked.is_empty() { Some(0) } else { names.iter().position(|name| *name == asked) };
        let Some(band) = index.and_then(|index| radio.bands.get(index)) else {
            let why = format!("this radio has {} and not {asked}", names.join(" and "));
            self.never(row, "OperatingFrequencyBand", why);
            return None;
        };
        let can = &band.standards;
        let asked = self.get(row, "OperatingStandards");
        let asked = asked.split(',').map(str::trim).filter(|name| !name.is_empty()).collect::<Vec<_>>();
        if let Some(other) = asked.iter().find(|name| !can.iter().any(|has| has == *name)) {
            let why = format!("this radio has {} here and not {other}", can.join(", "));
            self.never(row, "OperatingStandards", why);
            return None;
        }
        let standards = can.iter().filter(|name| asked.is_empty() || asked.contains(&name.as_str())).cloned().collect();
        // Until its country is in force, a radio does not know what is allowed there.
        let known = self.now == country;
        let channel = match self.yes(row, "AutoChannelEnable") {
            true => None,
            false => {
                let number = self.get(row, "Channel").parse().unwrap_or(0);
                match band.channel(number) {
                    None => {
                        self.never(row, "Channel", format!("this radio has no channel {number} in this band"));
                        return None;
                    }
                    Some(channel) if known && !channel.allowed => {
                        self.never(row, "Channel", format!("channel {number} is not allowed in {country}"));
                        return None;
                    }
                    Some(_) => Some(number),
                }
            }
        };
        let width = self.width(row, band, channel, known)?;
        Some(OnAir { country, band: band.clone(), channel, width, standards, networks: Vec::new() })
    }

    fn width(&mut self, row: &str, band: &Band, channel: Option<u32>, known: bool) -> Option<u32> {
        let widths = &band.widths;
        let asked = self.get(row, "OperatingChannelBandwidth").to_string();
        if let Some(width) = asked.split("MHz").next().and_then(|width| width.parse::<u32>().ok()) {
            let fits = channel.is_none_or(|channel| block(band, channel, width, known).is_some());
            if !widths.contains(&width) || !fits {
                self.never(
                    row,
                    "OperatingChannelBandwidth",
                    format!("{asked} is not possible on this radio and channel"),
                );
                return None;
            }
            return Some(width);
        }
        let good = |width: &&u32| match channel {
            Some(channel) => block(band, channel, **width, known).is_some() && roomy(band, **width),
            None => roomy(band, **width) && fits_somewhere(band, **width, known),
        };
        Some(widths.iter().rev().find(good).copied().unwrap_or(20))
    }

    fn networks(&mut self, radios: &[Radio]) {
        let mut served = BTreeMap::<String, String>::new();
        for point in rows(self.values, POINTS) {
            let Some(name) = follow(self.values, self.get(&point, "SSIDReference")) else {
                self.not_yet(&point, "SSIDReference", "it is for no name");
                continue;
            };
            if let Some(other) = served.get(&name) {
                let why = format!("{} is there already", other.trim_end_matches('.'));
                self.never(&point, "SSIDReference", why);
                continue;
            }
            served.insert(name.clone(), point.clone());
            let radio = follow(self.values, self.get(&name, "LowerLayers"));
            let network = self.network(&point, &name, radio.as_deref());
            let (Some(network), Some(radio)) = (network, radio) else { continue };
            if !self.yes(&point, "Enable") || !self.yes(&name, "Enable") {
                continue;
            }
            let hardware = radios.iter().find(|one| one.row == radio);
            let (Some(station), Some(hardware)) = (self.plan.radios.get_mut(&radio), hardware) else { continue };
            if station.networks.len() >= hardware.most {
                let why = format!("this radio carries {} at most", hardware.most);
                self.never(&name, "LowerLayers", why);
                continue;
            }
            // An address of its own, that stays the same whatever happens to the others.
            let number =
                network.device.trim_start_matches(|letter: char| !letter.is_ascii_digit()).parse().unwrap_or(0);
            let free = (number..number + 64)
                .map(|number: u32| own_address(hardware.mac, number))
                .find(|mac| station.networks.iter().all(|other| other.mac != *mac));
            station.networks.push(Network { mac: free.unwrap_or(hardware.mac), ..network });
        }
        for name in rows(self.values, NAMES).into_iter().filter(|name| !served.contains_key(name)) {
            self.not_yet(&name, "", "it has no access point");
        }
        // The first one may be what holds the radio, so it is always the oldest.
        for station in self.plan.radios.values_mut() {
            station.networks.sort_by_key(|network| (network.device.len(), network.device.clone()));
        }
    }

    fn network(&mut self, point: &str, name: &str, radio: Option<&str>) -> Option<Network> {
        let text = self.get(name, "SSID").to_string();
        if text.len() > 32 {
            self.never(name, "SSID", "a name is 32 bytes at most");
            return None;
        }
        let security = format!("{point}Security.");
        let (key, sae) = (self.get(&security, "KeyPassphrase"), self.get(&security, "SAEPassphrase"));
        let (key, sae) = (key.to_string(), sae.to_string());
        for (field, password) in [("KeyPassphrase", &key), ("SAEPassphrase", &sae)] {
            if !password.is_empty() && !is_password(password) {
                self.never(&security, field, "a password is 8 to 63 plain letters, digits and signs");
                return None;
            }
        }
        // It is how access point programs tell a password from what else is said about it.
        if !key.is_empty() && !sae.is_empty() && key != sae && sae.contains('|') {
            self.never(&security, "SAEPassphrase", "beside another password it cannot have a | in it");
            return None;
        }
        let only_wpa3 = radio.and_then(|radio| self.plan.radios.get(radio)).is_some_and(|radio| radio.band.only_wpa3);
        let mode = self.get(&security, "ModeEnabled").to_string();
        if mode == WPA2 && only_wpa3 {
            self.never(&security, "ModeEnabled", "this band has WPA3 only");
            return None;
        }
        if text.is_empty() {
            self.not_yet(name, "SSID", "it has no name yet");
            return None;
        }
        if radio.is_none() {
            self.not_yet(name, "LowerLayers", "it is on no radio");
            return None;
        }
        // One password for both, unless there are two.
        let either = |one: &String, other: &String| if one.is_empty() { other.clone() } else { one.clone() };
        let wpa3 = (mode != WPA2).then(|| either(&sae, &key));
        let wpa2 = (mode == WPA2 || mode == BOTH && !only_wpa3).then(|| either(&key, &sae));
        if wpa2.iter().chain(&wpa3).any(String::is_empty) {
            self.not_yet(&security, "KeyPassphrase", "it has no password yet");
            return None;
        }
        Some(Network {
            row: name.into(),
            point: point.into(),
            device: device(name),
            mac: [0; 6],
            name: text,
            shown: self.yes(point, "SSIDAdvertisementEnabled"),
            isolated: self.yes(point, "IsolationEnable"),
            most: self.get(point, "MaxAllowedAssociations").parse().ok().filter(|most| *most > 0),
            wpa2,
            wpa3,
        })
    }
}

impl Band {
    pub fn channel(&self, number: u32) -> Option<&Channel> {
        self.channels.iter().find(|channel| channel.number == number)
    }
}

impl Radio {
    /// The names of its bands.
    pub fn names(&self) -> Vec<String> {
        self.bands.iter().map(|band| band.name.clone()).collect()
    }
}

/// What Linux calls the port of a name.
pub fn device(row: &str) -> String {
    format!("wifi{}", row.trim_end_matches('.').rsplit('.').next().unwrap_or_default())
}

fn is_password(text: &str) -> bool {
    (8..=63).contains(&text.len()) && text.bytes().all(|byte| (b' '..=b'~').contains(&byte))
}

/// An address that is ours to give, made from the one of the radio.
fn own_address(mut mac: [u8; 6], number: u32) -> [u8; 6] {
    mac[0] = (mac[0] ^ ((number % 64) as u8) << 2) & !1 | 2;
    mac
}

/// The channels of 20 MHz that a wider one covers, if all of them are there.
pub fn block(band: &Band, channel: u32, width: u32, known: bool) -> Option<Vec<u32>> {
    let good = |number: &u32| band.channel(*number).is_some_and(|channel| !known || channel.allowed);
    let there = |number: u32| band.channel(number).is_some();
    if width == 20 {
        return Some(vec![channel]).filter(|all| all.iter().all(good));
    }
    if band.overlapping {
        // The second half is on whichever side has room.
        let sides = [Some(channel + 4), channel.checked_sub(4)].into_iter().flatten();
        return (width == 40).then(|| sides.map(|side| vec![channel, side]).find(|both| both.iter().all(good)))?;
    }
    // Wide channels are counted from the first of a row of neighbours.
    let mut first = channel;
    while first > 4 && there(first - 4) {
        first -= 4;
    }
    let count = width / 20;
    let start = first + (channel - first) / (4 * count) * 4 * count;
    let all = (0..count).map(|index| start + 4 * index).collect::<Vec<_>>();
    all.iter().all(good).then_some(all)
}

fn fits_somewhere(band: &Band, width: u32, known: bool) -> bool {
    band.channels.iter().any(|channel| block(band, channel.number, width, known).is_some())
}

/// Whether this width is a good choice where nobody asked for one. Up to 80 MHz it is, unless
/// channels lie over each other. A wider one needs room for three, so that neighbours can
/// keep apart.
fn roomy(band: &Band, width: u32) -> bool {
    if width == 20 || width <= 80 && !band.overlapping {
        return true;
    }
    let allowed = band.channels.iter().filter(|channel| channel.allowed).map(|channel| channel.number);
    let mut places = allowed.filter_map(|channel| block(band, channel, width, true)).collect::<Vec<_>>();
    places.dedup();
    !band.overlapping && places.len() >= 3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn band(numbers: impl IntoIterator<Item = u32>, widths: &[u32], overlapping: bool) -> Band {
        let channel = |number| Channel { number, allowed: true, radar: false };
        let channels = numbers.into_iter().map(channel).collect();
        Band { channels, widths: widths.to_vec(), overlapping, ..Band::default() }
    }

    #[test]
    fn a_wide_channel_covers_its_neighbours() {
        let five = band([36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 149, 153, 157, 161], &[20, 40, 80, 160], false);
        for (channel, width, covers) in [
            (44, 40, Some(vec![44, 48])),
            (44, 80, Some(vec![36, 40, 44, 48])),
            (64, 160, Some(vec![36, 40, 44, 48, 52, 56, 60, 64])),
            (157, 80, Some(vec![149, 153, 157, 161])),
            (104, 80, None),
        ] {
            assert_eq!(block(&five, channel, width, true), covers, "{channel} at {width}");
        }
        let two = band(1..=13, &[20, 40], true);
        assert_eq!(block(&two, 1, 40, true), Some(vec![1, 5]));
        assert_eq!(block(&two, 13, 40, true), Some(vec![13, 9]));
    }

    #[test]
    fn the_width_that_nobody_asked_for_is_a_good_one() {
        let widest = |band: &Band| {
            let good = |width: &&u32| roomy(band, **width) && fits_somewhere(band, **width, true);
            band.widths.iter().rev().find(good).copied().unwrap_or(20)
        };
        // A radio with the low end of a band only, and one with all of it.
        assert_eq!(widest(&band([36, 40, 44, 48], &[20, 40, 80], false)), 80);
        assert_eq!(widest(&band((36..=64).step_by(4).chain((100..=144).step_by(4)), &[20, 40, 80, 160], false)), 80);
        assert_eq!(widest(&band((1..=93).step_by(4), &[20, 40, 80, 160, 320], false)), 160);
        assert_eq!(widest(&band((1..=233).step_by(4), &[20, 40, 80, 160, 320], false)), 320);
        assert_eq!(widest(&band(1..=13, &[20, 40], true)), 20);
        assert_eq!(widest(&band([36], &[20, 40, 80], false)), 20);
    }
}

//! Asks the kernel what each radio can do (nl80211). What it says is all that is known
//! about bands, channels and widths (decision 0021).

use super::scan::neighbour;
use crate::hardware::{Band, Channel, Radio};
use crate::neighbours::Heard;
use crate::objects::Device;
use dot1os_net::{Generic, NESTED, attribute, attributes};
use dot1os_sdk::{Gather, Mac, Number};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::time::Duration;

const GET_WIPHY: u8 = 1;
const GET_INTERFACE: u8 = 5;
const NEW_INTERFACE: u8 = 7;
const DELETE_INTERFACE: u8 = 8;
const GET_STATION: u8 = 17;
const SET_COUNTRY: u8 = 27;
const GET_COUNTRY: u8 = 31;
const GET_SCAN: u8 = 32;
const TRIGGER_SCAN: u8 = 33;
const SCAN_DONE: u8 = 34;
const SCAN_ABORTED: u8 = 35;
const GET_SURVEY: u8 = 50;

const WIPHY: u16 = 1;
const PORT: u16 = 3;
const PORT_NAME: u16 = 4;
const PORT_TYPE: u16 = 5;
const MAC: u16 = 6;
const STATION: u16 = 21;
const BANDS: u16 = 22;
const COUNTRY: u16 = 33;
const FREQUENCY: u16 = 38;
const SCAN_FREQUENCIES: u16 = 44;
const SCAN_NAMES: u16 = 45;
const NEIGHBOUR: u16 = 47;
const CIPHERS: u16 = 57;
const SURVEY: u16 = 84;
const ATTR_4ADDR: u16 = 83;
const COMBINATIONS: u16 = 120;
const WIDTH: u16 = 159;
const IN_PARTS: u16 = 174;
const MOST_STATIONS: u16 = 202;
const PARTS: u16 = 331;
const PARTS_OF_PORT: u16 = 333;

/// The kernel's numbers for a port that listens, as a client does, and for an access point.
const CLIENT: u32 = 2;
const ACCESS_POINT: u32 = 3;
const GCMP_256: u32 = 0x000f_ac09;

/// The kernel's numbers for bands.
pub const GHZ_2: u16 = 0;
pub const GHZ_5: u16 = 1;
pub const GHZ_6: u16 = 3;

/// A radio as the kernel has it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    /// The number of its device, which depends on the order in which they start.
    pub device: u32,
    /// Which one it is, where one device has several radios that work at the same time.
    pub part: Option<u32>,
    /// What Linux calls the device.
    pub name: String,
    pub place: String,
    pub mac: [u8; 6],
    pub bands: Vec<RawBand>,
    pub most: usize,
    pub most_stations: Option<u32>,
    pub gcmp_256: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawBand {
    pub kind: u16,
    /// Each channel, and its frequency in MHz.
    pub channels: Vec<(u32, Channel)>,
    /// What it can do in each generation of Wi-Fi, as the standard writes it. Nothing is a
    /// generation that it does not have.
    pub ht: Option<u16>,
    pub vht: Option<u32>,
    pub he: Option<Vec<u8>>,
    pub eht: Option<Vec<u8>>,
}

impl Found {
    pub fn radio(&self) -> Radio {
        Radio {
            row: String::new(),
            place: self.place.clone(),
            name: self.part.map_or(self.name.clone(), |part| format!("{}-radio{part}", self.name)),
            mac: self.mac,
            bands: self.bands.iter().map(RawBand::band).collect(),
            most: self.most,
            most_stations: self.most_stations,
        }
    }
}

impl RawBand {
    fn band(&self) -> Band {
        Band {
            name: self.name(),
            channels: self.channels.iter().map(|(_, channel)| *channel).collect(),
            standards: self.standards().into_iter().map(String::from).collect(),
            widths: self.widths(),
            overlapping: self.kind == GHZ_2,
            frequency: self.channels.first().map_or(0, |(frequency, _)| *frequency),
            only_wpa3: self.kind == GHZ_6,
        }
    }

    /// What TR-181 calls it. One that it has no name for is called by where it begins.
    pub fn name(&self) -> String {
        match self.kind {
            GHZ_2 => "2.4GHz".into(),
            GHZ_5 => "5GHz".into(),
            GHZ_6 => "6GHz".into(),
            _ => format!("{}GHz", self.channels.first().map_or(0, |(frequency, _)| frequency / 1000)),
        }
    }

    pub fn standards(&self) -> Vec<&'static str> {
        let legacy: &[&str] = match self.kind {
            GHZ_2 => &["b", "g"],
            GHZ_5 => &["a"],
            _ => &[],
        };
        // In the lowest band some radios have the fifth generation too, which the standard has not.
        let newer = [
            ("n", self.ht.is_some()),
            ("ac", self.vht.is_some() && self.kind != GHZ_2),
            ("ax", self.he.is_some()),
            ("be", self.eht.is_some()),
        ];
        legacy.iter().copied().chain(newer.into_iter().filter(|(_, has)| *has).map(|(name, _)| name)).collect()
    }

    /// How wide a channel can be, in MHz.
    pub fn widths(&self) -> Vec<u32> {
        let he = |bit: u8| self.he.as_ref().and_then(|he| he.first()).is_some_and(|first| first & bit != 0);
        let eht = |bit: u8| self.eht.as_ref().and_then(|eht| eht.first()).is_some_and(|first| first & bit != 0);
        let vht = self.vht.filter(|_| self.kind != GHZ_2);
        let low = self.kind == GHZ_2;
        [
            (20, true),
            (40, self.ht.is_some_and(|ht| ht & 2 != 0) || he(if low { 2 } else { 4 })),
            (80, vht.is_some() || !low && he(4)),
            (160, vht.is_some_and(|vht| vht >> 2 & 3 != 0) || !low && he(8)),
            (320, self.kind == GHZ_6 && eht(2)),
        ]
        .into_iter()
        .filter(|(_, can)| *can)
        .map(|(width, _)| width)
        .collect()
    }
}

/// A port that Linux made for a radio.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Interface {
    pub index: u32,
    pub name: String,
    pub device: u32,
    pub channel: Option<u32>,
    pub width: Option<u32>,
}

pub struct Kernel {
    radios: Generic,
}

impl Kernel {
    pub fn open() -> io::Result<Kernel> {
        Ok(Kernel { radios: Generic::open("nl80211")? })
    }

    pub fn radios(&self) -> io::Result<Vec<Found>> {
        let mut parts = Vec::new();
        // Without this the kernel leaves out what is too much for one answer.
        attribute(&mut parts, IN_PARTS, &[]);
        let mut radios = gather(&self.radios.list(GET_WIPHY, &parts)?);
        let mut seen = BTreeMap::<String, Vec<u32>>::new();
        radios.retain_mut(|radio| {
            // By its number, because its name can be changed.
            let folder = fs::read_dir("/sys/class/ieee80211").into_iter().flatten().filter_map(Result::ok);
            let folder = folder.map(|entry| entry.path()).find(|path| {
                let index = fs::read_to_string(path.join("index")).unwrap_or_default();
                index.trim().parse() == Ok(radio.device)
            });
            let Some(folder) = folder else { return false };
            let Some(place) = place(&folder) else { return false };
            radio.name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let mac = fs::read_to_string(folder.join("macaddress")).unwrap_or_default();
            radio.mac = Mac::parse(&mac).unwrap_or_default().0;
            // Some chips are two devices in one place.
            let devices = seen.entry(place.clone()).or_default();
            if !devices.contains(&radio.device) {
                devices.push(radio.device);
            }
            let count = devices.len();
            radio.place = if count > 1 { format!("{place}-{count}") } else { place };
            // And some are one device with several radios.
            if let Some(part) = radio.part {
                radio.place += &format!("-radio{part}");
            }
            true
        });
        Ok(radios)
    }

    /// The country whose rules are in force. `00` is the least that all of them allow.
    pub fn country(&self) -> io::Result<String> {
        let answers = self.radios.ask(GET_COUNTRY, &[])?;
        let found = answers.iter().flat_map(|answer| attributes(answer)).find(|(kind, _)| *kind == COUNTRY);
        Ok(found.map(|(_, value)| text(value)).unwrap_or_default())
    }

    /// Asks for the rules of a country. They come a little later.
    pub fn set_country(&self, country: &str) -> io::Result<()> {
        let mut asked = Vec::new();
        attribute(&mut asked, COUNTRY, &[country.as_bytes(), b"\0"].concat());
        self.radios.ask(SET_COUNTRY, &asked).map(|_| ())
    }

    pub fn interfaces(&self) -> io::Result<Vec<Interface>> {
        let read = |answer: Vec<u8>| {
            let mut port = Interface::default();
            for (kind, value) in attributes(&answer) {
                match kind {
                    PORT => port.index = number(value),
                    PORT_NAME => port.name = text(value),
                    WIPHY => port.device = number(value),
                    FREQUENCY => port.channel = channel(number(value)),
                    WIDTH => {
                        port.width = [(1, 20), (2, 40), (3, 80), (5, 160), (13, 320)]
                            .into_iter()
                            .find(|(kind, _)| *kind == number(value))
                            .map(|(_, width)| width);
                    }
                    _ => {}
                }
            }
            port
        };
        Ok(self.radios.list(GET_INTERFACE, &[])?.into_iter().map(read).collect())
    }

    /// Makes a port for an access point on a radio.
    pub fn add_interface(&self, radio: &Found, name: &str, mac: [u8; 6]) -> io::Result<()> {
        self.add(radio, name, ACCESS_POINT, Some(mac))
    }

    /// Makes one that only listens.
    pub fn add_listener(&self, radio: &Found, name: &str) -> io::Result<()> {
        self.add(radio, name, CLIENT, None)
    }

    /// Listens with a port, on these frequencies, and returns who else is there.
    pub fn scan(&self, port: u32, frequencies: &[u32], longest: Duration) -> io::Result<Heard> {
        let (mut own, mut listed) = (Vec::new(), Vec::new());
        attribute(&mut own, PORT, &port.to_ne_bytes());
        frequencies.iter().for_each(|frequency| attribute(&mut listed, 0, &frequency.to_ne_bytes()));
        let mut asked = own.clone();
        attribute(&mut asked, SCAN_FREQUENCIES | NESTED, &listed);
        // Asks everybody to answer, whatever their name. Where that is not allowed, it only listens.
        let mut names = Vec::new();
        attribute(&mut names, 0, &[]);
        attribute(&mut asked, SCAN_NAMES | NESTED, &names);
        let is_ours = |about: &[u8]| attributes(about).any(|(kind, value)| kind == PORT && number(value) == port);
        let (part, ends) = (("nl80211", "scan"), [SCAN_DONE, SCAN_ABORTED]);
        if self.radios.ask_and_wait(part, (TRIGGER_SCAN, &asked), &ends, is_ours, longest)? == SCAN_ABORTED {
            return Err(io::Error::other("the radio stopped listening"));
        }
        let of = |answers: Vec<Vec<u8>>, wanted: u16| {
            let found = |answer: &Vec<u8>| Some(attributes(answer).find(|(kind, _)| *kind == wanted)?.1.to_vec());
            answers.iter().filter_map(found).collect::<Vec<_>>()
        };
        let neighbours = of(self.radios.list(GET_SCAN, &own)?, NEIGHBOUR);
        // Not every driver counts how busy a channel is.
        let survey = of(self.radios.list(GET_SURVEY, &own).unwrap_or_default(), SURVEY);
        Ok(Heard {
            neighbours: neighbours.iter().filter_map(|about| neighbour(about)).collect(),
            busy: survey.iter().filter_map(|about| busy(about)).gather(),
        })
    }

    /// Noise floor in dBm from `GET_SURVEY`, preferring the in-use channel.
    pub fn survey_noise(&self, port: u32) -> Option<i8> {
        let mut own = Vec::new();
        attribute(&mut own, PORT, &port.to_ne_bytes());
        let answers = self.radios.list(GET_SURVEY, &own).ok()?;
        parse_survey_noise(&answers)
    }

    /// These numbers that the kernel keeps of a device, of those that have 64 bits.
    pub fn counts(&self, port: u32, who: Mac, wanted: &[u16]) -> io::Result<Vec<u64>> {
        let mut asked = Vec::new();
        attribute(&mut asked, PORT, &port.to_ne_bytes());
        attribute(&mut asked, MAC, &who.0);
        let answers = self.radios.ask(GET_STATION, &asked)?;
        let about = answers.iter().flat_map(|answer| attributes(answer)).filter(|(kind, _)| *kind == STATION);
        let counts = about.flat_map(|(_, about)| attributes(about)).filter(|(kind, _)| wanted.contains(kind));
        Ok(counts.filter_map(|(_, value)| Some(u64::from_ne_bytes(value.try_into().ok()?))).collect())
    }

    fn add(&self, radio: &Found, name: &str, kind: u32, mac: Option<[u8; 6]>) -> io::Result<()> {
        let mut asked = Vec::new();
        attribute(&mut asked, WIPHY, &radio.device.to_ne_bytes());
        if let Some(part) = radio.part {
            attribute(&mut asked, PARTS_OF_PORT, &(1u32 << part).to_ne_bytes());
        }
        attribute(&mut asked, PORT_NAME, &[name.as_bytes(), b"\0"].concat());
        attribute(&mut asked, PORT_TYPE, &kind.to_ne_bytes());
        if let Some(mac) = mac {
            attribute(&mut asked, MAC, &mac);
        }
        self.radios.ask(NEW_INTERFACE, &asked).map(|_| ())
    }

    pub fn add_4addr_sta(&self, radio: &Found, name: &str, mac: Option<[u8; 6]>) -> io::Result<()> {
        let mut asked = Vec::new();
        attribute(&mut asked, WIPHY, &radio.device.to_ne_bytes());
        if let Some(part) = radio.part {
            attribute(&mut asked, PARTS_OF_PORT, &(1u32 << part).to_ne_bytes());
        }
        attribute(&mut asked, PORT_NAME, &[name.as_bytes(), b"\0"].concat());
        attribute(&mut asked, PORT_TYPE, &CLIENT.to_ne_bytes());
        attribute(&mut asked, ATTR_4ADDR, &[1u8]);
        if let Some(mac) = mac {
            attribute(&mut asked, MAC, &mac);
        }
        self.radios.ask(NEW_INTERFACE, &asked).map(|_| ())
    }

    pub fn remove_interface(&self, index: u32) -> io::Result<()> {
        let mut asked = Vec::new();
        attribute(&mut asked, PORT, &index.to_ne_bytes());
        self.radios.ask(DELETE_INTERFACE, &asked).map(|_| ())
    }

    /// Everybody who is connected to a port, or one of them.
    pub fn devices(&self, port: u32, who: Option<Mac>) -> io::Result<Vec<Device>> {
        let mut asked = Vec::new();
        attribute(&mut asked, PORT, &port.to_ne_bytes());
        let answers = match who {
            Some(who) => {
                attribute(&mut asked, MAC, &who.0);
                self.radios.ask(GET_STATION, &asked)?
            }
            None => self.radios.list(GET_STATION, &asked)?,
        };
        Ok(answers.iter().filter_map(|answer| device(answer)).collect())
    }
}

/// Where a radio is: the last part of the path that Linux has for its device.
fn place(folder: &std::path::Path) -> Option<String> {
    let device = fs::canonicalize(folder.join("device")).ok()?;
    Some(device.file_name()?.to_str()?.to_string())
}

fn number(value: &[u8]) -> u32 {
    let mut bytes = [0; 4];
    let length = value.len().min(4);
    // The kernel's own order, whichever it is, and shorter numbers too.
    if cfg!(target_endian = "little") {
        bytes[..length].copy_from_slice(&value[..length]);
    } else {
        bytes[4 - length..].copy_from_slice(&value[..length]);
    }
    u32::from_ne_bytes(bytes)
}

fn text(value: &[u8]) -> String {
    String::from_utf8_lossy(value).trim_end_matches('\0').to_string()
}

/// The channel that a frequency in MHz is called by. The same number is in several bands,
/// so there is no way back from it.
pub fn channel(frequency: u32) -> Option<u32> {
    match frequency {
        2484 => Some(14),
        2407..2484 => Some((frequency - 2407) / 5),
        5000..5935 => Some((frequency - 5000) / 5),
        5935 => Some(2),
        5950..7200 => Some((frequency - 5950) / 5),
        56160..72000 => Some((frequency - 56160) / 2160),
        _ => None,
    }
}

/// Parses `NL80211_ATTR_SURVEY_INFO` entries, preferring `IN_USE` (attr 3) and reading `NOISE` (attr 2).
fn parse_survey_noise(answers: &[Vec<u8>]) -> Option<i8> {
    let mut fallback = None;
    for answer in answers {
        let Some((_, about)) = attributes(answer).find(|(kind, _)| *kind == SURVEY) else { continue };
        let in_use = attributes(about).any(|(kind, _)| kind == 3);
        let noise = attributes(about)
            .find(|(kind, _)| *kind == 2)
            .and_then(|(_, v)| v.first().copied())
            .map(|b| b as i8)
            .filter(|n| *n <= 0);
        if let Some(n) = noise {
            if in_use {
                return Some(n);
            }
            if fallback.is_none() {
                fallback = Some(n);
            }
        }
    }
    fallback
}

/// How much of the time a channel was in use, in percent.
fn busy(about: &[u8]) -> Option<(u32, u32)> {
    let find = |wanted: u16| attributes(about).find(|(kind, _)| *kind == wanted).map(|(_, value)| value);
    let time = |wanted| Some(u64::from_ne_bytes(find(wanted)?.try_into().ok()?));
    let (all, used) = (time(4).filter(|all| *all > 0)?, time(5)?);
    Some((channel(number(find(1)?))?, (used.min(all).saturating_mul(100) / all) as u32))
}

/// The kernel tells of each radio in several answers, and each has a part.
fn gather(answers: &[Vec<u8>]) -> Vec<Found> {
    let mut radios = BTreeMap::<u32, Found>::new();
    let mut parts = BTreeMap::<u32, Vec<Part>>::new();
    for answer in answers {
        let Some((_, which)) = attributes(answer).find(|(kind, _)| *kind == WIPHY) else { continue };
        let radio = radios.entry(number(which)).or_default();
        radio.device = number(which);
        radio.most = radio.most.max(1);
        for (kind, value) in attributes(answer) {
            match kind {
                BANDS => attributes(value).for_each(|(kind, value)| add_band(radio, kind, value)),
                COMBINATIONS => radio.most = radio.most.max(most(value)),
                PARTS => {
                    parts.entry(number(which)).or_default().extend(attributes(value).map(|(_, part)| Part::read(part)))
                }
                MOST_STATIONS => radio.most_stations = Some(number(value)),
                CIPHERS => radio.gcmp_256 |= value.as_chunks::<4>().0.iter().any(|cipher| number(cipher) == GCMP_256),
                _ => {}
            }
        }
    }
    let parts = |radio: Found| match parts.get(&radio.device) {
        Some(parts) if parts.len() > 1 => parts.iter().map(|part| part.of(&radio)).collect(),
        _ => vec![radio],
    };
    radios.into_values().flat_map(parts).collect()
}

/// One of the radios of a device that has several: the frequencies that it covers, in kHz.
struct Part {
    index: u32,
    ranges: Vec<(u32, u32)>,
    most: usize,
}

impl Part {
    fn read(value: &[u8]) -> Part {
        let mut part = Part { index: 0, ranges: Vec::new(), most: 0 };
        for (kind, value) in attributes(value) {
            let get =
                |wanted| attributes(value).find(|(kind, _)| *kind == wanted).map_or(0, |(_, value)| number(value));
            match kind {
                1 => part.index = number(value),
                2 => part.ranges.push((get(1), get(2))),
                3 => part.most = part.most.max(most_of(value)),
                _ => {}
            }
        }
        part
    }

    /// This radio, with the bands and channels that are its own.
    fn of(&self, device: &Found) -> Found {
        let mut radio = Found { part: Some(self.index), ..device.clone() };
        for band in &mut radio.bands {
            let ours =
                |frequency: u32| self.ranges.iter().any(|(from, to)| (*from..=*to).contains(&(frequency * 1000)));
            band.channels.retain(|(frequency, _)| ours(*frequency));
        }
        radio.bands.retain(|band| !band.channels.is_empty());
        if self.most > 0 {
            radio.most = self.most;
        }
        radio
    }
}

fn add_band(radio: &mut Found, kind: u16, value: &[u8]) {
    let index = radio.bands.iter().position(|band| band.kind == kind).unwrap_or_else(|| {
        radio.bands.push(RawBand { kind, ..RawBand::default() });
        radio.bands.len() - 1
    });
    let band = &mut radio.bands[index];
    for (kind, value) in attributes(value) {
        match kind {
            1 => {
                for (_, about) in attributes(value) {
                    let has = |wanted| attributes(about).any(|(kind, _)| kind == wanted);
                    let frequency = attributes(about).find(|(kind, _)| *kind == 1).map(|(_, value)| number(value));
                    let Some((frequency, number)) = frequency.and_then(|at| Some((at, channel(at)?))) else { continue };
                    // Not turned off, and not only to listen on.
                    let allowed = !has(2) && !has(3);
                    band.channels.push((frequency, Channel { number, allowed, radar: has(5) }));
                }
            }
            4 => band.ht = Some(number(value) as u16),
            8 => band.vht = Some(number(value)),
            9 => {
                for (_, about) in attributes(value) {
                    let mut types = attributes(about).filter(|(kind, _)| *kind == 1);
                    let ours =
                        types.any(|(_, types)| attributes(types).any(|(kind, _)| u32::from(kind) == ACCESS_POINT));
                    for (kind, value) in attributes(about).filter(|_| ours) {
                        match kind {
                            3 => band.he = Some(value.to_vec()),
                            9 => band.eht = Some(value.to_vec()),
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// How many access points can be on a radio at once, by what it says it can combine.
fn most(combinations: &[u8]) -> usize {
    attributes(combinations).map(|(_, combination)| most_of(combination)).max().unwrap_or(0)
}

fn most_of(combination: &[u8]) -> usize {
    let all = attributes(combination).find(|(kind, _)| *kind == 2).map_or(0, |(_, value)| number(value));
    let limits = attributes(combination).filter(|(kind, _)| *kind == 1).flat_map(|(_, limits)| attributes(limits));
    let points = limits.filter(|(_, limit)| {
        let mut types = attributes(limit).filter(|(kind, _)| *kind == 2);
        types.any(|(_, types)| attributes(types).any(|(kind, _)| u32::from(kind) == ACCESS_POINT))
    });
    let points = points.flat_map(|(_, limit)| attributes(limit)).filter(|(kind, _)| *kind == 1);
    points.map(|(_, value)| number(value)).max().unwrap_or(0).min(all) as usize
}

fn device(answer: &[u8]) -> Option<Device> {
    let (_, address) = attributes(answer).find(|(kind, _)| *kind == MAC)?;
    let mut device = Device { MACAddress: Mac(address.try_into().ok()?), Active: true, ..Device::default() };
    // In steps of 100 kbps.
    let rate = |value: &[u8]| attributes(value).find(|(kind, _)| *kind == 5).map(|(_, rate)| number(rate) * 100);
    let mut let_in = false;
    for (kind, value) in
        attributes(answer).filter(|(kind, _)| *kind == STATION).flat_map(|(_, about)| attributes(about))
    {
        match kind {
            7 => device.SignalStrength = value.first().map(|signal| Number(i64::from(*signal as i8))),
            8 => device.LastDataDownlinkRate = rate(value),
            14 => device.LastDataUplinkRate = rate(value),
            // Which flags are known, and which of them are set. The first says that it had the password.
            17 => let_in = value.get(4..8).is_some_and(|set| number(set) & 2 != 0),
            _ => {}
        }
    }
    let_in.then_some(device)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(kind: u16, inside: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        attribute(&mut out, kind, &inside.concat());
        out
    }

    /// The same channel number in two bands, told in two answers as the kernel does.
    #[test]
    fn a_radio_is_put_together_from_its_parts() {
        let which = || wrap(WIPHY, &[3u32.to_ne_bytes().to_vec()]);
        let channel = |frequency: u32, flags: &[u16]| {
            let flags = flags.iter().map(|flag| wrap(*flag, &[]));
            wrap(0, &[vec![wrap(1, &[frequency.to_ne_bytes().to_vec()])], flags.collect()].concat())
        };
        let channels = |kind, channels: &[Vec<u8>]| wrap(BANDS, &[wrap(kind, &[wrap(1, channels)])]);
        let ht = wrap(BANDS, &[wrap(GHZ_2, &[wrap(4, &[0x0063u16.to_ne_bytes().to_vec()])])]);
        let caps = [wrap(1, &[wrap(3, &[])]), wrap(3, &[vec![0x0c; 11]]), wrap(9, &[vec![0x02; 9]])];
        let he = wrap(BANDS, &[wrap(GHZ_6, &[wrap(9, &[wrap(0, &caps)])])]);
        let points =
            |most: u32| wrap(1, &[wrap(1, &[wrap(1, &[most.to_ne_bytes().to_vec()]), wrap(2, &[wrap(3, &[])])])]);
        let combinations = wrap(COMBINATIONS, &[wrap(1, &[points(8), wrap(2, &[16u32.to_ne_bytes().to_vec()])])]);
        let radios = gather(&[
            [which(), channels(GHZ_2, &[channel(2412, &[]), channel(2467, &[3])]), ht].concat(),
            [which(), channels(GHZ_6, &[channel(5955, &[]), channel(6435, &[2])]), he, combinations].concat(),
            [which(), wrap(CIPHERS, &[GCMP_256.to_ne_bytes().to_vec()])].concat(),
        ]);
        let [radio] = &radios[..] else { panic!("{radios:?}") };
        assert_eq!((radio.device, radio.most, radio.gcmp_256), (3, 8, true));
        let numbers = |band: &RawBand| band.channels.iter().map(|(_, at)| (at.number, at.allowed)).collect::<Vec<_>>();
        assert_eq!(numbers(&radio.bands[0]), [(1, true), (12, false)]);
        assert_eq!(numbers(&radio.bands[1]), [(1, true), (97, false)]);
        assert_eq!(radio.bands[0].standards(), ["b", "g", "n"]);
        assert_eq!(radio.bands[1].standards(), ["ax", "be"]);
        assert_eq!(radio.bands[0].widths(), [20, 40]);
        assert_eq!(radio.bands[1].widths(), [20, 40, 80, 160, 320]);
    }

    /// One device with a radio for the low channels of a band, and one for the rest of it.
    #[test]
    fn each_radio_of_a_device_stands_for_itself() {
        let which = || wrap(WIPHY, &[0u32.to_ne_bytes().to_vec()]);
        let long = |kind, value: u32| wrap(kind, &[value.to_ne_bytes().to_vec()]);
        let channels = [5180u32, 5240, 5500, 5745].map(|frequency| wrap(0, &[long(1, frequency)]));
        let bands = wrap(BANDS, &[wrap(GHZ_5, &[wrap(1, &channels)])]);
        let part = |index, from, to| wrap(0, &[long(1, index), wrap(2, &[long(1, from), long(2, to)])]);
        let parts = wrap(PARTS, &[part(0, 5_150_000, 5_350_000), part(1, 5_470_000, 5_900_000)]);
        let radios = gather(&[[which(), bands].concat(), [which(), parts].concat()]);
        let numbers = |radio: &Found| radio.radio().bands[0].channels.iter().map(|at| at.number).collect::<Vec<_>>();
        assert_eq!(radios.iter().map(numbers).collect::<Vec<_>>(), [vec![36, 48], vec![100, 149]]);
        assert_eq!(radios.iter().map(|radio| radio.part).collect::<Vec<_>>(), [Some(0), Some(1)]);
    }

    #[test]
    fn only_who_had_the_password_is_connected() {
        let device_with = |flags: u32| {
            let flags = wrap(17, &[[2u32.to_ne_bytes(), flags.to_ne_bytes()].concat()]);
            let rate = wrap(8, &[wrap(5, &[8667u32.to_ne_bytes().to_vec()])]);
            let about = wrap(STATION, &[wrap(7, &[vec![-51i8 as u8]]), rate, flags]);
            device(&[wrap(MAC, &[vec![2, 0, 0, 0, 1, 0xab]]), about].concat())
        };
        assert_eq!(device_with(0), None);
        let connected = device_with(2).unwrap();
        assert_eq!(connected.MACAddress, Mac([2, 0, 0, 0, 1, 0xab]));
        assert_eq!((connected.SignalStrength, connected.LastDataDownlinkRate), (Some(Number(-51)), Some(866_700)));
    }

    #[test]
    fn survey_noise_prefers_in_use_channel() {
        let entry = |noise: i8, in_use: bool| {
            let mut inner = vec![wrap(2, &[vec![noise as u8]])];
            if in_use {
                inner.push(wrap(3, &[]));
            }
            wrap(SURVEY, &inner)
        };
        assert_eq!(parse_survey_noise(&[entry(-91, false), entry(-84, true)]), Some(-84));
        assert_eq!(parse_survey_noise(&[entry(-95, false)]), Some(-95));
        assert_eq!(parse_survey_noise(&[entry(10, true)]), None);
    }
}

//! From rows to what each radio should do, and which rows ask for what cannot be.
//!
//! It touches nothing, so it can be tested with radios that do not exist. What a radio can
//! do comes from the radio, and no name of a band means anything here.

use crate::hardware::{Band, Channel, Radio};
use crate::objects::{EndPoint, EndPointProfile, EndPointSecurity, Mode, Name, Point, Radio as Asked, Security};
use dot1os_sdk::{Mac, Object, Values};
use std::collections::BTreeMap;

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
    /// EasyMesh Multi-AP role: 0 = normal, 1 = backhaul BSS, 2 = fronthaul BSS, 3 = both.
    pub multi_ap: u8,
    /// Backhaul `(ssid, passphrase)` advertised via WPS M8 on fronthaul BSSes (`multi_ap == 2`).
    pub backhaul_wps: Option<(String, String)>,
}

/// Desired 4-address WDS backhaul STA (`Device.WiFi.EndPoint.{i}.`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EndPointPlan {
    pub row: String,
    pub ssid_row: String,
    pub device: String,
    pub radio_row: String,
    pub mac: [u8; 6],
    pub ssid: String,
    pub wpa2: Option<String>,
    pub wpa3: Option<String>,
    pub target_bssid: Option<Mac>,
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
    /// Desired 4-address WDS backhaul STAs keyed by EndPoint row.
    pub endpoints: BTreeMap<String, EndPointPlan>,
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
    let rows = Asked::all(values);
    let first = rows.iter().find_map(|(_, asked)| country(&asked.RegulatoryDomain));
    for (row, asked) in rows.iter().filter(|(_, asked)| asked.Enable) {
        let Some(radio) = radios.iter().find(|radio| radio.row == *row) else {
            // Not there yet, or broken. Nothing can be said about what it is asked.
            continue;
        };
        if let Some(station) = drawing.radio(row, asked, radio, first.as_ref()) {
            drawing.plan.radios.insert(row.clone(), station);
        }
    }
    drawing.networks(radios);
    drawing.endpoints(radios);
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
    fn never(&mut self, row: &str, field: &str, why: impl Into<String>) {
        self.plan.wrong.insert(format!("{row}{field}"), Wrong { why: why.into(), never: true });
    }

    fn not_yet(&mut self, row: &str, field: &str, why: impl Into<String>) {
        self.plan.wrong.insert(format!("{row}{field}"), Wrong { why: why.into(), never: false });
    }

    fn radio(&mut self, row: &str, asked: &Asked, radio: &Radio, first: Option<&String>) -> Option<OnAir> {
        let Some(country) = country(&asked.RegulatoryDomain) else {
            match &*asked.RegulatoryDomain {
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
        let wanted = &*asked.OperatingFrequencyBand;
        let index = if wanted.is_empty() { Some(0) } else { names.iter().position(|name| name == wanted) };
        let Some(band) = index.and_then(|index| radio.bands.get(index)) else {
            let why = format!("this radio has {} and not {wanted}", names.join(" and "));
            self.never(row, "OperatingFrequencyBand", why);
            return None;
        };
        let can = &band.standards;
        let wanted = asked.OperatingStandards.0.iter().map(|name| &**name).collect::<Vec<_>>();
        if let Some(other) = wanted.iter().find(|name| !can.iter().any(|has| has == *name)) {
            let why = format!("this radio has {} here and not {other}", can.join(", "));
            self.never(row, "OperatingStandards", why);
            return None;
        }
        let standards =
            can.iter().filter(|name| wanted.is_empty() || wanted.contains(&name.as_str())).cloned().collect();
        // Until its country is in force, a radio does not know what is allowed there.
        let known = self.now == country;
        let channel = match asked.AutoChannelEnable {
            true => None,
            false => {
                let number = asked.Channel.0 as u32;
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
        let width = self.width(row, &asked.OperatingChannelBandwidth, band, channel, known)?;
        Some(OnAir { country, band: band.clone(), channel, width, standards, networks: Vec::new() })
    }

    fn width(&mut self, row: &str, asked: &str, band: &Band, channel: Option<u32>, known: bool) -> Option<u32> {
        let widths = &band.widths;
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
        for (point, asked) in Point::all(self.values) {
            let Some(name) = asked.SSIDReference.0.clone() else {
                self.not_yet(&point, "SSIDReference", "it is for no name");
                continue;
            };
            if let Some(other) = served.get(&name) {
                let why = format!("{} is there already", other.trim_end_matches('.'));
                self.never(&point, "SSIDReference", why);
                continue;
            }
            served.insert(name.clone(), point.clone());
            let its = Name::read(self.values, &name);
            let radio = its.LowerLayers.0.clone();
            let network = self.network(&point, &asked, &name, &its);
            let (Some(network), Some(radio)) = (network, radio) else { continue };
            if !asked.Enable || !its.Enable {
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
        for (row, asked) in EndPoint::all(self.values) {
            if let Some(ssid_ref) = &asked.SSIDReference.0 {
                served.insert(ssid_ref.clone(), row);
            }
        }
        for (name, _) in Name::all(self.values).into_iter().filter(|(name, _)| !served.contains_key(name)) {
            self.not_yet(&name, "", "it has no access point");
        }
        // Attach dedicated backhaul credentials to fronthaul BSSes so hostapd can hand them out
        // over WPS PBC M8 during wireless-first onboarding (iopsys/map-agent src/script/multiap).
        let bh_creds = self.plan.radios.values().flat_map(|r| &r.networks).find_map(|n| {
            if n.multi_ap == 1 || n.multi_ap == 3 {
                let pass = n.wpa3.as_ref().or(n.wpa2.as_ref())?;
                if !n.name.is_empty() && !pass.is_empty() {
                    return Some((n.name.clone(), pass.clone()));
                }
            }
            None
        });
        if let Some(creds) = bh_creds {
            for station in self.plan.radios.values_mut() {
                for net in &mut station.networks {
                    if net.multi_ap == 2 {
                        net.backhaul_wps = Some(creds.clone());
                    }
                }
            }
        }
        // The first one may be what holds the radio, so it is always the oldest.
        for station in self.plan.radios.values_mut() {
            station.networks.sort_by_key(|network| (network.device.len(), network.device.clone()));
        }
    }

    fn network(&mut self, point: &str, asked: &Point, name: &str, its: &Name) -> Option<Network> {
        let (text, radio) = (its.SSID.0.clone(), its.LowerLayers.0.as_deref());
        if text.len() > 32 {
            self.never(name, "SSID", "a name is 32 bytes at most");
            return None;
        }
        let security = format!("{point}Security.");
        let Security { ModeEnabled: mode, KeyPassphrase: key, SAEPassphrase: sae } =
            Security::read(self.values, &security);
        let (key, sae) = (key.0, sae.0);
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
        if mode == Mode::Wpa2 && only_wpa3 {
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
        let wpa3 = (mode != Mode::Wpa2).then(|| either(&sae, &key));
        let wpa2 = (mode == Mode::Wpa2 || mode == Mode::Both && !only_wpa3).then(|| either(&key, &sae));
        if wpa2.iter().chain(&wpa3).any(String::is_empty) {
            self.not_yet(&security, "KeyPassphrase", "it has no password yet");
            return None;
        }
        let multi_ap = ssid_haul_type(self.values, &asked.Alias, &its.Alias, &text);
        Some(Network {
            row: name.into(),
            point: point.into(),
            device: device(name),
            mac: [0; 6],
            name: text,
            shown: asked.SSIDAdvertisementEnabled,
            isolated: asked.IsolationEnable,
            most: Some(asked.MaxAllowedAssociations).filter(|most| *most > 0),
            wpa2,
            wpa3,
            multi_ap,
            backhaul_wps: None,
        })
    }

    fn endpoints(&mut self, radios: &[Radio]) {
        for (row, asked) in EndPoint::all(self.values) {
            if !asked.Enable {
                continue;
            }
            let Some(ssid_row) = asked.SSIDReference.0.clone() else {
                self.not_yet(&row, "SSIDReference", "it has no SSID reference");
                continue;
            };
            let its = Name::read(self.values, &ssid_row);
            if !its.Enable {
                continue;
            }
            let Some(radio_row) = its.LowerLayers.0.clone() else {
                self.not_yet(&ssid_row, "LowerLayers", "it is on no radio");
                continue;
            };
            let Some(hardware) = radios.iter().find(|r| r.row == radio_row) else { continue };
            let profiles = EndPointProfile::inside(self.values, &row);
            let prof_ref = norm_ref(&asked.ProfileReference);
            let picked = (!prof_ref.is_empty())
                .then(|| profiles.iter().find(|(pr, p)| *pr == prof_ref && p.Enable && !p.SSID.is_empty()))
                .flatten()
                .or_else(|| profiles.iter().find(|(_, p)| p.Enable && !p.SSID.is_empty()));
            let Some((prof_row, prof)) = picked else {
                self.not_yet(&row, "Profile", "no enabled profile with SSID");
                continue;
            };
            let sec_row = format!("{prof_row}Security.");
            let sec = EndPointSecurity::read(self.values, &sec_row);
            let (key, sae) = (sec.KeyPassphrase.0, sec.SAEPassphrase.0);
            let either = |a: &String, b: &String| if a.is_empty() { b.clone() } else { a.clone() };
            let wpa3 = (sec.ModeEnabled != Mode::Wpa2).then(|| either(&sae, &key));
            let wpa2 = (sec.ModeEnabled == Mode::Wpa2 || sec.ModeEnabled == Mode::Both).then(|| either(&key, &sae));
            if wpa2.iter().chain(&wpa3).any(String::is_empty) {
                self.not_yet(&sec_row, "SAEPassphrase", "it has no password yet");
                continue;
            }
            let number = row.trim_end_matches('.').rsplit('.').next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(1);
            let device = format!("bsta{number}");
            let mac = own_address(hardware.mac, 32 + number);
            self.plan.endpoints.insert(
                row.clone(),
                EndPointPlan {
                    row,
                    ssid_row,
                    device,
                    radio_row,
                    mac,
                    ssid: prof.SSID.0.clone(),
                    wpa2,
                    wpa3,
                    target_bssid: None,
                },
            );
        }
    }
}

fn norm_ref(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let full = if trimmed.starts_with("Device.") { trimmed.to_string() } else { format!("Device.{trimmed}") };
    if full.ends_with('.') { full } else { format!("{full}.") }
}

/// Derives Multi-AP role (`0` normal, `1` backhaul, `2` fronthaul, `3` both) from
/// standard `Device.WiFi.DataElements.Network.SSID.{i}.HaulType`.
fn ssid_haul_type(values: &Values, ap_alias: &str, ssid_alias: &str, ssid: &str) -> u8 {
    let prefix = "Device.WiFi.DataElements.Network.SSID.";
    let mut rows = Vec::new();
    for key in values.keys() {
        if let Some(rest) = key.strip_prefix(prefix)
            && let Some((num, _)) = rest.split_once('.')
        {
            let row = format!("{prefix}{num}.");
            if !rows.contains(&row) {
                rows.push(row);
            }
        }
    }
    let val = |row: &str, field: &str| values.get(&format!("{row}{field}")).map(String::as_str).unwrap_or("");
    let matched = rows
        .iter()
        .find(|row| {
            let alias = val(row, "Alias");
            !alias.is_empty() && ((!ap_alias.is_empty() && alias == ap_alias) || alias == ssid_alias)
        })
        .or_else(|| {
            (!ssid.is_empty() && ssid != "unconfigured" && ssid != "placeholder-bh")
                .then(|| rows.iter().find(|row| val(row, "SSID") == ssid))
                .flatten()
        });
    let Some(row) = matched else { return 0 };
    let haul = val(row, "HaulType");
    let bh = haul.split(',').any(|h| h.trim().eq_ignore_ascii_case("Backhaul"));
    let fh = haul.split(',').any(|h| h.trim().eq_ignore_ascii_case("Fronthaul"));
    match (bh, fh) {
        (true, true) => 3,
        (true, false) => 1,
        (false, true) => 2,
        (false, false) => 0,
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

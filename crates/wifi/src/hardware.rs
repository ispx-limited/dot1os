//! What makes radios do what the rows say. Linux does it here, with hostapd. A chip whose
//! driver has a way of its own does it in a crate of its own, behind the same calls, and
//! the rows, the checks and what a controller sees stay the same.

use crate::plan::OnAir;
use std::collections::BTreeMap;
use std::io;

/// A radio, and what it says that it can do. There may be several in one band, and one may
/// have several bands to choose from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Radio {
    /// Its row. The manager fills this in, and a back end has no use for it.
    pub row: String,
    /// Where it is, which stays the same whatever the order in which radios start.
    pub place: String,
    pub name: String,
    pub mac: [u8; 6],
    pub bands: Vec<Band>,
    /// How many networks it carries at once.
    pub most: usize,
    /// How many devices may be connected to it. Not every driver says.
    pub most_stations: Option<u32>,
}

/// A band of one radio. Another radio may have other channels of the same band.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Band {
    /// What TR-181 calls it. Nothing is worked out from the name.
    pub name: String,
    pub channels: Vec<Channel>,
    pub standards: Vec<String>,
    /// How wide a channel can be, in MHz.
    pub widths: Vec<u32>,
    /// Whether channels of 20 MHz lie over each other.
    pub overlapping: bool,
    /// Whether the standard allows nothing older than WPA3 here.
    pub only_wpa3: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Channel {
    pub number: u32,
    /// Whether an access point may use it in the country whose rules are in force.
    pub allowed: bool,
    /// Whether it has to listen for radar first.
    pub radar: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Starting,
    /// It has to know that there is no radar, which takes a minute or more.
    Listening,
    /// On the air, on this channel and with this width, if it says so.
    Up(Option<(u32, u32)>),
    Failed(String),
}

/// Somebody who is connected.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Station {
    pub mac: String,
    /// In dBm.
    pub signal: Option<i8>,
    /// In kbps, towards the station and from it.
    pub down: Option<u32>,
    pub up: Option<u32>,
}

/// Somebody who tried to join a network and could not.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Refused {
    /// The port of the network.
    pub network: String,
    pub mac: String,
    /// The numbers that the standard for Wi-Fi has for why. One of them can be 0.
    pub status: u32,
    pub reason: u32,
}

/// Radios are called by their place in all of these. When something changes by itself, a
/// back end wakes the manager, which then asks again.
pub trait Hardware {
    /// The radios that are there now, and the country whose rules are in force.
    fn look(&mut self) -> io::Result<(Vec<Radio>, String)>;

    /// Puts the rules of a country in force, or says why not.
    fn set_country(&mut self, country: &str) -> io::Result<()>;

    /// Has each radio do this, and turns off those that are not in it. Each network becomes a
    /// port of Linux with the name it has here. A network that stays the same is not
    /// interrupted if that can be helped. What does not work is in the state of its radio.
    fn make(&mut self, wanted: &BTreeMap<String, OnAir>);

    fn states(&mut self) -> BTreeMap<String, State>;

    fn stations(&mut self, network: &str) -> Vec<Station>;

    /// Who could not join since the last time.
    fn refused(&mut self) -> Vec<Refused>;
}

/// A gateway without radios.
pub struct Nothing;

impl Hardware for Nothing {
    fn look(&mut self) -> io::Result<(Vec<Radio>, String)> {
        Ok((Vec::new(), String::new()))
    }

    fn set_country(&mut self, _: &str) -> io::Result<()> {
        Ok(())
    }

    fn make(&mut self, _: &BTreeMap<String, OnAir>) {}

    fn states(&mut self) -> BTreeMap<String, State> {
        BTreeMap::new()
    }

    fn stations(&mut self, _: &str) -> Vec<Station> {
        Vec::new()
    }

    fn refused(&mut self) -> Vec<Refused> {
        Vec::new()
    }
}

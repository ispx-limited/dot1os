//! What makes radios do what the rows say. Linux does it here, with hostapd. A chip whose
//! driver has a way of its own does it in a crate of its own, behind the same calls, and
//! the rows, the checks and what a controller sees stay the same.

use crate::neighbours::Heard;
use crate::objects::{Device, EndPointState, EndPointStats};
use crate::plan::{EndPointPlan, OnAir};
use crate::steer::{About, Act};
use dot1os_sdk::Mac;
use std::collections::{BTreeMap, BTreeSet};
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
    /// Where it begins, in MHz. A higher one carries more, and does not reach as far.
    pub frequency: u32,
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

/// Somebody who tried to join a network and could not.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Refused {
    /// The port of the network.
    pub network: String,
    pub mac: Mac,
    /// The numbers that the standard for Wi-Fi has for why. One of them can be 0.
    pub status: u32,
    pub reason: u32,
}

/// Runtime PHY error and noise metrics for one radio.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RadioMetrics {
    pub noise: Option<i8>,
    pub fcs_errors: Option<u32>,
    pub plcp_errors: Option<u32>,
}

/// Runtime state of one active 4-address WDS backhaul STA endpoint.
#[derive(Debug, Clone, Default)]
pub struct EndPointLive {
    pub row: String,
    pub ssid_row: String,
    pub radio_place: String,
    pub state: EndPointState,
    pub stats: EndPointStats,
    pub device: String,
    pub bssid: Option<Mac>,
    pub mac: Mac,
    pub channel: Option<u32>,
}

/// What has happened by itself since the last time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct News {
    /// A radio went on, off or failed.
    pub radios: bool,
    /// Who joined or left which network. More about each is asked with `device`.
    pub moved: BTreeSet<(String, Mac)>,
    /// Stations that completed association `(network, mac)`.
    pub joined: Vec<(String, Mac)>,
    /// Stations that disassociated `(network, mac, reason_code)`.
    pub left: Vec<(String, Mac, u32)>,
    /// 802.11k beacon reports `(sta_mac, target_bssid, rcpi, raw_base64)`.
    pub beacons: Vec<(Mac, Mac, u8, String)>,
    pub refused: Vec<Refused>,
    /// What a radio heard that was asked to `listen`, by its place, or why it could not.
    pub heard: Vec<(String, Result<Heard, String>)>,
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

    /// Reconciles 4-address WDS backhaul STA endpoints (`Device.WiFi.EndPoint.{i}.`).
    fn make_endpoints(&mut self, _wanted: &BTreeMap<String, EndPointPlan>) {}

    /// Live status and stats for each active endpoint.
    fn endpoint_states(&mut self) -> Vec<EndPointLive> {
        Vec::new()
    }

    /// Noise floor and PHY error counters for one radio, when the driver exposes them.
    fn radio_stats(&mut self, _place: &str) -> RadioMetrics {
        RadioMetrics::default()
    }

    fn states(&mut self) -> BTreeMap<String, State>;

    /// Everybody who is connected to a network.
    fn devices(&mut self, network: &str) -> Vec<Device>;

    /// The same about one of them. Nothing if it is not connected.
    fn device(&mut self, network: &str, who: Mac) -> Option<Device>;

    fn news(&mut self) -> News;

    /// Has a device go to another radio, or a step of that.
    fn steer(&mut self, _act: &Act) {}

    /// Executes one controller-directed `hostapd` command on an AP port.
    fn exec_ap_cmd(&mut self, _port: &str, _cmd: &str) -> io::Result<()> {
        Ok(())
    }

    /// Executes one controller-directed `wpa_supplicant` command on a backhaul STA endpoint.
    fn exec_ep_cmd(&mut self, _row: &str, _cmd: &str) -> io::Result<()> {
        Ok(())
    }

    /// Whom to ask about a device that is connected.
    fn about(&mut self) -> &mut dyn About;

    /// Has each radio that is on listen for the neighbours, and returns their places. What they
    /// hear is in the `news` of later. Whoever is connected may notice a short pause.
    fn listen(&mut self) -> Vec<String> {
        Vec::new()
    }
}

/// A gateway without radios.
pub struct Nothing;

impl About for Nothing {}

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

    fn devices(&mut self, _: &str) -> Vec<Device> {
        Vec::new()
    }

    fn device(&mut self, _: &str, _: Mac) -> Option<Device> {
        None
    }

    fn about(&mut self) -> &mut dyn About {
        self
    }

    fn news(&mut self) -> News {
        News::default()
    }
}

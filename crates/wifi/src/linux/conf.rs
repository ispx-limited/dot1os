//! Writes the settings of hostapd for one radio. This is the one place that knows its words.

use super::kernel::{Found, GHZ_2, GHZ_5, GHZ_6, RawBand};
use crate::neighbours;
use crate::plan::{Network, OnAir, block};
use crate::steer::{ASKED, Act, Can};
use dot1os_sdk::Mac;
use std::fmt::Write;

/// The channels to choose from when nobody asked for one.
pub fn choices(air: &OnAir, found: &Found) -> Vec<u32> {
    let is_6 = found.bands.iter().any(|raw| raw.kind == GHZ_6 && raw.name() == air.band.name);
    // In 6 GHz, devices look for a network on every fourth channel only, from the fifth on.
    neighbours::choices(&air.band, |channel| !is_6 || channel % 16 == 5)
}

/// The settings of a radio, without its networks.
pub fn radio(air: &OnAir, found: &Found) -> String {
    let (band, nothing) = (&air.band, RawBand::default());
    // The same band, as the kernel tells of it.
    let raw = found.bands.iter().find(|raw| raw.name() == band.name).unwrap_or(&nothing);
    let has = |standard: &str| air.standards.iter().any(|name| name == standard);
    let mut out = String::from("driver=nl80211\n");
    let mut set = |name: &str, value: &str| writeln!(out, "{name}={value}").expect("text has room");
    set("country_code", &air.country);
    set("ieee80211d", "1");
    // Radar is somebody else's right of way, and there is none in the other bands.
    if band.channels.iter().any(|channel| channel.radar) {
        set("ieee80211h", "1");
    }
    let old_only = raw.kind == GHZ_2 && air.standards == ["b"];
    set(
        "hw_mode",
        if old_only {
            "b"
        } else if raw.kind == GHZ_2 {
            "g"
        } else {
            "a"
        },
    );
    set("channel", &air.channel.unwrap_or(0).to_string());
    if air.channel.is_none() {
        // Only if it was not possible to listen before. Then hostapd chooses.
        let quiet = choices(air, found).iter().map(u32::to_string).collect::<Vec<_>>();
        if !quiet.is_empty() {
            set("chanlist", &quiet.join(" "));
        }
    }
    let covers = air.channel.and_then(|channel| block(band, channel, air.width, false));
    // The middle of a wide channel. Where hostapd chooses the channel, it knows it.
    let middle = covers.as_ref().filter(|_| !band.overlapping).map(|all| (all[0] + all[all.len() - 1]) / 2);
    let half = air.channel.and_then(|channel| block(band, channel, 40, false)).and_then(|both| {
        let other = both.iter().find(|one| Some(**one) != air.channel)?;
        Some(if Some(*other) > air.channel { "[HT40+]" } else { "[HT40-]" })
    });
    set("wmm_enabled", "1");
    if has("n") {
        set("ieee80211n", "1");
        let wide = if air.width >= 40 { half.unwrap_or("[HT40+]") } else { "" };
        set("ht_capab", &format!("{wide}{}", ht(raw.ht.unwrap_or(0), air.width)));
    }
    let step = match air.width {
        320 => 9,
        160 => 2,
        80 => 1,
        _ => 0,
    };
    let mut wide = |generation: &str, most: u32| {
        set(&format!("{generation}_oper_chwidth"), &step.min(most).to_string());
        if let Some(middle) = middle.filter(|_| air.width >= 40 && step <= most) {
            set(&format!("{generation}_oper_centr_freq_seg0_idx"), &middle.to_string());
        }
    };
    if has("ac") {
        wide("vht", 2);
    }
    if has("ax") {
        wide("he", 2);
    }
    if has("be") {
        wide("eht", 9);
    }
    if has("ac") {
        set("ieee80211ac", "1");
        set("vht_capab", &vht(raw.vht.unwrap_or(0), air.width));
    }
    if has("ax") {
        set("ieee80211ax", "1");
    }
    if has("be") {
        set("ieee80211be", "1");
    }
    if raw.kind == GHZ_6 {
        // The width has a number of its own here.
        let class = match air.width {
            320 => 137,
            160 => 134,
            80 => 133,
            40 => 132,
            _ => 131,
        };
        set("op_class", &class.to_string());
        // Indoors, with low power.
        set("he_6ghz_reg_pwr_type", "0");
    }
    out
}

/// Has hostapd move a radio that is on. Everybody who is connected is told where to in the next ten beacons, which are a
/// second, and goes along. Nothing if that cannot be: a channel shared with radar has to be listened to first.
pub fn change(air: &OnAir, found: &Found) -> Option<String> {
    let channel = air.channel?;
    let raw = found.bands.iter().find(|raw| raw.name() == air.band.name)?;
    let frequency = raw.channels.iter().find(|(_, about)| about.number == channel)?.0;
    let covers = block(&air.band, channel, air.width, true)?;
    if covers.iter().any(|one| air.band.channel(*one).is_none_or(|about| about.radar)) {
        return None;
    }
    let mut out = format!("CHAN_SWITCH 10 {frequency}");
    if air.width >= 40 {
        let both = block(&air.band, channel, 40, false)?;
        let side = if both.iter().any(|one| *one > channel) { 1 } else { -1 };
        let middle = (covers.iter().min()? + covers.iter().max()?) / 2;
        let center = i64::from(frequency) + (i64::from(middle) - i64::from(channel)) * 5;
        write!(out, " sec_channel_offset={side} center_freq1={center}").ok()?;
    }
    write!(out, " bandwidth={}", air.width).ok()?;
    for (standard, word) in [("n", "ht"), ("ac", "vht"), ("ax", "he"), ("be", "eht")] {
        if air.standards.iter().any(|name| name == standard) {
            write!(out, " {word}").ok()?;
        }
    }
    Some(out)
}

/// The settings of one network. The first one of a radio begins with `interface`, and the others
/// with `bss`.
pub fn network(network: &Network, air: &OnAir, first: bool, found: &Found) -> String {
    let mut out = String::new();
    let mut set = |name: &str, value: &str| writeln!(out, "{name}={value}").expect("text has room");
    set(if first { "interface" } else { "bss" }, &network.device);
    // Only at this level does it say why somebody could not join.
    set("logger_stdout_level", "1");
    set("bssid", &network.mac.map(|byte| format!("{byte:02x}")).join(":"));
    // As numbers, so that no letter in it can mean something.
    set("ssid2", &network.name.bytes().map(|byte| format!("{byte:02x}")).collect::<String>());
    set("utf8_ssid", if network.name.is_ascii() { "0" } else { "1" });
    set("ignore_broadcast_ssid", if network.shown && network.multi_ap != 1 { "0" } else { "1" });
    set("ap_isolate", if network.isolated { "1" } else { "0" });
    if network.multi_ap > 0 {
        set("multi_ap", &network.multi_ap.to_string());
        if network.multi_ap == 1 || network.multi_ap == 3 {
            set("wds_sta", "1");
        }
        if network.multi_ap == 2
            && let Some((bh_ssid, bh_pass)) = &network.backhaul_wps
        {
            set("wps_state", "2");
            set("config_methods", "virtual_push_button physical_push_button");
            set("wps_cred_add_sae", "1");
            set("multi_ap_backhaul_ssid", &format!("\"{bh_ssid}\""));
            set("multi_ap_backhaul_wpa_passphrase", bh_pass);
        }
    }
    if let Some(most) = network.most {
        set("max_num_sta", &most.to_string());
    }
    // A device may be asked to go to another radio, and queried for 802.11k reports.
    set("bss_transition", "1");
    set("rrm_neighbor_report", "1");
    set("rrm_beacon_report", "1");
    // WPA3 is a part of WPA2 by this name.
    set("wpa", "2");
    // The seventh generation asks for the larger cipher and the newer key.
    let newest = air.standards.iter().any(|name| name == "be") && found.gcmp_256;
    set("rsn_pairwise", if newest && network.wpa3.is_some() { "CCMP GCMP-256" } else { "CCMP" });
    let mut keys = Vec::new();
    if network.wpa3.is_some() {
        keys.push("SAE");
        if newest {
            keys.push("SAE-EXT-KEY");
        }
    }
    if network.wpa2.is_some() {
        keys.extend(["WPA-PSK", "WPA-PSK-SHA256"]);
    }
    set("wpa_key_mgmt", &keys.join(" "));
    // Whether management frames are protected: always with WPA3, and where possible with WPA2.
    set("ieee80211w", if network.wpa2.is_none() { "2" } else { "1" });
    if let Some(password) = &network.wpa3 {
        set("sae_require_mfp", "1");
        // The newer way to make the key is the only one in 6 GHz. Elsewhere the first one goes too.
        set("sae_pwe", if air.band.only_wpa3 { "1" } else { "2" });
        if network.wpa2.as_ref().is_some_and(|other| other != password) {
            set("sae_password", password);
        }
    }
    if let Some(password) = network.wpa2.as_ref().or(network.wpa3.as_ref()) {
        set("wpa_passphrase", password);
    }
    out
}

/// What hostapd says of a device, as what the device can do.
pub fn can(about: &str) -> Can {
    let find = |name: &str| about.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('='));
    let bytes = |text: &str| -> Vec<u8> {
        let pairs = text.as_bytes().as_chunks::<2>().0.iter();
        pairs.map_while(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect()
    };
    // The standard gives a number to each kind of channel, and a device lists those that it has.
    let kind = |class: &u8| match class {
        81..=84 => Some(GHZ_2),
        115..=130 => Some(GHZ_5),
        131..=137 => Some(GHZ_6),
        _ => None,
    };
    let mut kinds = bytes(find("supp_op_classes").unwrap_or_default()).iter().filter_map(kind).collect::<Vec<_>>();
    kinds.sort_unstable();
    kinds.dedup();
    Can {
        bands: kinds.into_iter().map(|kind| RawBand { kind, ..RawBand::default() }.name()).collect(),
        wpa3: matches!(find("AKMSuiteSelector"), Some("00-0f-ac-8" | "00-0f-ac-24")),
        // The bit for it is the 19th.
        be_asked: bytes(find("ext_capab").unwrap_or_default()).get(2).is_some_and(|part| part & 8 != 0),
    }
}

fn default_phy_type(op_class: u8) -> u8 {
    match op_class {
        81..=84 => 7,    // 2.4 GHz HT
        115..=130 => 9,  // 5 GHz VHT
        131..=137 => 14, // 6 GHz HE
        _ => 7,
    }
}

/// Maps an operating class + primary channel to its 20 MHz primary operating class
/// (IEEE 802.11 Table E-4) so Neighbor Reports and Beacon Requests never pair an
/// 80/160 MHz center-frequency class (128/129) with a 20 MHz primary channel.
fn primary_op_class(op_class: u8, channel: u8) -> u8 {
    if (131..=137).contains(&op_class) {
        return 131;
    }
    match channel {
        1..=14 => 81,
        36..=48 => 115,
        52..=64 => 118,
        100..=144 => 121,
        149..=161 => 124,
        165..=177 => 125,
        _ => op_class,
    }
}

/// How hostapd is told of a step of a move, and by which port.
pub fn step(act: &Act) -> (&str, String) {
    match act {
        Act::Ask { port, who, to, force } => {
            let mac = Mac(to.network.mac);
            let class = match (to.frequency, to.channel) {
                (..5000, _) => 81,
                (5000..5900, ..=48) => 115,
                (5000..5900, ..=64) => 118,
                (5000..5900, ..=144) => 121,
                (5000..5900, _) => 124,
                _ => 131,
            };
            let phy = default_phy_type(class);
            // In units of 102.4 ms.
            let notice = ASKED.as_millis() / 102;
            let (mbo, end) = if *force {
                (" mbo=0:100:0", format!(" disassoc_imminent=1 disassoc_timer={notice}"))
            } else {
                (" mbo=0:0:0", String::new())
            };
            // BSSID info 0x8f: reachable, same security, key scope, and RRM enabled.
            let to = format!("neighbor={mac},0x0000008f,{class},{},{phy},0301ff", to.channel);
            (port, format!("BSS_TM_REQ {who} pref=1 abridged=1 valid_int=255{mbo}{end} {to}"))
        }
        Act::KeepOff { port, who } => (port, format!("DENY_ACL ADD_MAC {who}")),
        Act::LetBack { port, who } => (port, format!("DENY_ACL DEL_MAC {who}")),
        Act::Forget { port, who } => (port, format!("DEAUTHENTICATE {who} tx=0")),
    }
}

/// Formats a `hostapd` `BSS_TM_REQ` control command for Controller-directed steering.
#[allow(clippy::too_many_arguments)]
pub fn btm_req(
    port: &str,
    who: Mac,
    target_bssid: Mac,
    op_class: u8,
    channel: u8,
    disassoc_imminent: bool,
    disassoc_timer: u16,
    phy_type: Option<u8>,
) -> (&str, String) {
    let class = primary_op_class(op_class, channel);
    let phy = phy_type.unwrap_or_else(|| default_phy_type(op_class));
    let (mbo, end) = if disassoc_imminent {
        (" mbo=0:100:0", format!(" disassoc_imminent=1 disassoc_timer={disassoc_timer}"))
    } else {
        (" mbo=0:0:0", String::new())
    };
    let to = format!("neighbor={target_bssid},0x0000008f,{class},{channel},{phy},0301ff");
    (port, format!("BSS_TM_REQ {who} pref=1 abridged=1 valid_int=255{mbo}{end} {to}"))
}

/// Formats a `hostapd` `REQ_BEACON` command (IEEE 802.11-2020 active beacon report).
pub fn req_beacon<'a>(port: &'a str, who: Mac, op_class: u8, channel: u8, ssid: &str) -> (&'a str, String) {
    let class = primary_op_class(op_class, channel);
    let hex_ssid: String = ssid.bytes().map(|b| format!("{b:02x}")).collect();
    // op_class(1), channel(1), rand_ival LE(2)=0, duration LE(2)=50 TUs, mode(1)=active, bssid(6)=wildcard.
    let head = format!("{class:02x}{channel:02x}0000320001ffffffffffff");
    if hex_ssid.is_empty() {
        (port, format!("REQ_BEACON {who} req_mode=00 {head}020100"))
    } else {
        let len = ssid.len();
        (port, format!("REQ_BEACON {who} req_mode=00 {head}00{len:02x}{hex_ssid}020100"))
    }
}

/// What the radio says that it can do in the fourth generation, in hostapd's words.
fn ht(can: u16, width: u32) -> String {
    let mut out = words(
        can.into(),
        &[(0x1, "LDPC"), (0x20, "SHORT-GI-20"), (0x80, "TX-STBC"), (0x800, "MAX-AMSDU-7935"), (0x1000, "DSSS_CCK-40")],
    );
    if width >= 40 {
        out += &words(can.into(), &[(0x40, "SHORT-GI-40")]);
    }
    out + ["", "[RX-STBC1]", "[RX-STBC12]", "[RX-STBC123]"][usize::from(can >> 8 & 3)]
}

/// The same for the fifth.
fn vht(can: u32, width: u32) -> String {
    let mut out = String::from(["", "[MAX-MPDU-7991]", "[MAX-MPDU-11454]", ""][can as usize & 3]);
    out += &words(
        can,
        &[
            (0x10, "RXLDPC"),
            (0x20, "SHORT-GI-80"),
            (0x80, "TX-STBC-2BY1"),
            (0x800, "SU-BEAMFORMER"),
            (0x1000, "SU-BEAMFORMEE"),
            (0x8_0000, "MU-BEAMFORMER"),
            (0x1000_0000, "RX-ANTENNA-PATTERN"),
            (0x2000_0000, "TX-ANTENNA-PATTERN"),
        ],
    );
    if width == 160 {
        out += "[VHT160]";
        out += &words(can, &[(0x40, "SHORT-GI-160")]);
    }
    let count = |at: u32| can >> at & 7;
    if can & 0x1000 != 0 && count(13) > 0 {
        out += &format!("[BF-ANTENNA-{}]", count(13) + 1);
    }
    if can & 0x800 != 0 && count(16) > 0 {
        out += &format!("[SOUNDING-DIMENSION-{}]", count(16) + 1);
    }
    out += ["", "[RX-STBC-1]", "[RX-STBC-12]", "[RX-STBC-123]", "[RX-STBC-1234]", "", "", ""][count(8) as usize];
    if count(23) > 0 {
        out += &format!("[MAX-A-MPDU-LEN-EXP{}]", count(23));
    }
    out
}

fn words(can: u32, words: &[(u32, &str)]) -> String {
    words.iter().filter(|(bit, _)| can & bit != 0).map(|(_, word)| format!("[{word}]")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{Band, Channel};

    /// The numbers of 802.11, in the words of `hostapd_cli chan_switch`.
    #[test]
    fn a_radio_is_told_where_to_go() {
        let channel = |number: u32| Channel { number, allowed: true, radar: (52..=144).contains(&number) };
        let raw = |kind, first: u32, numbers: Vec<u32>| RawBand {
            kind,
            channels: numbers.into_iter().map(|number| (first + 5 * number, channel(number))).collect(),
            ..RawBand::default()
        };
        let bands = vec![raw(GHZ_2, 2407, (1..=13).collect()), raw(GHZ_5, 5000, (36..=64).step_by(4).collect())];
        let found = Found { bands, ..Found::default() };
        let to = |band: usize, channel: u32, width: u32, standards: &[&str]| {
            let raw = &found.bands[band];
            let channels = raw.channels.iter().map(|(_, channel)| *channel).collect();
            let band = Band { name: raw.name(), channels, overlapping: band == 0, ..Band::default() };
            let standards = standards.iter().map(|name| name.to_string()).collect();
            change(&OnAir { band, channel: Some(channel), width, standards, ..OnAir::default() }, &found)
        };
        assert_eq!(to(0, 6, 20, &["g", "n"]).as_deref(), Some("CHAN_SWITCH 10 2437 bandwidth=20 ht"));
        let wide = "CHAN_SWITCH 10 5220 sec_channel_offset=1 center_freq1=5210 bandwidth=80 ht vht";
        assert_eq!(to(1, 44, 80, &["a", "n", "ac"]).as_deref(), Some(wide));
        let other = "CHAN_SWITCH 10 5200 sec_channel_offset=-1 center_freq1=5190 bandwidth=40 ht";
        assert_eq!(to(1, 40, 40, &["n"]).as_deref(), Some(other));
        assert_eq!(to(1, 52, 20, &["n"]), None, "it has to listen for radar first");
        assert_eq!(to(1, 44, 160, &["n"]), None, "a part of it is shared with radar");
    }

    #[test]
    fn a_device_says_what_it_can_do() {
        let about = "02:00:00:00:03:00\nflags=[AUTH][ASSOC]\nAKMSuiteSelector=00-0f-ac-8\n\
                     supp_op_classes=51515354737475767778797a7b7c7d7e7f808182\next_capab=0400480200000040\n";
        let known = can(about);
        assert_eq!((known.bands, known.wpa3, known.be_asked), (vec!["2.4GHz".into(), "5GHz".into()], true, true));
        assert_eq!(can("FAIL\n"), Can::default());
        assert_eq!(can("supp_op_classes=8zz\next_capab=04"), Can::default());
    }

    #[test]
    fn formats_btm_req_and_req_beacon_commands() {
        let sta = Mac([0x02, 0x00, 0x00, 0x00, 0x09, 0x01]);
        let target = Mac([0x02, 0x00, 0x00, 0x00, 0x02, 0x02]);
        let (port, cmd) = btm_req("wifi1", sta, target, 115, 36, false, 0, None);
        assert_eq!(port, "wifi1");
        assert_eq!(
            cmd,
            "BSS_TM_REQ 02:00:00:00:09:01 pref=1 abridged=1 valid_int=255 mbo=0:0:0 neighbor=02:00:00:00:02:02,0x0000008f,115,36,9,0301ff"
        );
        assert_eq!(primary_op_class(128, 153), 124);
        let (_, forced) = btm_req("wifi1", sta, target, 128, 153, true, 49, Some(14));
        assert!(forced.contains("mbo=0:100:0 disassoc_imminent=1 disassoc_timer=49"));
        assert!(forced.contains("neighbor=02:00:00:00:02:02,0x0000008f,124,153,14,0301ff"));

        let (_, empty_ssid) = req_beacon("wifi1", sta, 115, 36, "");
        assert_eq!(empty_ssid, "REQ_BEACON 02:00:00:00:09:01 req_mode=00 73240000320001ffffffffffff020100");
        let (_, with_ssid) = req_beacon("wifi1", sta, 128, 153, "Main");
        assert_eq!(with_ssid, "REQ_BEACON 02:00:00:00:09:01 req_mode=00 7c990000320001ffffffffffff00044d61696e020100");
    }

    #[test]
    fn renders_wps_backhaul_creds_on_fronthaul_multi_ap_bss() {
        let found = Found {
            device: 0,
            part: None,
            name: "phy0".into(),
            place: "phy0".into(),
            mac: [0x02, 0, 0, 0, 1, 1],
            bands: Vec::new(),
            most: 4,
            most_stations: None,
            gcmp_256: false,
        };
        let air = OnAir { country: "GB".into(), width: 80, ..OnAir::default() };
        let net = Network {
            device: "wifi1".into(),
            name: "Home".into(),
            shown: true,
            wpa3: Some("secret-pass".into()),
            multi_ap: 2,
            backhaul_wps: Some(("deadbeef12345678".into(), "random-bh-pass".into())),
            ..Network::default()
        };
        let conf = network(&net, &air, true, &found);
        assert!(conf.contains("wps_state=2"));
        assert!(conf.contains("wps_cred_add_sae=1"));
        assert!(conf.contains("multi_ap_backhaul_ssid=\"deadbeef12345678\""));
        assert!(conf.contains("multi_ap_backhaul_wpa_passphrase=random-bh-pass"));
    }
}

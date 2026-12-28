//! Writes the settings of hostapd for one radio. This is the one place that knows its words.

use super::kernel::{Found, GHZ_2, GHZ_6, RawBand};
use crate::plan::{Network, OnAir, block};
use std::fmt::Write;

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
        // It chooses among those where it need not listen for radar for a minute first.
        // Where channels lie over each other, only those that do not: 1, 6 and 11. The one at the
        // far end, which is often the emptiest, is heard badly because radios hold back there.
        let first = band.channels.first().map_or(1, |channel| channel.number);
        let last = first + 10;
        let apart = |number: u32| !band.overlapping || number <= last && (number - first).is_multiple_of(5);
        let quiet = band.channels.iter().filter(|channel| channel.allowed && !channel.radar && apart(channel.number));
        let quiet = quiet.map(|channel| channel.number.to_string()).collect::<Vec<_>>();
        if !quiet.is_empty() {
            set("chanlist", &quiet.join(" "));
        }
        if raw.kind == GHZ_6 {
            // Devices look for a network on these channels only.
            set("acs_exclude_6ghz_non_psc", "1");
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
    set("ignore_broadcast_ssid", if network.shown { "0" } else { "1" });
    set("ap_isolate", if network.isolated { "1" } else { "0" });
    if let Some(most) = network.most {
        set("max_num_sta", &most.to_string());
    }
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

//! What the Wi-Fi manager answers for, as TR-181 has it.

use dot1os_net::Stats;
use dot1os_sdk::{Def, Link, List, Mac, Number, Object, Place, Secret, Text, args, choice, command, object, tables};

pub const RADIOS: &str = "Device.WiFi.Radio.";

tables!(Radios = "Device.WiFi.Radio.");
tables!(Names = "Device.WiFi.SSID.");
choice!(Status { Down, Up, Dormant, NotPresent, LowerLayerDown, Error });
choice!(PointStatus { Disabled, Enabled, Misconfigured = "Error_Misconfigured", Error });
choice!(EndPointStatus { Disabled, Enabled, Misconfigured = "Error_Misconfigured", Error });
choice!(EndPointConnStatus {
    Disabled,
    Idle,
    Connecting,
    Connected,
    Disconnected,
    Misconfigured = "Error_Misconfigured",
    Error,
});
choice!(
    /// What somebody has to know to join. The last one is both of the others.
    Mode { Wpa2 = "WPA2-Personal", Wpa3 = "WPA3-Personal", Both = "WPA3-Personal-Transition" }
);

object! {
    pub config struct Radio in "Device.WiFi.Radio.{i}." by Alias {
        Alias: Place = "",
        Enable: bool = "true",
        RegulatoryDomain: Text<3> = "",
        /// Empty is the first one that the radio has.
        OperatingFrequencyBand: Text<8> = "",
        /// Empty is all of them.
        OperatingStandards: List<Text<4>, 8> = "",
        OperatingChannelBandwidth: Text<16> = "Auto",
        AutoChannelEnable: bool = "true",
        Channel: Number<0, 255> = "0",
    }
}
object! {
    /// What is in use, in the place of what was asked for.
    pub view struct RadioInUse in "Device.WiFi.Radio.{i}." {
        OperatingFrequencyBand: Text<8>,
        OperatingStandards: List<Text<4>, 8>,
        Channel: Option<Number<0, 255>>,
    }
}
object! {
    pub status struct RadioState in "Device.WiFi.Radio.{i}." by Name {
        Status: Status,
        Name: Text<64>,
        SupportedFrequencyBands: List<Text<8>, 8>,
        SupportedStandards: List<Text<4>, 8>,
        SupportedOperatingChannelBandwidths: List<Text<16>, 8>,
        CurrentOperatingChannelBandwidth: Text<16>,
        PossibleChannels: List<Text<8>, 128>,
        ChannelsInUse: List<Text<8>, 128>,
        AutoChannelSupported: bool,
        MaxSupportedSSIDs: u32,
        MaxSupportedAssociations: Option<u32>,
    }
}
object! {
    /// Per-radio noise floor, PHY error counters, and channel change count.
    /// Byte/packet counters on the same object come from `dot1os_net::Stats`.
    pub status struct RadioStats in "Device.WiFi.Radio.{i}.Stats." {
        Noise: Option<Number<-200, 0>>,
        FCSErrorCount: Option<u32>,
        PLCPErrorCount: Option<u32>,
        TotalChannelChangeCount: u32,
    }
}
object! {
    pub config struct Name in "Device.WiFi.SSID.{i}." by Alias {
        Alias: Text<64> = "",
        Enable: bool = "true",
        LowerLayers: Link<Radios> = "",
        SSID: Text<32> = "",
    }
}
object! {
    pub status struct NameState in "Device.WiFi.SSID.{i}." by Name, BSSID {
        Status: Status,
        /// The port that Linux has for it. Empty while it is not on the air.
        Name: Text<16>,
        Upstream: bool,
        BSSID: Option<Mac>,
        MACAddress: Option<Mac>,
    }
}
object! {
    pub config struct Point in "Device.WiFi.AccessPoint.{i}." by Alias, SSIDReference {
        Alias: Text<64> = "",
        Enable: bool = "true",
        SSIDReference: Link<Names> = "",
        SSIDAdvertisementEnabled: bool = "true",
        IsolationEnable: bool = "false",
        /// 0 is as many as the radio takes.
        MaxAllowedAssociations: u32 = "0",
    }
}
object! {
    pub config struct Security in "Device.WiFi.AccessPoint.{i}.Security." {
        ModeEnabled: Mode = "WPA3-Personal-Transition",
        KeyPassphrase: Secret<63> = "",
        SAEPassphrase: Secret<63> = "",
    }
}
object! {
    pub status struct PointState in "Device.WiFi.AccessPoint.{i}." { Status: PointStatus }
}
object! {
    pub status struct SecurityState in "Device.WiFi.AccessPoint.{i}.Security." { ModesSupported: List<Mode, 8> }
}
object! {
    /// Somebody who is connected.
    pub status struct Device in "Device.WiFi.AccessPoint.{i}.AssociatedDevice.{i}." by MACAddress {
        MACAddress: Mac,
        Active: bool,
        /// In dBm.
        SignalStrength: Option<Number<-200, 0>>,
        /// In kbps, towards the device and from it.
        LastDataDownlinkRate: Option<u32>,
        LastDataUplinkRate: Option<u32>,
    }
}

object! {
    pub config struct EndPoint in "Device.WiFi.EndPoint.{i}." by Alias {
        Alias: Text<64> = "",
        Enable: bool = "false",
        SSIDReference: Link<Names> = "",
        ProfileReference: Text<128> = "",
    }
}

object! {
    pub config struct EndPointProfile in "Device.WiFi.EndPoint.{i}.Profile.{i}." by Alias {
        Alias: Text<64> = "",
        Enable: bool = "true",
        SSID: Text<32> = "",
    }
}

object! {
    pub config struct EndPointSecurity in "Device.WiFi.EndPoint.{i}.Profile.{i}.Security." {
        ModeEnabled: Mode = "WPA3-Personal",
        KeyPassphrase: Secret<63> = "",
        SAEPassphrase: Secret<63> = "",
    }
}

object! {
    pub status struct EndPointState in "Device.WiFi.EndPoint.{i}." {
        Status: EndPointStatus,
        ConnectionStatus: EndPointConnStatus,
    }
}

object! {
    pub status struct EndPointStats in "Device.WiFi.EndPoint.{i}.Stats." {
        LastDataDownlinkRate: Option<u32>,
        LastDataUplinkRate: Option<u32>,
        SignalStrength: Option<Number<-200, 0>>,
        Retransmissions: u32,
    }
}

/// The table that networks of several gateways have, for what TR-181 has nowhere else. This
/// gateway is one row of it.
pub const NODES: &str = "Device.WiFi.DataElements.Network.Device.";
pub const MOVES: &str = "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.";

object! {
    pub config struct Node in "Device.WiFi.DataElements.Network.Device.{i}." by ID { ID: Place = "" }
}
object! {
    /// When a device is moved away from a radio.
    pub config struct NodeRadio in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}." by ID {
        ID: Place = "",
        /// 0 is never, 2 is that it is asked, and 1 that it has to go.
        SteeringPolicy: Number<0, 2> = "1",
        /// Below this it is too weak. In half dB from -110 dBm, so 70 is -75 dBm.
        RCPISteeringThreshold: Number<0, 220> = "70",
    }
}
object! {
    /// The ID that others see, which TR-181 makes from an address.
    pub view struct NodeName in "Device.WiFi.DataElements.Network.Device.{i}." { ID: Text<64> }
}
object! {
    /// How often devices were asked to move, and kept off a radio, and what came of it.
    pub status struct Moves in "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats." {
        BTMAttempts: u64,
        BTMSuccesses: u64,
        BTMFailures: u64,
        BlacklistAttempts: u64,
        BlacklistSuccesses: u64,
        BlacklistFailures: u64,
    }
}

choice!(Ended { Complete, Error });
object! {
    /// What comes of the command that looks who is nearby.
    pub status struct Nearby in "" { Status: Ended }
}
object! {
    /// An access point of somebody else.
    pub status struct Neighbour in "Result.{i}." {
        /// The radio that heard it.
        Radio: Text<64>,
        SSID: Text<32>,
        BSSID: Mac,
        Mode: Text<16>,
        Channel: u32,
        SignalStrength: Number<-200, 0>,
        SecurityModeEnabled: Text<32>,
        OperatingFrequencyBand: Text<8>,
        OperatingStandards: List<Text<4>, 8>,
        OperatingChannelBandwidth: Option<Text<16>>,
        BeaconPeriod: u32,
    }
}

/// Looks who else is on the air, which takes some seconds.
pub const LOOK_AROUND: &str = "Device.WiFi.NeighboringWiFiDiagnostic()";
pub const STEER_CMD: &str = "wifi.AccessPoint.{i}.Steer()";
pub const ASSOC_CONTROL_CMD: &str = "wifi.AccessPoint.{i}.AssocControl()";
pub const REQ_BEACON_CMD: &str = "wifi.AccessPoint.{i}.ReqBeacon()";
pub const AP_WPS_CMD: &str = "Device.WiFi.AccessPoint.{i}.WPS.InitiateWPSPBC()";
pub const EP_WPS_CMD: &str = "wifi.EndPoint.{i}.WpsPbc()";
pub const EP_STEER_CMD: &str = "wifi.EndPoint.{i}.Steer()";

object! {
    pub status struct WpsOut in "" {
        Status: Text<32>,
    }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let mut defs =
        [Radio::defs(), RadioState::defs(), RadioStats::defs(), Name::defs(), NameState::defs(), Point::defs()]
            .concat();
    defs.extend([PointState::defs(), Security::defs(), SecurityState::defs(), Device::defs()].concat());
    defs.extend(
        [
            EndPoint::defs(),
            EndPointProfile::defs(),
            EndPointSecurity::defs(),
            EndPointState::defs(),
            EndPointStats::defs(),
        ]
        .concat(),
    );
    defs.extend(Moves::defs());
    defs.push(command(LOOK_AROUND, &[], &[Nearby::defs(), Neighbour::defs()].concat()));
    defs.push(command(
        STEER_CMD,
        &args(&[
            "MACAddress",
            "TargetBSSID",
            "OperatingClass",
            "Channel",
            "DisassocImminent",
            "DisassocTimer",
            "PhyType",
        ]),
        &[],
    ));
    defs.push(command(ASSOC_CONTROL_CMD, &args(&["MACAddress", "Block"]), &[]));
    defs.push(command(REQ_BEACON_CMD, &args(&["MACAddress", "OperatingClass", "Channel", "SSID"]), &[]));
    defs.push(command(AP_WPS_CMD, &[], &WpsOut::defs()));
    defs.push(command(EP_WPS_CMD, &[], &[]));
    defs.push(command(EP_STEER_CMD, &args(&["TargetBSSID"]), &[]));
    defs.extend([crate::associations::defs(), crate::refusals::defs(), crate::history::defs()].concat());
    defs.extend(Stats::defs().into_iter().filter(|def| def.path.starts_with("Device.WiFi.")));
    defs
}

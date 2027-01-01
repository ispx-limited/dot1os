//! TR-181 Wi-Fi Data Elements events emitted when stations associate, disassociate, or report beacons.

use dot1os_sdk::{Def, Mac, Number, Object, Text, Time, event, object};

/// Emitted when a station completes association to an access point.
pub const ASSOCIATED: &str = "Device.WiFi.DataElements.AssociationEvent.Associated!";
/// Emitted when a station disassociates from an access point.
pub const DISASSOCIATED: &str = "Device.WiFi.DataElements.DisassociationEvent.Disassociated!";
/// Internal event emitted when `hostapd` receives an 802.11k beacon report from an associated station.
pub const BEACON_REPORT: &str = "wifi.BeaconReport!";

object! {
    pub status struct Association in "" {
        TimeStamp: Time,
        BSSID: Mac,
        MACAddress: Mac,
        StatusCode: u32,
        OpClass: Number<0, 255>,
        Channel: Number<0, 255>,
        HTCapabilities: Text<16>,
        VHTCapabilities: Text<24>,
        HECapabilities: Text<32>,
        ClientCapabilities: Text<16>,
    }
}

object! {
    pub status struct Disassociation in "" {
        BSSID: Mac,
        MACAddress: Mac,
        ReasonCode: u32,
        TimeStamp: Time,
        BytesSent: u64,
        BytesReceived: u64,
        PacketsSent: u64,
        PacketsReceived: u64,
        ErrorsSent: u32,
        ErrorsReceived: u32,
        RetransCount: u32,
        LastDataDownlinkRate: u32,
        LastDataUplinkRate: u32,
        UtilizationReceive: Number<0, 255>,
        UtilizationTransmit: Number<0, 255>,
        EstMACDataRateDownlink: u32,
        EstMACDataRateUplink: u32,
        SignalStrength: Number<0, 255>,
        LastConnectTime: u32,
        Noise: Number<0, 255>,
        InitiatedBy: Number<0, 2>,
        OpClass: Number<0, 255>,
        Channel: Number<0, 255>,
    }
}

object! {
    pub status struct BeaconReport in "" {
        MACAddress: Mac,
        BSSID: Mac,
        SignalStrength: Number<0, 255>,
        RawReport: Text<128>,
    }
}

pub fn defs() -> Vec<Def> {
    vec![
        event(ASSOCIATED, &[Association::FIELDS]),
        event(DISASSOCIATED, &[Disassociation::FIELDS]),
        event(BEACON_REPORT, &[BeaconReport::FIELDS]),
    ]
}

pub fn associated(bssid: Mac, mac: Mac, op_class: u8, channel: u8) -> Association {
    Association {
        TimeStamp: Time::now(),
        BSSID: bssid,
        MACAddress: mac,
        StatusCode: 0,
        OpClass: Number(i64::from(op_class)),
        Channel: Number(i64::from(channel)),
        HTCapabilities: "".into(),
        VHTCapabilities: "".into(),
        HECapabilities: "".into(),
        ClientCapabilities: "".into(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn disassociated(
    bssid: Mac,
    mac: Mac,
    reason: u32,
    op_class: u8,
    channel: u8,
    rcpi: u8,
    dl_rate: u32,
    ul_rate: u32,
    last_connect_time: u32,
) -> Disassociation {
    Disassociation {
        BSSID: bssid,
        MACAddress: mac,
        ReasonCode: reason,
        TimeStamp: Time::now(),
        BytesSent: 0,
        BytesReceived: 0,
        PacketsSent: 0,
        PacketsReceived: 0,
        ErrorsSent: 0,
        ErrorsReceived: 0,
        RetransCount: 0,
        LastDataDownlinkRate: dl_rate,
        LastDataUplinkRate: ul_rate,
        UtilizationReceive: Number(0),
        UtilizationTransmit: Number(0),
        EstMACDataRateDownlink: dl_rate,
        EstMACDataRateUplink: ul_rate,
        SignalStrength: Number(i64::from(rcpi)),
        LastConnectTime: last_connect_time,
        Noise: Number(0),
        InitiatedBy: Number(0),
        OpClass: Number(i64::from(op_class)),
        Channel: Number(i64::from(channel)),
    }
}

pub fn beacon_report(mac: Mac, bssid: Mac, rcpi: u8, raw: &str) -> BeaconReport {
    BeaconReport { MACAddress: mac, BSSID: bssid, SignalStrength: Number(i64::from(rcpi)), RawReport: raw.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_association_and_disassociation_events() {
        let bssid = Mac([2, 0, 0, 0, 1, 0]);
        let sta = Mac([2, 0, 0, 0, 2, 9]);
        let join = associated(bssid, sta, 115, 36);
        assert_eq!((join.BSSID, join.MACAddress, join.StatusCode), (bssid, sta, 0));
        assert_eq!((join.OpClass.0, join.Channel.0), (115, 36));
        assert_eq!(Association::FIELDS.len(), 10);
        let leave = disassociated(bssid, sta, 8, 115, 36, 90, 866_700, 433_300, 120);
        assert_eq!((leave.BSSID, leave.MACAddress, leave.ReasonCode), (bssid, sta, 8));
        assert_eq!((leave.SignalStrength.0, leave.LastConnectTime), (90, 120));
        assert_eq!(Disassociation::FIELDS.len(), 23);
        assert_eq!(defs().len(), 3);
    }
}

//! TR-181 Wi-Fi Data Elements events emitted when stations associate, disassociate, or report beacons.

use dot1os_sdk::{Def, Mac, Number, Object, Time, event, object};

/// Emitted when a station completes association to an access point.
pub const ASSOCIATED: &str = "Device.WiFi.DataElements.AssociationEvent.Associated!";
/// Emitted when a station disassociates from an access point.
pub const DISASSOCIATED: &str = "Device.WiFi.DataElements.DisassociationEvent.Disassociated!";
/// Emitted when `hostapd` receives an 802.11k beacon report from an associated station.
pub const BEACON_REPORT: &str = "Device.WiFi.DataElements.X_ISPX-CO_BeaconReport!";

object! {
    pub status struct Association in "" {
        BSSID: Mac,
        MACAddress: Mac,
        StatusCode: u32,
        TimeStamp: Time,
    }
}

object! {
    pub status struct Disassociation in "" {
        BSSID: Mac,
        MACAddress: Mac,
        ReasonCode: u32,
        TimeStamp: Time,
    }
}

object! {
    pub status struct BeaconReport in "" {
        MACAddress: Mac,
        BSSID: Mac,
        SignalStrength: Number<0, 255>,
    }
}

pub fn defs() -> Vec<Def> {
    vec![
        event(ASSOCIATED, &[Association::FIELDS]),
        event(DISASSOCIATED, &[Disassociation::FIELDS]),
        event(BEACON_REPORT, &[BeaconReport::FIELDS]),
    ]
}

pub fn associated(bssid: Mac, mac: Mac) -> Association {
    Association { BSSID: bssid, MACAddress: mac, StatusCode: 0, TimeStamp: Time::now() }
}

pub fn disassociated(bssid: Mac, mac: Mac, reason: u32) -> Disassociation {
    Disassociation { BSSID: bssid, MACAddress: mac, ReasonCode: reason, TimeStamp: Time::now() }
}

pub fn beacon_report(mac: Mac, bssid: Mac, rcpi: u8) -> BeaconReport {
    BeaconReport { MACAddress: mac, BSSID: bssid, SignalStrength: Number(i64::from(rcpi)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_association_and_disassociation_events() {
        let bssid = Mac([2, 0, 0, 0, 1, 0]);
        let sta = Mac([2, 0, 0, 0, 2, 9]);
        let join = associated(bssid, sta);
        assert_eq!((join.BSSID, join.MACAddress, join.StatusCode), (bssid, sta, 0));
        let leave = disassociated(bssid, sta, 8);
        assert_eq!((leave.BSSID, leave.MACAddress, leave.ReasonCode), (bssid, sta, 8));
        assert_eq!(defs().len(), 3);
    }
}

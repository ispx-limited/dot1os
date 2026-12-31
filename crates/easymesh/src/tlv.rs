//! Typed codecs for IEEE 1905.1 and Wi-Fi EasyMesh onboarding and topology TLVs.

use crate::cmdu::RawTlv;

pub const TLV_END_OF_MESSAGE: u8 = 0x00;
pub const TLV_AL_MAC_ADDRESS: u8 = 0x01;
pub const TLV_MAC_ADDRESS: u8 = 0x02;
pub const TLV_DEVICE_INFORMATION: u8 = 0x03;
pub const TLV_NEIGHBOR_DEVICE: u8 = 0x07;
pub const TLV_LINK_METRIC_QUERY: u8 = 0x08;
pub const TLV_TX_LINK_METRIC: u8 = 0x09;
pub const TLV_RX_LINK_METRIC: u8 = 0x0a;
pub const TLV_VENDOR_SPECIFIC: u8 = 0x0b;
pub const TLV_SEARCHED_ROLE: u8 = 0x0d;
pub const TLV_AUTOCONFIG_FREQ_BAND: u8 = 0x0e;
pub const TLV_SUPPORTED_ROLE: u8 = 0x0f;
pub const TLV_SUPPORTED_FREQ_BAND: u8 = 0x10;
pub const TLV_WSC: u8 = 0x11;
pub const TLV_SUPPORTED_SERVICE: u8 = 0x80;
pub const TLV_SEARCHED_SERVICE: u8 = 0x81;
pub const TLV_AP_RADIO_IDENTIFIER: u8 = 0x82;
pub const TLV_AP_OPERATIONAL_BSS: u8 = 0x84;
pub const TLV_MULTIAP_PROFILE: u8 = 0xb3;

pub const ROLE_REGISTRAR: u8 = 0x00;

/// IEEE 1905.1 / EasyMesh frequency band codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Band {
    Ghz24,
    Ghz5,
    Ghz60,
    Ghz6,
}

impl Band {
    pub fn to_wire(self) -> u8 {
        match self {
            Band::Ghz24 => 0x00,
            Band::Ghz5 => 0x01,
            Band::Ghz60 => 0x02,
            Band::Ghz6 => 0x03,
        }
    }

    pub fn from_wire(code: u8) -> Option<Self> {
        match code {
            0x00 => Some(Band::Ghz24),
            0x01 => Some(Band::Ghz5),
            0x02 => Some(Band::Ghz60),
            0x03 => Some(Band::Ghz6),
            _ => None,
        }
    }

    /// WSC RF Bands bitmask (`0x01` = 2.4 GHz, `0x02` = 5 GHz, `0x04` = 60 GHz, `0x08` = 6 GHz).
    pub fn wsc_rf_bit(self) -> u8 {
        match self {
            Band::Ghz24 => 0x01,
            Band::Ghz5 => 0x02,
            Band::Ghz60 => 0x04,
            Band::Ghz6 => 0x08,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "2.4GHz" => Some(Band::Ghz24),
            "5GHz" => Some(Band::Ghz5),
            "6GHz" => Some(Band::Ghz6),
            "60GHz" => Some(Band::Ghz60),
            _ => None,
        }
    }

    pub fn as_name(self) -> &'static str {
        match self {
            Band::Ghz24 => "2.4GHz",
            Band::Ghz5 => "5GHz",
            Band::Ghz60 => "60GHz",
            Band::Ghz6 => "6GHz",
        }
    }
}

/// EasyMesh SupportedService / SearchedService entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Controller,
    Agent,
}

impl Service {
    pub fn to_wire(self) -> u8 {
        match self {
            Service::Controller => 0x00,
            Service::Agent => 0x01,
        }
    }

    pub fn from_wire(code: u8) -> Option<Self> {
        match code {
            0x00 => Some(Service::Controller),
            0x01 => Some(Service::Agent),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInterface {
    pub mac: [u8; 6],
    pub media_type: u16,
    pub media_info: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BssEntry {
    pub bssid: [u8; 6],
    pub ssid: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationalBss {
    pub ruid: [u8; 6],
    pub bsses: Vec<BssEntry>,
}

/// High-level decoded TLV variants (with `Unknown` preserving vendor/unhandled TLVs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tlv {
    AlMac([u8; 6]),
    Mac([u8; 6]),
    DeviceInfo { al_mac: [u8; 6], interfaces: Vec<DeviceInterface> },
    NeighborDevice { al_mac: [u8; 6], neighbors: Vec<([u8; 6], bool)> },
    VendorSpecific { oui: [u8; 3], data: Vec<u8> },
    SearchedRole(u8),
    AutoconfigFreqBand(Band),
    SupportedRole(u8),
    SupportedFreqBand(Band),
    Wsc(Vec<u8>),
    SupportedService(Vec<Service>),
    SearchedService(Vec<Service>),
    ApRadioIdentifier([u8; 6]),
    ApOperationalBss(Vec<OperationalBss>),
    MultiApProfile(u8),
    Unknown(RawTlv),
}

impl Tlv {
    pub fn encode(&self) -> RawTlv {
        match self {
            Tlv::AlMac(mac) => RawTlv { kind: TLV_AL_MAC_ADDRESS, value: mac.to_vec() },
            Tlv::Mac(mac) => RawTlv { kind: TLV_MAC_ADDRESS, value: mac.to_vec() },
            Tlv::DeviceInfo { al_mac, interfaces } => {
                let mut v = Vec::new();
                v.extend_from_slice(al_mac);
                v.push(interfaces.len() as u8);
                for iface in interfaces {
                    v.extend_from_slice(&iface.mac);
                    v.extend_from_slice(&iface.media_type.to_be_bytes());
                    v.push(iface.media_info.len() as u8);
                    v.extend_from_slice(&iface.media_info);
                }
                RawTlv { kind: TLV_DEVICE_INFORMATION, value: v }
            }
            Tlv::NeighborDevice { al_mac, neighbors } => {
                let mut v = Vec::with_capacity(6 + neighbors.len() * 7);
                v.extend_from_slice(al_mac);
                for (nmac, bridges) in neighbors {
                    v.extend_from_slice(nmac);
                    v.push(if *bridges { 0x80 } else { 0x00 });
                }
                RawTlv { kind: TLV_NEIGHBOR_DEVICE, value: v }
            }
            Tlv::VendorSpecific { oui, data } => {
                let mut v = Vec::with_capacity(3 + data.len());
                v.extend_from_slice(oui);
                v.extend_from_slice(data);
                RawTlv { kind: TLV_VENDOR_SPECIFIC, value: v }
            }
            Tlv::SearchedRole(role) => RawTlv { kind: TLV_SEARCHED_ROLE, value: vec![*role] },
            Tlv::AutoconfigFreqBand(band) => RawTlv { kind: TLV_AUTOCONFIG_FREQ_BAND, value: vec![band.to_wire()] },
            Tlv::SupportedRole(role) => RawTlv { kind: TLV_SUPPORTED_ROLE, value: vec![*role] },
            Tlv::SupportedFreqBand(band) => RawTlv { kind: TLV_SUPPORTED_FREQ_BAND, value: vec![band.to_wire()] },
            Tlv::Wsc(bytes) => RawTlv { kind: TLV_WSC, value: bytes.clone() },
            Tlv::SupportedService(list) => {
                let mut v = Vec::with_capacity(1 + list.len());
                v.push(list.len() as u8);
                v.extend(list.iter().map(|s| s.to_wire()));
                RawTlv { kind: TLV_SUPPORTED_SERVICE, value: v }
            }
            Tlv::SearchedService(list) => {
                let mut v = Vec::with_capacity(1 + list.len());
                v.push(list.len() as u8);
                v.extend(list.iter().map(|s| s.to_wire()));
                RawTlv { kind: TLV_SEARCHED_SERVICE, value: v }
            }
            Tlv::ApRadioIdentifier(ruid) => RawTlv { kind: TLV_AP_RADIO_IDENTIFIER, value: ruid.to_vec() },
            Tlv::ApOperationalBss(radios) => {
                let mut v = Vec::new();
                v.push(radios.len() as u8);
                for radio in radios {
                    v.extend_from_slice(&radio.ruid);
                    v.push(radio.bsses.len() as u8);
                    for bss in &radio.bsses {
                        v.extend_from_slice(&bss.bssid);
                        v.push(bss.ssid.len() as u8);
                        v.extend_from_slice(bss.ssid.as_bytes());
                    }
                }
                RawTlv { kind: TLV_AP_OPERATIONAL_BSS, value: v }
            }
            Tlv::MultiApProfile(profile) => RawTlv { kind: TLV_MULTIAP_PROFILE, value: vec![*profile] },
            Tlv::Unknown(raw) => raw.clone(),
        }
    }

    pub fn decode(raw: &RawTlv) -> Tlv {
        let v = raw.value.as_slice();
        match raw.kind {
            TLV_AL_MAC_ADDRESS if v.len() == 6 => Tlv::AlMac(v.try_into().unwrap()),
            TLV_MAC_ADDRESS if v.len() == 6 => Tlv::Mac(v.try_into().unwrap()),
            TLV_DEVICE_INFORMATION if v.len() >= 7 => {
                let al_mac = v[0..6].try_into().unwrap();
                let count = v[6] as usize;
                let mut off = 7;
                let mut interfaces = Vec::with_capacity(count);
                for _ in 0..count {
                    if off + 9 > v.len() {
                        return Tlv::Unknown(raw.clone());
                    }
                    let mac = v[off..off + 6].try_into().unwrap();
                    let media_type = u16::from_be_bytes([v[off + 6], v[off + 7]]);
                    let info_len = v[off + 8] as usize;
                    off += 9;
                    if off + info_len > v.len() {
                        return Tlv::Unknown(raw.clone());
                    }
                    interfaces.push(DeviceInterface { mac, media_type, media_info: v[off..off + info_len].to_vec() });
                    off += info_len;
                }
                Tlv::DeviceInfo { al_mac, interfaces }
            }
            TLV_NEIGHBOR_DEVICE if v.len() >= 6 && (v.len() - 6).is_multiple_of(7) => {
                let al_mac = v[0..6].try_into().unwrap();
                let mut neighbors = Vec::new();
                for chunk in v[6..].as_chunks::<7>().0 {
                    neighbors.push((chunk[0..6].try_into().unwrap(), chunk[6] & 0x80 != 0));
                }
                Tlv::NeighborDevice { al_mac, neighbors }
            }
            TLV_VENDOR_SPECIFIC if v.len() >= 3 => {
                Tlv::VendorSpecific { oui: v[0..3].try_into().unwrap(), data: v[3..].to_vec() }
            }
            TLV_SEARCHED_ROLE if v.len() == 1 => Tlv::SearchedRole(v[0]),
            TLV_AUTOCONFIG_FREQ_BAND if v.len() == 1 => {
                Band::from_wire(v[0]).map(Tlv::AutoconfigFreqBand).unwrap_or_else(|| Tlv::Unknown(raw.clone()))
            }
            TLV_SUPPORTED_ROLE if v.len() == 1 => Tlv::SupportedRole(v[0]),
            TLV_SUPPORTED_FREQ_BAND if v.len() == 1 => {
                Band::from_wire(v[0]).map(Tlv::SupportedFreqBand).unwrap_or_else(|| Tlv::Unknown(raw.clone()))
            }
            TLV_WSC => Tlv::Wsc(v.to_vec()),
            TLV_SUPPORTED_SERVICE if !v.is_empty() && v.len() == 1 + v[0] as usize => {
                Tlv::SupportedService(v[1..].iter().filter_map(|&b| Service::from_wire(b)).collect())
            }
            TLV_SEARCHED_SERVICE if !v.is_empty() && v.len() == 1 + v[0] as usize => {
                Tlv::SearchedService(v[1..].iter().filter_map(|&b| Service::from_wire(b)).collect())
            }
            TLV_AP_RADIO_IDENTIFIER if v.len() == 6 => Tlv::ApRadioIdentifier(v.try_into().unwrap()),
            TLV_AP_OPERATIONAL_BSS if !v.is_empty() => {
                let radio_count = v[0] as usize;
                let mut off = 1;
                let mut radios = Vec::with_capacity(radio_count);
                for _ in 0..radio_count {
                    if off + 7 > v.len() {
                        return Tlv::Unknown(raw.clone());
                    }
                    let ruid = v[off..off + 6].try_into().unwrap();
                    let bss_count = v[off + 6] as usize;
                    off += 7;
                    let mut bsses = Vec::with_capacity(bss_count);
                    for _ in 0..bss_count {
                        if off + 7 > v.len() {
                            return Tlv::Unknown(raw.clone());
                        }
                        let bssid = v[off..off + 6].try_into().unwrap();
                        let slen = v[off + 6] as usize;
                        off += 7;
                        if off + slen > v.len() {
                            return Tlv::Unknown(raw.clone());
                        }
                        let ssid = String::from_utf8_lossy(&v[off..off + slen]).into_owned();
                        off += slen;
                        bsses.push(BssEntry { bssid, ssid });
                    }
                    radios.push(OperationalBss { ruid, bsses });
                }
                Tlv::ApOperationalBss(radios)
            }
            TLV_MULTIAP_PROFILE if v.len() == 1 => Tlv::MultiApProfile(v[0]),
            _ => Tlv::Unknown(raw.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onboarding_tlvs_roundtrip() {
        let items = vec![
            Tlv::AlMac([0x02, 1, 2, 3, 4, 5]),
            Tlv::Mac([0x02, 1, 2, 3, 4, 6]),
            Tlv::SearchedRole(ROLE_REGISTRAR),
            Tlv::AutoconfigFreqBand(Band::Ghz5),
            Tlv::SupportedRole(ROLE_REGISTRAR),
            Tlv::SupportedFreqBand(Band::Ghz6),
            Tlv::SupportedService(vec![Service::Controller, Service::Agent]),
            Tlv::SearchedService(vec![Service::Controller]),
            Tlv::ApRadioIdentifier([0x02, 9, 8, 7, 6, 5]),
            Tlv::MultiApProfile(2),
            Tlv::ApOperationalBss(vec![OperationalBss {
                ruid: [0x02, 9, 8, 7, 6, 5],
                bsses: vec![BssEntry { bssid: [0x02, 9, 8, 7, 6, 6], ssid: "HomeNet".into() }],
            }]),
            Tlv::VendorSpecific { oui: [0x00, 0x37, 0x2a], data: vec![1, 2, 3] },
            Tlv::Unknown(RawTlv { kind: 0xfe, value: vec![0xaa, 0xbb] }),
        ];
        for item in items {
            let decoded = Tlv::decode(&item.encode());
            assert_eq!(decoded, item);
        }
    }
}

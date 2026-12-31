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
pub const TLV_DEVICE_IDENTIFICATION: u8 = 0x15;
pub const TLV_SUPPORTED_SERVICE: u8 = 0x80;
pub const TLV_SEARCHED_SERVICE: u8 = 0x81;
pub const TLV_AP_RADIO_IDENTIFIER: u8 = 0x82;
pub const TLV_AP_OPERATIONAL_BSS: u8 = 0x84;
pub const TLV_OPERATING_CHANNEL_REPORT: u8 = 0x8f;
pub const TLV_AP_METRICS: u8 = 0x94;
pub const TLV_ASSOC_STA_LINK_METRICS: u8 = 0x96;
pub const TLV_UNASSOC_STA_LINK_METRICS_QUERY: u8 = 0x97;
pub const TLV_UNASSOC_STA_LINK_METRICS_RESPONSE: u8 = 0x98;
pub const TLV_BEACON_METRICS_QUERY: u8 = 0x99;
pub const TLV_BEACON_METRICS_RESPONSE: u8 = 0x9a;
pub const TLV_STEERING_REQUEST: u8 = 0x9b;
pub const TLV_STEERING_BTM_REPORT: u8 = 0x9c;
pub const TLV_CLIENT_ASSOC_CONTROL_REQUEST: u8 = 0x9d;
pub const TLV_BACKHAUL_STEERING_REQUEST: u8 = 0x9e;
pub const TLV_BACKHAUL_STEERING_RESPONSE: u8 = 0x9f;
pub const TLV_MULTIAP_PROFILE: u8 = 0xb3;
pub const TLV_DEFAULT_8021Q_SETTINGS: u8 = 0xb5;
pub const TLV_TRAFFIC_SEPARATION_POLICY: u8 = 0xb6;
pub const TLV_AKM_SUITE_CAPABILITIES: u8 = 0xcc;
pub const TLV_BACKHAUL_BSS_CONFIGURATION: u8 = 0xd0;

pub const MEDIA_ETH_GBE: u16 = 0x0001;
pub const MEDIA_WIFI_5G_AC: u16 = 0x0105;
pub const MEDIA_WIFI_5G_AX: u16 = 0x0107;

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

/// IEEE 1905.1 Link Metric entry carried inside Transmitter (`0x09`) or Receiver (`0x0a`) TLVs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkMetricEntry {
    pub local_mac: [u8; 6],
    pub neighbor_mac: [u8; 6],
    pub media_type: u16,
    /// Link PHY rate in Mbps.
    pub phy_rate_mbps: u16,
    /// RCPI (`0..=220`, or `255` when unmeasured).
    pub rcpi: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaLinkMetric {
    pub bssid: [u8; 6],
    pub age_ms: u32,
    pub dl_kbps: u32,
    pub ul_kbps: u32,
    pub rcpi: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnassocStaMetric {
    pub sta_mac: [u8; 6],
    pub channel: u8,
    pub age_ms: u32,
    pub rcpi: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SteerTargetBss {
    pub bssid: [u8; 6],
    pub op_class: u8,
    pub channel: u8,
}

/// High-level decoded TLV variants (with `Unknown` preserving vendor/unhandled TLVs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tlv {
    AlMac([u8; 6]),
    Mac([u8; 6]),
    DeviceInfo {
        al_mac: [u8; 6],
        interfaces: Vec<DeviceInterface>,
    },
    NeighborDevice {
        al_mac: [u8; 6],
        neighbors: Vec<([u8; 6], bool)>,
    },
    TxLinkMetric {
        al_mac: [u8; 6],
        neighbor_al: [u8; 6],
        entries: Vec<LinkMetricEntry>,
    },
    RxLinkMetric {
        al_mac: [u8; 6],
        neighbor_al: [u8; 6],
        entries: Vec<LinkMetricEntry>,
    },
    VendorSpecific {
        oui: [u8; 3],
        data: Vec<u8>,
    },
    SearchedRole(u8),
    AutoconfigFreqBand(Band),
    SupportedRole(u8),
    SupportedFreqBand(Band),
    Wsc(Vec<u8>),
    SupportedService(Vec<Service>),
    SearchedService(Vec<Service>),
    ApRadioIdentifier([u8; 6]),
    ApOperationalBss(Vec<OperationalBss>),
    OperatingChannelReport {
        ruid: [u8; 6],
        classes: Vec<(u8, u8)>,
        tx_power: i8,
    },
    ApMetrics {
        bssid: [u8; 6],
        channel_util: u8,
        sta_count: u16,
        esp_be: [u8; 3],
    },
    AssociatedStaLinkMetrics {
        sta_mac: [u8; 6],
        entries: Vec<StaLinkMetric>,
    },
    UnassociatedStaLinkMetricsQuery {
        op_class: u8,
        channels: Vec<(u8, Vec<[u8; 6]>)>,
    },
    UnassociatedStaLinkMetricsResponse {
        op_class: u8,
        entries: Vec<UnassocStaMetric>,
    },
    BeaconMetricsQuery {
        sta_mac: [u8; 6],
        op_class: u8,
        channel: u8,
        bssid: [u8; 6],
        reporting_detail: u8,
        ssid: String,
    },
    BeaconMetricsResponse {
        sta_mac: [u8; 6],
        status: u8,
        elements: Vec<Vec<u8>>,
    },
    SteeringRequest {
        bssid: [u8; 6],
        mandate: bool,
        disassoc_imminent: bool,
        abridged: bool,
        window_sec: u16,
        disassoc_timer: u16,
        sta_macs: Vec<[u8; 6]>,
        targets: Vec<SteerTargetBss>,
    },
    SteeringBtmReport {
        bssid: [u8; 6],
        sta_mac: [u8; 6],
        status_code: u8,
        target_bssid: Option<[u8; 6]>,
    },
    ClientAssocControlRequest {
        bssid: [u8; 6],
        block: bool,
        validity_sec: u16,
        sta_macs: Vec<[u8; 6]>,
    },
    BackhaulSteeringRequest {
        sta_mac: [u8; 6],
        target_bssid: [u8; 6],
        op_class: u8,
        channel: u8,
    },
    BackhaulSteeringResponse {
        sta_mac: [u8; 6],
        target_bssid: [u8; 6],
        result_code: u8,
    },
    MultiApProfile(u8),
    Default8021QSettings {
        primary_vlan_id: u16,
        default_pcp: u8,
    },
    TrafficSeparationPolicy(Vec<(String, u16)>),
    DeviceIdentification {
        friendly_name: String,
        manufacturer: String,
        model: String,
    },
    AkmSuiteCapabilities {
        backhaul: Vec<[u8; 4]>,
        fronthaul: Vec<[u8; 4]>,
    },
    BackhaulBssConfiguration {
        bssid: [u8; 6],
        flags: u8,
    },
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
            Tlv::TxLinkMetric { al_mac, neighbor_al, entries } => {
                RawTlv { kind: TLV_TX_LINK_METRIC, value: encode_link_metric(al_mac, neighbor_al, entries) }
            }
            Tlv::RxLinkMetric { al_mac, neighbor_al, entries } => {
                RawTlv { kind: TLV_RX_LINK_METRIC, value: encode_link_metric(al_mac, neighbor_al, entries) }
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
            Tlv::OperatingChannelReport { ruid, classes, tx_power } => {
                let mut v = Vec::with_capacity(8 + classes.len() * 2);
                v.extend_from_slice(ruid);
                v.push(classes.len() as u8);
                for &(op_class, channel) in classes {
                    v.push(op_class);
                    v.push(channel);
                }
                v.push(*tx_power as u8);
                RawTlv { kind: TLV_OPERATING_CHANNEL_REPORT, value: v }
            }
            Tlv::ApMetrics { bssid, channel_util, sta_count, esp_be } => {
                let mut v = Vec::with_capacity(13);
                v.extend_from_slice(bssid);
                v.push(*channel_util);
                v.extend_from_slice(&sta_count.to_be_bytes());
                // Bit 7 indicates AC=BE Estimated Service Parameters are present (EasyMesh Table 33).
                v.push(0x80);
                v.extend_from_slice(esp_be);
                RawTlv { kind: TLV_AP_METRICS, value: v }
            }
            Tlv::AssociatedStaLinkMetrics { sta_mac, entries } => {
                let mut v = Vec::with_capacity(7 + entries.len() * 19);
                v.extend_from_slice(sta_mac);
                v.push(entries.len() as u8);
                for e in entries {
                    v.extend_from_slice(&e.bssid);
                    v.extend_from_slice(&e.age_ms.to_be_bytes());
                    v.extend_from_slice(&e.dl_kbps.to_be_bytes());
                    v.extend_from_slice(&e.ul_kbps.to_be_bytes());
                    v.push(e.rcpi);
                }
                RawTlv { kind: TLV_ASSOC_STA_LINK_METRICS, value: v }
            }
            Tlv::UnassociatedStaLinkMetricsQuery { op_class, channels } => {
                let mut v = vec![*op_class, channels.len() as u8];
                for (channel, stas) in channels {
                    v.push(*channel);
                    v.push(stas.len() as u8);
                    for sta in stas {
                        v.extend_from_slice(sta);
                    }
                }
                RawTlv { kind: TLV_UNASSOC_STA_LINK_METRICS_QUERY, value: v }
            }
            Tlv::UnassociatedStaLinkMetricsResponse { op_class, entries } => {
                let mut v = Vec::with_capacity(2 + entries.len() * 12);
                v.push(*op_class);
                v.push(entries.len() as u8);
                for e in entries {
                    v.extend_from_slice(&e.sta_mac);
                    v.push(e.channel);
                    v.extend_from_slice(&e.age_ms.to_be_bytes());
                    v.push(e.rcpi);
                }
                RawTlv { kind: TLV_UNASSOC_STA_LINK_METRICS_RESPONSE, value: v }
            }
            Tlv::BeaconMetricsQuery { sta_mac, op_class, channel, bssid, reporting_detail, ssid } => {
                let mut v = Vec::with_capacity(17 + ssid.len());
                v.extend_from_slice(sta_mac);
                v.push(*op_class);
                v.push(*channel);
                v.extend_from_slice(bssid);
                v.push(*reporting_detail);
                v.push(ssid.len() as u8);
                v.extend_from_slice(ssid.as_bytes());
                v.push(0); // element ID count
                RawTlv { kind: TLV_BEACON_METRICS_QUERY, value: v }
            }
            Tlv::BeaconMetricsResponse { sta_mac, status, elements } => {
                let mut v = Vec::with_capacity(8);
                v.extend_from_slice(sta_mac);
                v.push(*status);
                v.push(elements.len() as u8);
                for elem in elements {
                    v.push(elem.len() as u8);
                    v.extend_from_slice(elem);
                }
                RawTlv { kind: TLV_BEACON_METRICS_RESPONSE, value: v }
            }
            Tlv::SteeringRequest {
                bssid,
                mandate,
                disassoc_imminent,
                abridged,
                window_sec,
                disassoc_timer,
                sta_macs,
                targets,
            } => {
                let mut flags = 0u8;
                if *mandate {
                    flags |= 0x80;
                }
                if *disassoc_imminent {
                    flags |= 0x40;
                }
                if *abridged {
                    flags |= 0x20;
                }
                let mut v = Vec::with_capacity(13 + sta_macs.len() * 6 + targets.len() * 8);
                v.extend_from_slice(bssid);
                v.push(flags);
                v.extend_from_slice(&window_sec.to_be_bytes());
                v.extend_from_slice(&disassoc_timer.to_be_bytes());
                v.push(sta_macs.len() as u8);
                for sta in sta_macs {
                    v.extend_from_slice(sta);
                }
                v.push(targets.len() as u8);
                for t in targets {
                    v.extend_from_slice(&t.bssid);
                    v.push(t.op_class);
                    v.push(t.channel);
                }
                RawTlv { kind: TLV_STEERING_REQUEST, value: v }
            }
            Tlv::SteeringBtmReport { bssid, sta_mac, status_code, target_bssid } => {
                let mut v = Vec::with_capacity(19);
                v.extend_from_slice(bssid);
                v.extend_from_slice(sta_mac);
                v.push(*status_code);
                if let Some(target) = target_bssid {
                    v.extend_from_slice(target);
                }
                RawTlv { kind: TLV_STEERING_BTM_REPORT, value: v }
            }
            Tlv::ClientAssocControlRequest { bssid, block, validity_sec, sta_macs } => {
                let mut v = Vec::with_capacity(10 + sta_macs.len() * 6);
                v.extend_from_slice(bssid);
                // EasyMesh / Multi-AP Association Control: 0x00 = block, 0x01 = unblock.
                v.push(if *block { 0x00 } else { 0x01 });
                v.extend_from_slice(&validity_sec.to_be_bytes());
                v.push(sta_macs.len() as u8);
                for sta in sta_macs {
                    v.extend_from_slice(sta);
                }
                RawTlv { kind: TLV_CLIENT_ASSOC_CONTROL_REQUEST, value: v }
            }
            Tlv::BackhaulSteeringRequest { sta_mac, target_bssid, op_class, channel } => {
                let mut v = Vec::with_capacity(14);
                v.extend_from_slice(sta_mac);
                v.extend_from_slice(target_bssid);
                v.push(*op_class);
                v.push(*channel);
                RawTlv { kind: TLV_BACKHAUL_STEERING_REQUEST, value: v }
            }
            Tlv::BackhaulSteeringResponse { sta_mac, target_bssid, result_code } => {
                let mut v = Vec::with_capacity(13);
                v.extend_from_slice(sta_mac);
                v.extend_from_slice(target_bssid);
                v.push(*result_code);
                RawTlv { kind: TLV_BACKHAUL_STEERING_RESPONSE, value: v }
            }
            Tlv::MultiApProfile(profile) => RawTlv { kind: TLV_MULTIAP_PROFILE, value: vec![*profile] },
            Tlv::Default8021QSettings { primary_vlan_id, default_pcp } => {
                let mut v = Vec::with_capacity(3);
                v.extend_from_slice(&primary_vlan_id.to_be_bytes());
                v.push(*default_pcp);
                RawTlv { kind: TLV_DEFAULT_8021Q_SETTINGS, value: v }
            }
            Tlv::TrafficSeparationPolicy(entries) => {
                let mut v = Vec::new();
                v.push(entries.len() as u8);
                for (ssid, vid) in entries {
                    v.push(ssid.len() as u8);
                    v.extend_from_slice(ssid.as_bytes());
                    v.extend_from_slice(&vid.to_be_bytes());
                }
                RawTlv { kind: TLV_TRAFFIC_SEPARATION_POLICY, value: v }
            }
            Tlv::DeviceIdentification { friendly_name, manufacturer, model } => {
                let mut v = Vec::with_capacity(192);
                for s in [friendly_name, manufacturer, model] {
                    let mut buf = [0u8; 64];
                    let n = s.len().min(64);
                    buf[..n].copy_from_slice(&s.as_bytes()[..n]);
                    v.extend_from_slice(&buf);
                }
                RawTlv { kind: TLV_DEVICE_IDENTIFICATION, value: v }
            }
            Tlv::AkmSuiteCapabilities { backhaul, fronthaul } => {
                let mut v = Vec::with_capacity(2 + (backhaul.len() + fronthaul.len()) * 4);
                v.push(backhaul.len() as u8);
                for sel in backhaul {
                    v.extend_from_slice(sel);
                }
                v.push(fronthaul.len() as u8);
                for sel in fronthaul {
                    v.extend_from_slice(sel);
                }
                RawTlv { kind: TLV_AKM_SUITE_CAPABILITIES, value: v }
            }
            Tlv::BackhaulBssConfiguration { bssid, flags } => {
                let mut v = Vec::with_capacity(7);
                v.extend_from_slice(bssid);
                v.push(*flags);
                RawTlv { kind: TLV_BACKHAUL_BSS_CONFIGURATION, value: v }
            }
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
            TLV_TX_LINK_METRIC => decode_link_metric(v)
                .map(|(al_mac, neighbor_al, entries)| Tlv::TxLinkMetric { al_mac, neighbor_al, entries })
                .unwrap_or_else(|| Tlv::Unknown(raw.clone())),
            TLV_RX_LINK_METRIC => decode_link_metric(v)
                .map(|(al_mac, neighbor_al, entries)| Tlv::RxLinkMetric { al_mac, neighbor_al, entries })
                .unwrap_or_else(|| Tlv::Unknown(raw.clone())),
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
            TLV_OPERATING_CHANNEL_REPORT if v.len() >= 8 => {
                let ruid = v[0..6].try_into().unwrap();
                let count = v[6] as usize;
                let end = 7 + count * 2;
                if end + 1 != v.len() {
                    return Tlv::Unknown(raw.clone());
                }
                let mut classes = Vec::with_capacity(count);
                for chunk in v[7..end].as_chunks::<2>().0 {
                    classes.push((chunk[0], chunk[1]));
                }
                Tlv::OperatingChannelReport { ruid, classes, tx_power: v[end] as i8 }
            }
            TLV_AP_METRICS if v.len() >= 13 => Tlv::ApMetrics {
                bssid: v[0..6].try_into().unwrap(),
                channel_util: v[6],
                sta_count: u16::from_be_bytes([v[7], v[8]]),
                esp_be: v[10..13].try_into().unwrap(),
            },
            TLV_ASSOC_STA_LINK_METRICS if v.len() >= 7 => {
                let sta_mac = v[0..6].try_into().unwrap();
                let count = v[6] as usize;
                if v.len() != 7 + count * 19 {
                    return Tlv::Unknown(raw.clone());
                }
                let mut entries = Vec::with_capacity(count);
                for c in v[7..].as_chunks::<19>().0 {
                    entries.push(StaLinkMetric {
                        bssid: c[0..6].try_into().unwrap(),
                        age_ms: u32::from_be_bytes([c[6], c[7], c[8], c[9]]),
                        dl_kbps: u32::from_be_bytes([c[10], c[11], c[12], c[13]]),
                        ul_kbps: u32::from_be_bytes([c[14], c[15], c[16], c[17]]),
                        rcpi: c[18],
                    });
                }
                Tlv::AssociatedStaLinkMetrics { sta_mac, entries }
            }
            TLV_UNASSOC_STA_LINK_METRICS_QUERY if v.len() >= 2 => {
                let op_class = v[0];
                let count = v[1] as usize;
                let mut off = 2;
                let mut channels = Vec::with_capacity(count);
                for _ in 0..count {
                    if off + 2 > v.len() {
                        return Tlv::Unknown(raw.clone());
                    }
                    let channel = v[off];
                    let sta_count = v[off + 1] as usize;
                    off += 2;
                    if off + sta_count * 6 > v.len() {
                        return Tlv::Unknown(raw.clone());
                    }
                    let mut stas = Vec::with_capacity(sta_count);
                    for _ in 0..sta_count {
                        stas.push(v[off..off + 6].try_into().unwrap());
                        off += 6;
                    }
                    channels.push((channel, stas));
                }
                Tlv::UnassociatedStaLinkMetricsQuery { op_class, channels }
            }
            TLV_UNASSOC_STA_LINK_METRICS_RESPONSE if v.len() >= 2 => {
                let op_class = v[0];
                let count = v[1] as usize;
                if v.len() != 2 + count * 12 {
                    return Tlv::Unknown(raw.clone());
                }
                let mut entries = Vec::with_capacity(count);
                for c in v[2..].as_chunks::<12>().0 {
                    entries.push(UnassocStaMetric {
                        sta_mac: c[0..6].try_into().unwrap(),
                        channel: c[6],
                        age_ms: u32::from_be_bytes([c[7], c[8], c[9], c[10]]),
                        rcpi: c[11],
                    });
                }
                Tlv::UnassociatedStaLinkMetricsResponse { op_class, entries }
            }
            TLV_BEACON_METRICS_QUERY if v.len() >= 17 => {
                let slen = v[15] as usize;
                if 16 + slen >= v.len() {
                    return Tlv::Unknown(raw.clone());
                }
                Tlv::BeaconMetricsQuery {
                    sta_mac: v[0..6].try_into().unwrap(),
                    op_class: v[6],
                    channel: v[7],
                    bssid: v[8..14].try_into().unwrap(),
                    reporting_detail: v[14],
                    ssid: String::from_utf8_lossy(&v[16..16 + slen]).into_owned(),
                }
            }
            TLV_BEACON_METRICS_RESPONSE if v.len() >= 8 => {
                let sta_mac = v[0..6].try_into().unwrap();
                let status = v[6];
                let count = v[7] as usize;
                let mut off = 8;
                let mut elements = Vec::with_capacity(count);
                for _ in 0..count {
                    if off >= v.len() {
                        return Tlv::Unknown(raw.clone());
                    }
                    let elen = v[off] as usize;
                    off += 1;
                    if off + elen > v.len() {
                        return Tlv::Unknown(raw.clone());
                    }
                    elements.push(v[off..off + elen].to_vec());
                    off += elen;
                }
                Tlv::BeaconMetricsResponse { sta_mac, status, elements }
            }
            TLV_STEERING_REQUEST if v.len() >= 13 => {
                let bssid = v[0..6].try_into().unwrap();
                let flags = v[6];
                let window_sec = u16::from_be_bytes([v[7], v[8]]);
                let disassoc_timer = u16::from_be_bytes([v[9], v[10]]);
                let sta_count = v[11] as usize;
                let mut off = 12;
                if off + sta_count * 6 + 1 > v.len() {
                    return Tlv::Unknown(raw.clone());
                }
                let mut sta_macs = Vec::with_capacity(sta_count);
                for _ in 0..sta_count {
                    sta_macs.push(v[off..off + 6].try_into().unwrap());
                    off += 6;
                }
                let target_count = v[off] as usize;
                off += 1;
                if off + target_count * 8 != v.len() {
                    return Tlv::Unknown(raw.clone());
                }
                let mut targets = Vec::with_capacity(target_count);
                for _ in 0..target_count {
                    targets.push(SteerTargetBss {
                        bssid: v[off..off + 6].try_into().unwrap(),
                        op_class: v[off + 6],
                        channel: v[off + 7],
                    });
                    off += 8;
                }
                Tlv::SteeringRequest {
                    bssid,
                    mandate: flags & 0x80 != 0,
                    disassoc_imminent: flags & 0x40 != 0,
                    abridged: flags & 0x20 != 0,
                    window_sec,
                    disassoc_timer,
                    sta_macs,
                    targets,
                }
            }
            TLV_STEERING_BTM_REPORT if v.len() == 13 || v.len() == 19 => Tlv::SteeringBtmReport {
                bssid: v[0..6].try_into().unwrap(),
                sta_mac: v[6..12].try_into().unwrap(),
                status_code: v[12],
                target_bssid: (v.len() == 19).then(|| v[13..19].try_into().unwrap()),
            },
            TLV_CLIENT_ASSOC_CONTROL_REQUEST if v.len() >= 10 => {
                let count = v[9] as usize;
                if v.len() != 10 + count * 6 {
                    return Tlv::Unknown(raw.clone());
                }
                let sta_macs = v[10..].as_chunks::<6>().0.to_vec();
                Tlv::ClientAssocControlRequest {
                    bssid: v[0..6].try_into().unwrap(),
                    block: v[6] == 0x00,
                    validity_sec: u16::from_be_bytes([v[7], v[8]]),
                    sta_macs,
                }
            }
            TLV_BACKHAUL_STEERING_REQUEST if v.len() == 14 => Tlv::BackhaulSteeringRequest {
                sta_mac: v[0..6].try_into().unwrap(),
                target_bssid: v[6..12].try_into().unwrap(),
                op_class: v[12],
                channel: v[13],
            },
            TLV_BACKHAUL_STEERING_RESPONSE if v.len() == 13 => Tlv::BackhaulSteeringResponse {
                sta_mac: v[0..6].try_into().unwrap(),
                target_bssid: v[6..12].try_into().unwrap(),
                result_code: v[12],
            },
            TLV_MULTIAP_PROFILE if v.len() == 1 => Tlv::MultiApProfile(v[0]),
            TLV_DEFAULT_8021Q_SETTINGS if v.len() == 3 => {
                Tlv::Default8021QSettings { primary_vlan_id: u16::from_be_bytes([v[0], v[1]]), default_pcp: v[2] }
            }
            TLV_TRAFFIC_SEPARATION_POLICY if !v.is_empty() => {
                let count = v[0] as usize;
                let mut off = 1;
                let mut entries = Vec::with_capacity(count);
                for _ in 0..count {
                    if off >= v.len() {
                        return Tlv::Unknown(raw.clone());
                    }
                    let slen = v[off] as usize;
                    off += 1;
                    if off + slen + 2 > v.len() {
                        return Tlv::Unknown(raw.clone());
                    }
                    let ssid = String::from_utf8_lossy(&v[off..off + slen]).into_owned();
                    off += slen;
                    let vid = u16::from_be_bytes([v[off], v[off + 1]]);
                    off += 2;
                    entries.push((ssid, vid));
                }
                Tlv::TrafficSeparationPolicy(entries)
            }
            TLV_DEVICE_IDENTIFICATION if v.len() == 192 => Tlv::DeviceIdentification {
                friendly_name: decode_fixed_cstr(&v[0..64]),
                manufacturer: decode_fixed_cstr(&v[64..128]),
                model: decode_fixed_cstr(&v[128..192]),
            },
            TLV_AKM_SUITE_CAPABILITIES => {
                let Some((backhaul, rest)) = parse_suite_list(v) else {
                    return Tlv::Unknown(raw.clone());
                };
                let Some((fronthaul, tail)) = parse_suite_list(rest) else {
                    return Tlv::Unknown(raw.clone());
                };
                if !tail.is_empty() {
                    return Tlv::Unknown(raw.clone());
                }
                Tlv::AkmSuiteCapabilities { backhaul, fronthaul }
            }
            TLV_BACKHAUL_BSS_CONFIGURATION if v.len() == 7 => {
                Tlv::BackhaulBssConfiguration { bssid: v[0..6].try_into().unwrap(), flags: v[6] }
            }
            _ => Tlv::Unknown(raw.clone()),
        }
    }
}

fn decode_fixed_cstr(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn parse_suite_list(v: &[u8]) -> Option<(Vec<[u8; 4]>, &[u8])> {
    let count = *v.first()? as usize;
    let bytes = count.checked_mul(4)?;
    let body = v.get(1..1 + bytes)?;
    let rest = &v[1 + bytes..];
    let suites = body.as_chunks::<4>().0.to_vec();
    Some((suites, rest))
}

fn encode_link_metric(al_mac: &[u8; 6], neighbor_al: &[u8; 6], entries: &[LinkMetricEntry]) -> Vec<u8> {
    let mut v = Vec::with_capacity(12 + entries.len() * 17);
    v.extend_from_slice(al_mac);
    v.extend_from_slice(neighbor_al);
    for entry in entries {
        v.extend_from_slice(&entry.local_mac);
        v.extend_from_slice(&entry.neighbor_mac);
        v.extend_from_slice(&entry.media_type.to_be_bytes());
        v.extend_from_slice(&entry.phy_rate_mbps.to_be_bytes());
        v.push(entry.rcpi);
    }
    v
}

fn decode_link_metric(v: &[u8]) -> Option<([u8; 6], [u8; 6], Vec<LinkMetricEntry>)> {
    if v.len() < 12 || !(v.len() - 12).is_multiple_of(17) {
        return None;
    }
    let al_mac = v[0..6].try_into().unwrap();
    let neighbor_al = v[6..12].try_into().unwrap();
    let mut entries = Vec::new();
    for chunk in v[12..].as_chunks::<17>().0 {
        entries.push(LinkMetricEntry {
            local_mac: chunk[0..6].try_into().unwrap(),
            neighbor_mac: chunk[6..12].try_into().unwrap(),
            media_type: u16::from_be_bytes([chunk[12], chunk[13]]),
            phy_rate_mbps: u16::from_be_bytes([chunk[14], chunk[15]]),
            rcpi: chunk[16],
        });
    }
    Some((al_mac, neighbor_al, entries))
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
            Tlv::OperatingChannelReport { ruid: [0x02, 1, 2, 3, 4, 5], classes: vec![(115, 36)], tx_power: 20 },
            Tlv::ApMetrics { bssid: [0x02, 0, 0, 0, 1, 1], channel_util: 42, sta_count: 3, esp_be: [0xf9, 0x0f, 0x00] },
            Tlv::AssociatedStaLinkMetrics {
                sta_mac: [0x02, 0, 0, 0, 9, 1],
                entries: vec![StaLinkMetric {
                    bssid: [0x02, 0, 0, 0, 1, 1],
                    age_ms: 250,
                    dl_kbps: 866_700,
                    ul_kbps: 400_000,
                    rcpi: 120,
                }],
            },
            Tlv::UnassociatedStaLinkMetricsQuery { op_class: 115, channels: vec![(36, vec![[0x02, 0, 0, 0, 9, 1]])] },
            Tlv::UnassociatedStaLinkMetricsResponse {
                op_class: 115,
                entries: vec![UnassocStaMetric { sta_mac: [0x02, 0, 0, 0, 9, 1], channel: 36, age_ms: 500, rcpi: 132 }],
            },
            Tlv::BeaconMetricsQuery {
                sta_mac: [0x02, 0, 0, 0, 9, 1],
                op_class: 115,
                channel: 36,
                bssid: [0xff; 6],
                reporting_detail: 1,
                ssid: "Main".into(),
            },
            Tlv::BeaconMetricsResponse {
                sta_mac: [0x02, 0, 0, 0, 9, 1],
                status: 0,
                elements: vec![vec![0x27, 0x02, 0xaa, 0xbb]],
            },
            Tlv::SteeringRequest {
                bssid: [0x02, 0, 0, 0, 1, 1],
                mandate: true,
                disassoc_imminent: true,
                abridged: true,
                window_sec: 10,
                disassoc_timer: 49,
                sta_macs: vec![[0x02, 0, 0, 0, 9, 1]],
                targets: vec![SteerTargetBss { bssid: [0x02, 0, 0, 0, 2, 1], op_class: 115, channel: 36 }],
            },
            Tlv::SteeringBtmReport {
                bssid: [0x02, 0, 0, 0, 1, 1],
                sta_mac: [0x02, 0, 0, 0, 9, 1],
                status_code: 0,
                target_bssid: Some([0x02, 0, 0, 0, 2, 1]),
            },
            Tlv::ClientAssocControlRequest {
                bssid: [0x02, 0, 0, 0, 1, 1],
                block: true,
                validity_sec: 10,
                sta_macs: vec![[0x02, 0, 0, 0, 9, 1]],
            },
            Tlv::BackhaulSteeringRequest {
                sta_mac: [0x02, 0, 0, 0, 2, 1],
                target_bssid: [0x02, 0, 0, 0, 1, 1],
                op_class: 115,
                channel: 44,
            },
            Tlv::BackhaulSteeringResponse {
                sta_mac: [0x02, 0, 0, 0, 2, 1],
                target_bssid: [0x02, 0, 0, 0, 1, 1],
                result_code: 0,
            },
            Tlv::Default8021QSettings { primary_vlan_id: 10, default_pcp: 0 },
            Tlv::TrafficSeparationPolicy(vec![("Main".into(), 10), ("Guest".into(), 20)]),
            Tlv::DeviceIdentification {
                friendly_name: "WHW03 V2".into(),
                manufacturer: "Linksys".into(),
                model: "WHW03 V2".into(),
            },
            Tlv::AkmSuiteCapabilities {
                backhaul: vec![[0x00, 0x0f, 0xac, 0x08]],
                fronthaul: vec![[0x00, 0x0f, 0xac, 0x02], [0x00, 0x0f, 0xac, 0x08]],
            },
            Tlv::BackhaulBssConfiguration { bssid: [0x02, 0, 0, 0, 1, 9], flags: 0x40 },
            Tlv::TxLinkMetric {
                al_mac: [0x02, 0, 0, 0, 2, 0],
                neighbor_al: [0x02, 0, 0, 0, 1, 0],
                entries: vec![LinkMetricEntry {
                    local_mac: [0x02, 0, 0, 0, 2, 1],
                    neighbor_mac: [0x02, 0, 0, 0, 1, 1],
                    media_type: 0x0107,
                    phy_rate_mbps: 1201,
                    rcpi: 110,
                }],
            },
            Tlv::RxLinkMetric {
                al_mac: [0x02, 0, 0, 0, 2, 0],
                neighbor_al: [0x02, 0, 0, 0, 1, 0],
                entries: vec![LinkMetricEntry {
                    local_mac: [0x02, 0, 0, 0, 2, 1],
                    neighbor_mac: [0x02, 0, 0, 0, 1, 1],
                    media_type: 0x0001,
                    phy_rate_mbps: 1000,
                    rcpi: 255,
                }],
            },
            Tlv::Unknown(RawTlv { kind: 0xfe, value: vec![0xaa, 0xbb] }),
        ];
        for item in items {
            let decoded = Tlv::decode(&item.encode());
            assert_eq!(decoded, item);
        }
        // Truncated AkmSuiteCapabilities falls back cleanly to Unknown.
        let bad = RawTlv { kind: TLV_AKM_SUITE_CAPABILITIES, value: vec![2, 0, 0x0f, 0xac, 0x08] };
        assert_eq!(Tlv::decode(&bad), Tlv::Unknown(bad));
    }
}

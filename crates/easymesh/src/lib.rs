//! Pure-Rust IEEE 1905.1, WSC 2.0 M1/M2, and Wi-Fi EasyMesh R1/R2 onboarding protocol.
//!
//! No sockets, no filesystem access, and no `unsafe`. The `mesh` manager wraps this crate
//! with raw `0x893a` packet I/O and the TR-181 bus.
//!
//! Reference-first compatibility notes verified against Wi-Fi EasyMesh Specification v6.1,
//! IEEE 1905.1-2013 Table 6-6, prplMesh, RDK-B Unified-WiFi-Mesh-Software, and IOPSYS
//! (`ieee1905d`, `map-agent`, `map-controller`):
//!
//! - EtherType `0x893a` with multicast destination `01:80:c2:00:00:13`.
//! - IEEE 1905.1 AP-Autoconfiguration TLVs use `0x0d` (SearchedRole), `0x0e`
//!   (AutoconfigFreqBand), `0x0f` (SupportedRole), `0x10` (SupportedFreqBand), and `0x11` (WSC).
//!   EasyMesh Multi-AP extensions start at `0x80` (`SupportedService`), `0x81`
//!   (`SearchedService`), `0x82` (`AP Radio Identifier`), `0x84` (`AP Operational BSS`), and
//!   `0xb3` (`Multi-AP Profile`).
//! - WSC DH Group 5 (1536-bit MODP, RFC 3526) public keys are zero-padded left to 192 bytes;
//!   short encodings cause silent M2 rejection on third-party agents.
//! - WFA Vendor Extension (`0x1049`, OUI `00:37:2a`) parsers must ignore unknown or trailing
//!   subelements so Profile-2/3/4 extensions never break Profile-1/2 onboarding.
//! - Multi-AP Extension subelement `0x06` packs `bSTA` (`0x80`), `Backhaul BSS` (`0x40`),
//!   `Fronthaul BSS` (`0x20`), and `Tear Down` (`0x10`) in a single flags byte.
//! - `kdf_256` uses `"Wi-Fi Easy and Secure Key Derivation"` to derive 80 bytes:
//!   `auth_key` (32), `key_wrap_key` (16), and `emsk` (32).
//! - Unknown and vendor-specific (`0x0b`) TLVs are preserved untouched for interop.

#![forbid(unsafe_code)]

pub mod backhaul;
pub mod cmdu;
pub mod state;
pub mod steer;
pub mod tlv;
pub mod wsc;

pub use backhaul::{
    BLACKLIST_DURATION, BLACKLIST_FAIL_LIMIT, BLACKLIST_WINDOW, BackhaulBlacklist, BackhaulHealth, BackhaulPath,
    CHURN_WINDOW, DEFAULT_ETH_DEBOUNCE, DfsFallbackGuard, EthernetDebounce, HOP_PENALTY_RCPI, HYSTERESIS_RCPI,
    MAX_WIRELESS_HOPS, ParentCandidate, RCPI_HEALTHY, RCPI_WEAK, REVERSE_BACKOFF, STEER_COOLDOWN, SUSTAINED_INTERVALS,
    SteerDecision, TopologySteerer, classify_backhaul_health, generate_backhaul_passphrase, generate_backhaul_ssid,
};
pub use cmdu::{
    Cmdu, ETH_TYPE_1905, MAX_ETH_MTU, MSG_AP_AUTOCONFIG_RENEW, MSG_AP_AUTOCONFIG_RESPONSE, MSG_AP_AUTOCONFIG_SEARCH,
    MSG_AP_AUTOCONFIG_WSC, MSG_AP_METRICS_QUERY, MSG_AP_METRICS_RESPONSE, MSG_ASSOC_STA_LINK_METRICS_QUERY,
    MSG_ASSOC_STA_LINK_METRICS_RESPONSE, MSG_BACKHAUL_STEERING_REQUEST, MSG_BACKHAUL_STEERING_RESPONSE,
    MSG_BEACON_METRICS_QUERY, MSG_BEACON_METRICS_RESPONSE, MSG_CLIENT_ASSOC_CONTROL_REQUEST,
    MSG_CLIENT_STEERING_BTM_REPORT, MSG_CLIENT_STEERING_REQUEST, MSG_LINK_METRIC_QUERY, MSG_LINK_METRIC_RESPONSE,
    MSG_MULTI_AP_POLICY_CONFIG_REQUEST, MSG_OPERATING_CHANNEL_REPORT, MSG_STEERING_COMPLETED, MSG_TOPOLOGY_DISCOVERY,
    MSG_TOPOLOGY_QUERY, MSG_TOPOLOGY_RESPONSE, MSG_UNASSOC_STA_LINK_METRICS_QUERY,
    MSG_UNASSOC_STA_LINK_METRICS_RESPONSE, MULTICAST_1905, MidCache, RawTlv, Reassembler,
};
pub use state::{
    Agent, AgentAction, AuthMode, BssProfile, Controller, ControllerAction, ControllerConfig, OnboardingEvent,
    RadioInfo, Role, WPS_WINDOW, akm_allowed_for_profile, should_enter_agent,
};
pub use steer::{
    BLOCK_VALIDITY, BTM_WAIT, BUSY_BPS, CandidateAp, ClientReading, ClientSteerAction, ClientSteerOutcome,
    ClientSteerRecord, ClientSteerer, DEFAULT_WEAK_RCPI, DWELL_DURATION, FAILED_COOLDOWN, GIVEN_UP_COOLDOWN,
    MAX_FAILURES, MOVED_COOLDOWN, OPPORTUNISTIC_QUERY_RCPI, SEVERE_RCPI, STEER_MARGIN_RCPI,
};
pub use tlv::{
    Band, DeviceInterface, LinkMetricEntry, MEDIA_ETH_GBE, MEDIA_WIFI_5G_AC, MEDIA_WIFI_5G_AX, OperationalBss, Service,
    StaLinkMetric, SteerTargetBss, Tlv, UnassocStaMetric,
};
pub use wsc::{
    AUTH_OPEN, AUTH_SAE, AUTH_WPA2_PSK, AUTH_WPA2_SAE, ENCR_AES, ENCR_NONE, M1Context, MAP_EXT_BACKHAUL_BSS,
    MAP_EXT_BSTA, MAP_EXT_FRONTHAUL_BSS, MAP_EXT_TEARDOWN, WscCredential, WscM1, WscM2, build_m2,
};

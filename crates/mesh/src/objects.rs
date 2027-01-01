//! TR-181 objects, commands, and events owned by the `mesh` manager.

use dot1os_sdk::{Def, List, Mac, Number, Object, Place, Text, Time, choice, command, event, object};

pub const NETWORK: &str = "Device.WiFi.DataElements.Network.";
pub const NODES: &str = "Device.WiFi.DataElements.Network.Device.";
pub const HOSTS: &str = "Device.Hosts.Host.";
pub const AGENT_ONBOARD: &str = "Device.WiFi.DataElements.Network.AgentOnboard!";
pub const BACKHAUL_CHANGE: &str = "Device.WiFi.DataElements.Network.Device.{i}.BackhaulChange!";
pub const ONBOARD_FAULT: &str = "Device.WiFi.DataElements.Network.X_ISPX-CO_OnboardingFault!";
pub const ROLE_PATH: &str = "Device.WiFi.DataElements.Network.X_ISPX-CO_Role";
pub const STEERED: &str = "Device.WiFi.DataElements.Network.X_ISPX-CO_Steered!";
pub const CLIENT_STEERED: &str = "Device.WiFi.DataElements.Network.X_ISPX-CO_ClientSteered!";
pub const CONTROLLER_BTM_STEER: &str = "Device.WiFi.DataElements.Network.ControllerBTMSteer!";

choice!(Role { Controller, Agent, Auto });
choice!(ControllerOpMode { NotSupported, SupportedNotEnabled, Running });
choice!(WpsStatus { Disabled, Error, Unconfigured, Configured, SetupLocked, InProgress });
choice!(MeshState { Idle, Searching, Onboarding, Connected, Weak, Down });
choice!(JoinState { Idle, Waiting, Joined, Rejected, Timeout });

object! {
    pub config struct NetConfig in "Device.WiFi.DataElements.Network." {
        Role as "X_ISPX-CO_Role": Role = "Controller",
        AllowedAgents as "X_ISPX-CO_AllowedAgents": List<Mac, 32> = "",
        PrimaryVLANID as "X_ISPX-CO_PrimaryVLANID": Number<0, 4094> = "0",
        /// Comma-separated `SSID:VLANID` mappings (for example `Main:10,Guest:20`).
        TrafficSeparation as "X_ISPX-CO_TrafficSeparation": Text<256> = "",
        EthDebounceSec as "X_ISPX-CO_EthDebounceSec": Number<1, 60> = "5",
    }
}

object! {
    pub status struct NetState in "Device.WiFi.DataElements.Network." {
        ControllerID: Text<64>,
        ColocatedAgentID: Mac,
    }
}

object! {
    pub config struct Node in "Device.WiFi.DataElements.Network.Device.{i}." by ID {
        ID: Place = "",
    }
}

object! {
    pub config struct NodeWpsConfig in "Device.WiFi.DataElements.Network.Device.{i}.WPS." {
        Enable: bool = "true",
    }
}

object! {
    pub status struct NodeWpsState in "Device.WiFi.DataElements.Network.Device.{i}.WPS." {
        Status: WpsStatus,
    }
}

object! {
    pub status struct NodeState in "Device.WiFi.DataElements.Network.Device.{i}." {
        ControllerOperationMode: ControllerOpMode,
        Manufacturer: Text<64>,
        ManufacturerModel: Text<64>,
        SerialNumber: Text<64>,
        SoftwareVersion: Text<64>,
        MeshState as "X_ISPX-CO_MeshState": MeshState,
        JoinState as "X_ISPX-CO_JoinState": JoinState,
    }
}

object! {
    pub view struct NodeId in "Device.WiFi.DataElements.Network.Device.{i}." {
        ID: Text<64>,
    }
}

object! {
    /// Per-radio steering policy kept under `DataElements` so `wifi` and controllers share one table.
    pub config struct NodeRadio in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}." by ID {
        ID: Place = "",
        /// 0 is never, 2 is ask, and 1 is force.
        SteeringPolicy: Number<0, 2> = "1",
        /// In half dB from -110 dBm, so 70 is -75 dBm.
        RCPISteeringThreshold: Number<0, 220> = "70",
    }
}

object! {
    pub view struct NodeRadioId in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}." {
        ID: Text<64>,
    }
}

object! {
    pub status struct CurrentOpClass
        in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.CurrentOperatingClassProfile.{i}." by Class {
        Class: Number<0, 255>,
        Channel: Number<0, 255>,
        TxPower: Number<-127, 127>,
        TransmitPowerLimit: Number<-127, 127>,
        TimeStamp: Time,
    }
}

object! {
    pub status struct UnassociatedSta
        in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.UnassociatedSTA.{i}." by MACAddress {
        MACAddress: Mac,
        /// Strict IEEE 802.11 RCPI (`0..220`, or `255` when unmeasured).
        SignalStrength: Number<0, 255>,
        OperatingClass: Number<0, 255>,
        Channel: Number<0, 255>,
        MaxSupportedBandwidth: Number<0, 65535>,
    }
}

object! {
    pub status struct Bss in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}." by BSSID {
        BSSID: Mac,
        SSID: Text<32>,
        BackhaulUse: bool,
        FronthaulUse: bool,
    }
}

object! {
    pub status struct BackhaulState in "Device.WiFi.DataElements.Network.Device.{i}." {
        BackhaulMACAddress: Text<17>,
        BackhaulALID: Text<17>,
        BackhaulMediaType: Text<32>,
        BackhaulPHYRate: u32,
    }
}

object! {
    pub status struct BackhaulStats in "Device.WiFi.DataElements.Network.Device.{i}.MultiAPDevice.Backhaul.Stats." {
        BytesSent: u64,
        BytesReceived: u64,
        PacketsSent: u64,
        PacketsReceived: u64,
        ErrorsSent: u32,
        ErrorsReceived: u32,
        /// Strict IEEE 802.11 RCPI (`0..220`, or `255` when unmeasured).
        SignalStrength: Number<0, 255>,
    }
}

object! {
    /// TR-181 2.22.0 `STA.{i}.` with strict RCPI (`0..220`, or `255` unmeasured) and host identity.
    pub status struct Station in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}." by MACAddress {
        MACAddress: Mac,
        TimeStamp: Time,
        SignalStrength: Number<0, 255>,
        LastDataDownlinkRate: Option<u32>,
        LastDataUplinkRate: Option<u32>,
        EstMACDataRateDownlink: Option<u32>,
        EstMACDataRateUplink: Option<u32>,
        BytesSent: u64,
        BytesReceived: u64,
        PacketsSent: u64,
        PacketsReceived: u64,
        ErrorsSent: u32,
        ErrorsReceived: u32,
        RetransCount: u32,
        IPV4Address: Text<15>,
        IPV6Address: Text<45>,
        Hostname: Text<64>,
    }
}

object! {
    pub status struct SteeringSummary
        in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringSummaryStats." {
        NoCandidateAPFailures: u64,
        BlacklistAttempts: u64,
        BlacklistSuccesses: u64,
        BlacklistFailures: u64,
        BTMAttempts: u64,
        BTMSuccesses: u64,
        BTMFailures: u64,
        BTMQueryResponses: u64,
        LastSteerTime: u32,
    }
}

object! {
    pub status struct Past
        in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}." {
        Time: Time,
        APOrigin: Text<17>,
        TriggerEvent: Text<32>,
        SteeringApproach: Text<16>,
        APDestination: Text<17>,
        SteeringDuration: u32,
        UpTime as "X_ISPX-CO_UpTime": u32,
        Outcome as "X_ISPX-CO_Outcome": Text<16>,
        SignalBefore as "X_ISPX-CO_SignalBefore": Number<-200, 0>,
        SignalAfter as "X_ISPX-CO_SignalAfter": Option<Number<-200, 0>>,
    }
}

object! {
    /// TR-181 2.22.0 `Device.Hosts.Host.{i}.` (non-deleted leaves only).
    pub status struct Host in "Device.Hosts.Host.{i}." by PhysAddress {
        PhysAddress: Mac,
        IPAddress: Text<45>,
        DHCPClient: Text<256>,
        AssociatedDevice: Text<256>,
        Layer1Interface: Text<256>,
        Layer3Interface: Text<256>,
        InterfaceType: Text<16>,
        HostName: Text<64>,
        Active: bool,
        ActiveLastChange: Time,
    }
}

object! {
    pub status struct Onboarded in "" {
        DeviceID: Mac,
        BackhaulSta: Text<17>,
        BackhaulMACAddress: Text<17>,
        BackhaulALID: Text<17>,
        Role as "X_ISPX-CO_Role": Text<16>,
        ViaAllowlist as "X_ISPX-CO_ViaAllowlist": bool,
        AlreadyEnrolled as "X_ISPX-CO_AlreadyEnrolled": bool,
    }
}

object! {
    pub status struct Fault in "" {
        ID: Mac,
        Reason: Text<128>,
    }
}

object! {
    pub status struct BackhaulChanged in "" {
        MACAddress: Mac,
        TargetBSSID: Text<17>,
        ResultCode: Text<16>,
        ReasonCode: Text<32>,
        BackhaulMediaType as "X_ISPX-CO_BackhaulMediaType": Text<32>,
    }
}

object! {
    pub status struct ControllerBtmSteer in "" {
        BSSID: Mac,
        STAMAC: Mac,
        BTMStatusCode: Text<32>,
    }
}

object! {
    pub status struct CommandStatus in "" {
        Status: Text<32>,
    }
}

object! {
    pub status struct ClientSteerEvent in "" {
        MACAddress: Mac,
        APOrigin: Text<17>,
        TriggerEvent: Text<32>,
        SteeringApproach: Text<16>,
        APDestination: Text<17>,
        SteeringDuration: u32,
        Outcome as "X_ISPX-CO_Outcome": Text<16>,
        SignalBefore as "X_ISPX-CO_SignalBefore": Number<-200, 0>,
        SignalAfter as "X_ISPX-CO_SignalAfter": Option<Number<-200, 0>>,
    }
}

object! {
    pub status struct SteerTarget in "" {
        TargetBSS: Mac,
        Channel: Option<Number<0, 255>>,
        TimeOut: Option<u32>,
    }
}

pub fn defs() -> Vec<Def> {
    let mut defs = Vec::new();
    defs.extend(NetConfig::defs());
    defs.extend(NetState::defs());
    defs.extend(Node::defs());
    defs.extend(NodeWpsConfig::defs());
    defs.extend(NodeWpsState::defs());
    defs.extend(NodeState::defs());
    defs.extend(NodeRadio::defs());
    defs.extend(CurrentOpClass::defs());
    defs.extend(UnassociatedSta::defs());
    defs.extend(Bss::defs());
    defs.extend(BackhaulState::defs());
    defs.extend(BackhaulStats::defs());
    defs.extend(Station::defs());
    defs.extend(SteeringSummary::defs());
    defs.extend(Past::defs());
    defs.extend(Host::defs());
    defs.push(command("Device.WiFi.DataElements.Network.Device.{i}.InitiateWPSPBC()", &[], &CommandStatus::defs()));
    defs.push(command(
        "Device.WiFi.DataElements.Network.Device.{i}.MultiAPDevice.Backhaul.SteerWiFiBackhaul()",
        &SteerTarget::defs(),
        &CommandStatus::defs(),
    ));
    defs.push(event(AGENT_ONBOARD, &[Onboarded::FIELDS]));
    defs.push(event(BACKHAUL_CHANGE, &[BackhaulChanged::FIELDS]));
    defs.push(event(ONBOARD_FAULT, &[Fault::FIELDS]));
    defs.push(event(CLIENT_STEERED, &[ClientSteerEvent::FIELDS]));
    defs.push(event(CONTROLLER_BTM_STEER, &[ControllerBtmSteer::FIELDS]));
    defs
}

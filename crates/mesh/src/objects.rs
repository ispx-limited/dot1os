//! TR-181 objects, commands, and events owned by the `mesh` manager.

use dot1os_sdk::{Def, List, Mac, Number, Object, Place, Text, Time, choice, command, event, object};

pub const NETWORK: &str = "Device.WiFi.DataElements.Network.";
pub const NODES: &str = "Device.WiFi.DataElements.Network.Device.";
pub const AGENT_ONBOARD: &str = "Device.WiFi.DataElements.Network.AgentOnboard!";
pub const ONBOARD_FAULT: &str = "Device.WiFi.DataElements.Network.X_ISPX-CO_OnboardingFault!";
pub const ROLE_PATH: &str = "Device.WiFi.DataElements.Network.X_ISPX-CO_Role";
pub const STEERED: &str = "Device.WiFi.DataElements.Network.X_ISPX-CO_Steered!";

choice!(Role { Controller, Agent, Auto });
choice!(ControllerOpMode { NotSupported, SupportedNotEnabled, Running });
choice!(WpsStatus { Disabled, Error, Unconfigured, Configured, SetupLocked, InProgress });
choice!(MeshState { Idle, Searching, Onboarding, Connected, Weak, Down });
choice!(JoinState { Idle, Waiting, Joined, Rejected, Timeout });

object! {
    pub config struct NetConfig in "Device.WiFi.DataElements.Network." {
        Role as "X_ISPX-CO_Role": Role = "Controller",
        AllowedAgents as "X_ISPX-CO_AllowedAgents": List<Mac, 32> = "",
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
    pub status struct Bss in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}." by BSSID {
        BSSID: Mac,
        SSID: Text<32>,
    }
}

object! {
    pub status struct Station in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}." by MACAddress {
        MACAddress: Mac,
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
    pub status struct Onboarded in "" {
        ID: Mac,
        Role: Text<16>,
        ViaAllowlist: bool,
        AlreadyEnrolled: bool,
    }
}

object! {
    pub status struct Fault in "" {
        ID: Mac,
        Reason: Text<128>,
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
    defs.extend(Bss::defs());
    defs.extend(Station::defs());
    defs.extend(Past::defs());
    defs.push(command("Device.WiFi.DataElements.Network.Device.{i}.InitiateWPSPBC()", &[], &[]));
    defs.push(event(AGENT_ONBOARD, &[Onboarded::FIELDS]));
    defs.push(event(ONBOARD_FAULT, &[Fault::FIELDS]));
    defs
}

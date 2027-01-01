//! TR-181 2.20 objects, commands and events for `Device.SoftwareModules.` (decision 0039).

use dot1os_sdk::{
    Def, Field, List, Number, Object, Secret, Text, Time, choice, command, event, object, slow_command, sync_command,
};

pub const ROOT: &str = "Device.SoftwareModules.";
pub const EXEC_ENVS: &str = "Device.SoftwareModules.ExecEnv.";
pub const DEPLOYMENT_UNITS: &str = "Device.SoftwareModules.DeploymentUnit.";
pub const EXECUTION_UNITS: &str = "Device.SoftwareModules.ExecutionUnit.";
pub const DU_STATE_CHANGE: &str = "Device.SoftwareModules.DUStateChange!";

/// Names that may appear in `ExecEnv.{i}.X_ISPX-CO_Allowed`.
pub const ALLOWED_NAMES: &[&str] = &["ShareParentNetwork", "HostObject", "Privileged"];

/// Shared list type matching `management` to avoid extra SDK monomorphizations.
pub type TextList = List<Text<256>, 32>;

choice!(ExecEnvRunStatus { Up, Error, Disabled, Restarting });
choice!(DuStatus { Installing, Installed, Updating, Uninstalling, Uninstalled });
choice!(EuStatus { Idle, Starting, Active, Stopping, Restarting });
choice!(RequestedState { Idle, Active });
choice!(RetainPolicy { UntilStopped, Forever });
choice!(FaultCode {
    NoFault,
    FailureOnStart,
    FailureOnAutoStart,
    FailureOnStop,
    FailureWhileActive,
    DependencyFailure,
    UnStartable
});

object! {
    /// Configurable execution environment settings.
    pub config struct ExecEnvConfig in "Device.SoftwareModules.ExecEnv.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        /// Total memory budget in KiB across all apps in this environment.
        AllocatedMemory: Number<-1, 4_194_304> = "65536",
        /// Total flash budget in KiB across all apps in this environment.
        AllocatedDiskSpace: Number<-1, 4_194_304> = "8192",
        AllocatedCPUPercent: Number<-1, 100> = "50",
        /// Permissions beyond the default fence: ShareParentNetwork, HostObject, Privileged.
        Allowed as "X_ISPX-CO_Allowed": TextList = "",
        /// Allowed HTTPS OCI registry host/path prefixes (empty = any HTTPS registry). Editable over TR-369.
        AllowedRegistries as "X_ISPX-CO_AllowedRegistries": TextList = "",
        /// Require a valid ML-DSA-65 (or interim ECDSA P-384) signature from `Device.DeviceInfo.X_ISPX-CO_ImageKey.` for apps.
        RequireSignature as "X_ISPX-CO_RequireSignature": bool = "false",
        /// IPv4 CIDR reserved for per-app /30 links. Must not overlap any other network.
        NetworkRange as "X_ISPX-CO_NetworkRange": Text<64> = "172.30.0.0/16",
        /// Target flash endurance lifetime in years for automatic daily write budget calculation.
        FlashLifeYears as "X_ISPX-CO_FlashLifeYears": Number<1, 100> = "10",
        /// Optional provider override for total daily flash writes across all apps in KiB (0 = auto).
        DailyFlashBudgetKiB as "X_ISPX-CO_DailyFlashBudgetKiB": Number<0, 4_194_304> = "0",
    }
}

object! {
    /// Runtime state of an execution environment.
    pub status struct ExecEnvState in "Device.SoftwareModules.ExecEnv.{i}." {
        Name: Text<64>,
        Status: ExecEnvRunStatus,
        Type: Text<32>,
        Vendor: Text<64>,
        Version: Text<32>,
        AvailableDiskSpace: Number<-1, 4_194_304>,
        AvailableRoles: TextList,
        MarkedApps as "X_ISPX-CO_MarkedApps": TextList,
        FlashMaxEraseCount as "X_ISPX-CO_FlashMaxEraseCount": u32,
        FlashEraseCycles as "X_ISPX-CO_FlashEraseCycles": u32,
        FlashWearPercent as "X_ISPX-CO_FlashWearPercent": u32,
        FlashBadBlocks as "X_ISPX-CO_FlashBadBlocks": u32,
        FlashDailyBudgetKiB as "X_ISPX-CO_FlashDailyBudgetKiB": u32,
        FlashWrittenTodayKiB as "X_ISPX-CO_FlashWrittenTodayKiB": u32,
    }
}

object! {
    /// Persistent application data volume attached to an execution environment.
    pub config struct ExecEnvApplicationData in "Device.SoftwareModules.ExecEnv.{i}.ApplicationData.{i}." by Alias {
        Alias: Text<64> = "",
        Name: Text<64> = "",
        /// Volume capacity in MiB.
        Capacity: Number<1, 4096> = "1",
        Encrypted: bool = "false",
        Retain: RetainPolicy = "Forever",
        AccessPath: Text<256> = "",
        ApplicationUUID: Text<64> = "",
    }
}

object! {
    /// Runtime utilization reported for one `ApplicationData` volume.
    pub status struct ExecEnvApplicationDataState in "Device.SoftwareModules.ExecEnv.{i}.ApplicationData.{i}." {
        /// Space used in MiB (rounded up).
        Utilization: u32,
    }
}

object! {
    /// Installed deployment unit configuration. Persisted across restarts.
    pub config struct DeploymentUnitConfig in "Device.SoftwareModules.DeploymentUnit.{i}." by UUID {
        UUID: Text<64> = "",
        Alias: Text<64> = "",
        Name: Text<64> = "",
        URL: Text<2048> = "",
        Version: Text<32> = "",
        ExecutionEnvRef: Text<128> = "",
        /// Base64 ML-DSA-65 (or interim ECDSA P-384) signature over `dot1os-app-v1\nsha256:<digest>\n`.
        Signature as "X_ISPX-CO_Signature": Text<6144> = "",
    }
}

object! {
    /// Runtime status of a deployment unit.
    pub status struct DeploymentUnitState in "Device.SoftwareModules.DeploymentUnit.{i}." {
        DUID: Text<64>,
        Status: DuStatus,
        Resolved: bool,
        ExecutionUnitList: TextList,
        Installed: Time,
        LastUpdate: Time,
    }
}

object! {
    /// Execution unit configuration. Persisted across restarts.
    pub config struct ExecutionUnitConfig in "Device.SoftwareModules.ExecutionUnit.{i}." by EUID {
        EUID: Text<64> = "",
        Alias: Text<64> = "",
        Name: Text<64> = "",
        AutoStart: bool = "true",
        Privileged: bool = "false",
        AllocatedMemory: Number<-1, 4_194_304> = "8192",
        AllocatedDiskSpace: Number<-1, 4_194_304> = "0",
        AllocatedCPUPercent: Number<-1, 100> = "-1",
        RequiredRoles: TextList = "",
        OptionalRoles: TextList = "",
        RegisterTrustPaths: TextList = "",
        ExecutionEnvRef: Text<128> = "",
    }
}

object! {
    /// Network configuration of an execution unit.
    pub config struct ExecutionUnitNetworkConfig in "Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig." {
        ShareParentNetwork: bool = "false",
        AccessInterfaces: TextList = "",
    }
}

object! {
    /// Network status published for an execution unit.
    pub status struct ExecutionUnitNetworkState in "Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig." {
        AccessInterfaceRefList: TextList,
        PortMappingRefList: TextList,
    }
}

object! {
    /// Host-side veth name published for `network` on the internal `apps.` bus prefix.
    pub status struct AppNetState in "apps.ExecutionUnit.{i}." {
        Interface: Text<16>,
    }
}

object! {
    /// Port mappings persisted on an execution unit.
    pub config struct ExecutionUnitPortMapping in "Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.PortMapping.{i}." by Alias {
        Alias: Text<64> = "",
        Interface: Text<128> = "",
        ExternalPort: Number<0, 65535> = "0",
        ExternalPortEndRange: Number<0, 65535> = "0",
        InternalPort: Number<0, 65535> = "0",
        Protocol: Text<8> = "TCP",
    }
}

object! {
    /// Host mounts persisted on an execution unit.
    pub config struct ExecutionUnitHostObject in "Device.SoftwareModules.ExecutionUnit.{i}.HostObject.{i}." by Alias {
        Alias: Text<64> = "",
        Source: Text<256> = "",
        Destination: Text<256> = "",
        Options: Text<64> = "",
    }
}

object! {
    /// Auto-restart policy for an execution unit.
    pub config struct ExecutionUnitAutoRestart in "Device.SoftwareModules.ExecutionUnit.{i}.AutoRestart." {
        Enable: bool = "false",
        RetryMinimumWaitInterval: u32 = "5",
        RetryMaximumWaitInterval: u32 = "300",
        RetryIntervalMultiplier: u32 = "2000",
        MaximumRetryCount: u32 = "5",
        ResetPeriod: u32 = "600",
    }
}

object! {
    /// Environment variables persisted on an execution unit.
    pub config struct ExecutionUnitEnvVar in "Device.SoftwareModules.ExecutionUnit.{i}.EnvVariable.{i}." by Alias {
        Alias: Text<64> = "",
        Key: Text<128> = "",
        Value: Text<512> = "",
    }
}

object! {
    /// Runtime status of an execution unit.
    pub status struct ExecutionUnitState in "Device.SoftwareModules.ExecutionUnit.{i}." {
        Status: EuStatus,
        ExecutionFaultCode: FaultCode,
        ExecutionFaultMessage: Text<256>,
        Version: Text<32>,
        DiskSpaceInUse: Number<-1, 4_194_304>,
        MemoryInUse: Number<-1, 4_194_304>,
        References: TextList,
        ApplicationDataList: TextList,
        Marked as "X_ISPX-CO_Marked": bool,
        MarkedReasons as "X_ISPX-CO_MarkedReasons": TextList,
        FlashBudgetExceeded as "X_ISPX-CO_FlashBudgetExceeded": bool,
        FlashWrittenTodayKiB as "X_ISPX-CO_FlashWrittenTodayKiB": u32,
    }
}

object! {
    /// Roles defined by the USP agent, used to validate app requests.
    pub view struct TrustRole in "Device.LocalAgent.ControllerTrust.Role.{i}." {
        Enable: bool,
        Alias: Text<64>,
        Name: Text<64>,
        InspectsHome as "X_ISPX-CO_InspectsHome": bool,
    }
}

object! {
    /// Trusted firmware/app signing keys published by `init` / `device`.
    pub view struct ImageKey in "Device.DeviceInfo.X_ISPX-CO_ImageKey.{i}." {
        Enable: bool,
        Key: Text<4096>,
    }
}

object! {
    /// Arguments shared by `InstallDU()` and `DeploymentUnit.{i}.Update()`.
    pub config struct UnitInput in "" {
        URL: Text<2048> = "",
        Username: Text<256> = "",
        Password: Secret<256> = "",
        Privileged: bool = "false",
        DisableAutoStart: bool = "false",
        RequiredRoles: TextList = "",
        OptionalRoles: TextList = "",
        RegisterTrustPaths: TextList = "",
        ModuleVersion: Text<32> = "",
        /// Base64 ML-DSA-65 (or interim ECDSA P-384) signature over `dot1os-app-v1\nsha256:<digest>\n`.
        Signature as "X_ISPX-CO_Signature": Text<6144> = "",
    }
}

object! {
    /// Arguments specific to `InstallDU()`.
    pub config struct InstallOnly in "" {
        UUID: Text<64> = "",
        ExecutionEnvRef: Text<128> = "",
    }
}

object! {
    /// Arguments specific to `DeploymentUnit.{i}.Update()`.
    pub config struct UpdateOnly in "" {
        RetainData: bool = "true",
    }
}

object! {
    /// Arguments for `ExecutionUnit.{i}.SetRequestedState()`.
    pub config struct RequestedStateInput in "" {
        RequestedState: RequestedState = "Idle",
    }
}

object! {
    /// Resource limits passed to `InstallDU()` and `Update()`.
    pub config struct ResourcesInput in "Resources." {
        AllocatedDiskSpace: Number<-1, 4_194_304> = "0",
        AllocatedMemory: Number<-1, 4_194_304> = "8192",
        AllocatedCPUPercent: Number<-1, 100> = "-1",
    }
}

object! {
    /// Network settings passed to `InstallDU()` and `Update()`.
    pub config struct NetworkInput in "NetworkConfig." {
        ShareParentNetwork: bool = "false",
        AccessInterfaces: TextList = "",
    }
}

object! {
    /// Host mounts requested during `InstallDU()` or `Update()`.
    pub config struct HostObjectInput in "HostObject.{i}." {
        Source: Text<256> = "",
        Destination: Text<256> = "",
        Options: Text<64> = "",
    }
}

object! {
    /// Environment variables requested during `InstallDU()` or `Update()`.
    pub config struct EnvVarInput in "EnvVariable.{i}." {
        Key: Text<128> = "",
        Value: Text<512> = "",
    }
}

object! {
    /// Persistent data volumes requested during `InstallDU()` or `Update()`.
    pub config struct ApplicationDataInput in "ApplicationData.{i}." {
        Name: Text<64> = "",
        Capacity: Number<1, 4096> = "1",
        Encrypted: bool = "false",
        Retain: RetainPolicy = "Forever",
        AccessPath: Text<256> = "",
    }
}

object! {
    /// Output values of `InstallDU()`.
    pub status struct InstallOutput in "" {
        UUID: Text<64>,
        Version: Text<32>,
        ExecEnvRef: Text<128>,
    }
}

object! {
    /// Arguments for `DeploymentUnit.{i}.Uninstall()`.
    pub config struct UninstallInput in "" {
        RetainData: bool = "false",
    }
}

object! {
    /// Payload of `Device.SoftwareModules.DUStateChange!`.
    pub status struct StateChange in "" {
        UUID: Text<64>,
        DeploymentUnitRef: Text<128>,
        Version: Text<32>,
        CurrentState: Text<32>,
        Resolved: bool,
        ExecutionUnitRefList: TextList,
        StartTime: Time,
        CompleteTime: Time,
        OperationPerformed: Text<32>,
        FaultCode: u32,
        FaultString: Text<256>,
    }
}

pub fn defs() -> Vec<Def> {
    let mut defs = [
        ExecEnvConfig::defs(),
        ExecEnvState::defs(),
        ExecEnvApplicationData::defs(),
        ExecEnvApplicationDataState::defs(),
        DeploymentUnitConfig::defs(),
        DeploymentUnitState::defs(),
        ExecutionUnitConfig::defs(),
        ExecutionUnitNetworkConfig::defs(),
        ExecutionUnitNetworkState::defs(),
        AppNetState::defs(),
        ExecutionUnitPortMapping::defs(),
        ExecutionUnitHostObject::defs(),
        ExecutionUnitEnvVar::defs(),
        ExecutionUnitAutoRestart::defs(),
        ExecutionUnitState::defs(),
    ]
    .concat();
    let install_in = [
        UnitInput::defs(),
        InstallOnly::defs(),
        ResourcesInput::defs(),
        NetworkInput::defs(),
        HostObjectInput::defs(),
        EnvVarInput::defs(),
        ApplicationDataInput::defs(),
    ]
    .concat();
    let update_in = [
        UnitInput::defs(),
        UpdateOnly::defs(),
        ResourcesInput::defs(),
        NetworkInput::defs(),
        HostObjectInput::defs(),
        EnvVarInput::defs(),
        ApplicationDataInput::defs(),
    ]
    .concat();
    defs.push(slow_command(&format!("{ROOT}InstallDU()"), &install_in, &InstallOutput::defs(), 3600));
    defs.push(slow_command(&format!("{DEPLOYMENT_UNITS}{{i}}.Update()"), &update_in, &[], 3600));
    defs.push(command(&format!("{DEPLOYMENT_UNITS}{{i}}.Uninstall()"), &UninstallInput::defs(), &[]));
    defs.push(sync_command(&format!("{EXECUTION_UNITS}{{i}}.SetRequestedState()"), &RequestedStateInput::defs(), &[]));
    defs.push(event(DU_STATE_CHANGE, &[StateChange::FIELDS]));
    let _: &[Field] = StateChange::FIELDS;
    defs
}

//! The apps manager: owns `Device.SoftwareModules.` (decision 0039).
//!
//! This step covers install, update and uninstall of deployment units and
//! execution units from images in the local `DOT1OS_APPS` folder, with digest,
//! role and `X_ISPX-CO_Allowed` validation, persisted configuration rows, and
//! `DUStateChange!` notifications. Registry fetching and running containers
//! arrive in later steps.

mod objects;
mod store;

pub use objects::defs;
use objects::{
    ALLOWED_NAMES, DEPLOYMENT_UNITS, DU_STATE_CHANGE, DeploymentUnitConfig, DeploymentUnitState, DuStatus, EXEC_ENVS,
    EXECUTION_UNITS, EuStatus, ExecEnvConfig, ExecEnvRunStatus, ExecEnvState, ExecutionUnitConfig, ExecutionUnitState,
    FaultCode, HostObjectInput, InstallOnly, InstallOutput, NetworkInput, ROOT, ResourcesInput, StateChange, TextList,
    TrustRole, UninstallInput, UnitInput, UpdateOnly,
};
pub use store::sha256_hex;
use store::{FolderStore, ImageRef, Store};

use dot1os_bus::{Gather, Op, rows};
use dot1os_sdk::{Bus, List, Next, Object, Picture, Time, Values, Wrong, random};
use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(1);
const COMMIT_TIMEOUT: Duration = Duration::from_secs(10);
const FAULT_INVALID: u32 = 7004;

#[derive(Debug, Clone, PartialEq)]
enum Action {
    Install { installing_row: String, uuid: String, version: String, env_row: String },
    Update { du_row: String, eu_row: String, uuid: String, url: String, version: String },
    Uninstall { du_row: String, eu_row: String, uuid: String, version: String },
}

#[derive(Debug, Clone)]
struct Pending {
    id: u64,
    started: Time,
    deadline: Instant,
    action: Action,
}

#[derive(Default)]
struct State {
    next_commit: u64,
    ensured_env: bool,
    pending: Vec<Pending>,
}

/// Validates `ExecEnv.{i}.X_ISPX-CO_Allowed` changes.
pub fn check(wanted: &Values) -> Option<Wrong> {
    for (row, env) in ExecEnvConfig::all(wanted) {
        for name in &env.Allowed.0 {
            if !ALLOWED_NAMES.contains(&name.0.as_str()) {
                return Some((
                    format!("{row}X_ISPX-CO_Allowed"),
                    format!("{} is not a known permission (expected one of {})", name.0, ALLOWED_NAMES.join(", ")),
                ));
            }
        }
    }
    None
}

pub fn run() -> io::Result<()> {
    let root = std::env::var("DOT1OS_APPS").unwrap_or_else(|_| "/var/lib/dot1os/apps".into());
    let store = FolderStore::new(PathBuf::from(root));
    let mut bus = Bus::<()>::open(defs(), &[objects::ROOT, objects::ROLES], || {})?;
    let mut state = State::default();
    loop {
        match bus.next(WAIT)? {
            Next::Changed => {
                ensure_exec_env(&mut bus, &mut state)?;
                resolve_pending(&mut bus, &mut state)?;
                publish_steady(&mut bus, &state)?;
            }
            Next::Check(id, wanted) => bus.answer(id, check(&wanted))?,
            Next::Run(id, path, given) => handle_command(&mut bus, &mut state, &store, id, &path, &given)?,
            Next::Quiet => expire_pending(&mut bus, &mut state)?,
            Next::Own(()) => {}
        }
    }
}

fn ensure_exec_env(bus: &mut Bus<()>, state: &mut State) -> io::Result<()> {
    if state.ensured_env || !ExecEnvConfig::all(&bus.values).is_empty() {
        state.ensured_env = true;
        return Ok(());
    }
    state.ensured_env = true;
    state.next_commit += 1;
    let env = ExecEnvConfig { Alias: "default".into(), Enable: true, ..ExecEnvConfig::first() };
    bus.commit(state.next_commit, vec![env.row(EXEC_ENVS)])
}

fn join_list(list: &TextList) -> String {
    list.0.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join(",")
}

fn single_ref(eu_ref: &str) -> TextList {
    if eu_ref.is_empty() {
        List::default()
    } else {
        vec![eu_ref.trim_end_matches('.').to_string()].into_iter().collect()
    }
}

#[allow(clippy::too_many_arguments)]
fn say_du(
    bus: &mut Bus<()>,
    row: &str,
    uuid: &str,
    status: DuStatus,
    resolved: bool,
    eu_ref: &str,
    installed: Time,
    updated: Time,
) -> io::Result<()> {
    bus.say(
        row,
        &DeploymentUnitState {
            DUID: uuid.into(),
            Status: status,
            Resolved: resolved,
            ExecutionUnitList: single_ref(eu_ref),
            Installed: installed,
            LastUpdate: updated,
        },
    )
}

fn say_eu(bus: &mut Bus<()>, row: &str, version: &str) -> io::Result<()> {
    bus.say(
        row,
        &ExecutionUnitState {
            Status: EuStatus::Idle,
            ExecutionFaultCode: FaultCode::NoFault,
            ExecutionFaultMessage: "".into(),
            Version: version.into(),
            References: List::default(),
        },
    )
}

fn emit_change(
    bus: &mut Bus<()>,
    meta: (&str, &str, &str, &str, &str),
    resolved: bool,
    eu_ref: &str,
    times: (Time, Time),
    fault: (u32, &str),
) -> io::Result<()> {
    let (uuid, du_ref, version, current_state, op) = meta;
    let (started, completed) = times;
    let (code, msg) = fault;
    bus.event(
        DU_STATE_CHANGE,
        &StateChange {
            UUID: uuid.into(),
            DeploymentUnitRef: du_ref.trim_end_matches('.').into(),
            Version: version.into(),
            CurrentState: current_state.into(),
            Resolved: resolved,
            ExecutionUnitRefList: single_ref(eu_ref),
            StartTime: started,
            CompleteTime: completed,
            OperationPerformed: op.into(),
            FaultCode: code,
            FaultString: msg.into(),
        },
    )
}

fn publish_steady(bus: &mut Bus<()>, state: &State) -> io::Result<()> {
    let roles = TrustRole::all(&bus.values)
        .into_iter()
        .filter(|(_, role)| role.Enable)
        .map(|(row, _)| row.trim_end_matches('.').to_string())
        .gather::<Vec<_>>();
    for (row, env) in ExecEnvConfig::all(&bus.values) {
        let status = if env.Enable { ExecEnvRunStatus::Up } else { ExecEnvRunStatus::Disabled };
        let shown = ExecEnvState {
            Name: env.Alias,
            Status: status,
            Type: "OCI".into(),
            Vendor: "dot1os".into(),
            Version: env!("CARGO_PKG_VERSION").into(),
            AvailableRoles: roles.iter().cloned().collect(),
        };
        bus.say(&row, &shown)?;
    }

    let busy_du: BTreeSet<String> = state
        .pending
        .iter()
        .map(|p| match &p.action {
            Action::Install { installing_row, .. } => installing_row.clone(),
            Action::Update { du_row, .. } | Action::Uninstall { du_row, .. } => du_row.clone(),
        })
        .gather();

    // Filter out rows whose config keys were already deleted while status is still being withdrawn.
    let dus = DeploymentUnitConfig::all(&bus.values)
        .into_iter()
        .filter(|(row, _)| bus.values.contains_key(&format!("{row}UUID")))
        .collect::<Vec<_>>();
    let eus = ExecutionUnitConfig::all(&bus.values)
        .into_iter()
        .filter(|(row, _)| bus.values.contains_key(&format!("{row}EUID")))
        .collect::<Vec<_>>();
    for (du_row, du) in &dus {
        if busy_du.contains(du_row) {
            continue;
        }
        let eu_ref = eus.iter().find(|(_, eu)| eu.EUID.0 == du.UUID.0).map(|(r, _)| r.as_str()).unwrap_or("");
        say_du(bus, du_row, &du.UUID.0, DuStatus::Installed, true, eu_ref, Time(None), Time(None))?;
    }
    for (eu_row, eu) in eus {
        let version = dus.iter().find(|(_, du)| du.UUID.0 == eu.EUID.0).map_or("", |(_, du)| du.Version.0.as_str());
        say_eu(bus, &eu_row, version)?;
    }
    Ok(())
}

fn handle_command(
    bus: &mut Bus<()>,
    state: &mut State,
    store: &dyn Store,
    id: u64,
    path: &str,
    given: &Values,
) -> io::Result<()> {
    let started = Time::now();
    if path == format!("{ROOT}InstallDU()") {
        return handle_install(bus, state, store, id, given, started);
    }
    if let Some(du_row) = path.strip_suffix("Update()") {
        return handle_update(bus, state, store, id, du_row, given, started);
    }
    if let Some(du_row) = path.strip_suffix("Uninstall()") {
        return handle_uninstall(bus, state, id, du_row, given, started);
    }
    bus.ran(id, Err(format!("unknown command {path}")))
}

fn next_free_number(values: &Values, table: &str) -> u32 {
    let used = rows::rows(values, table)
        .into_iter()
        .filter_map(|row| row.strip_prefix(table)?.trim_end_matches('.').parse::<u32>().ok())
        .gather::<BTreeSet<_>>();
    (1..).find(|n| !used.contains(n)).unwrap_or(1)
}

fn unique_alias(values: &Values, table: &str, base: &str, uuid: &str) -> String {
    let taken =
        rows::rows(values, table).into_iter().any(|row| values.get(&format!("{row}Alias")).is_some_and(|v| v == base));
    if !taken {
        return base.to_string();
    }
    let prefix: String = base.chars().take(55).collect();
    let suffix = &uuid[..uuid.len().min(8)];
    format!("{prefix}-{suffix}")
}

fn resolve_env(values: &Values, requested: &str) -> Result<(String, ExecEnvConfig), String> {
    let envs = ExecEnvConfig::all(values);
    if requested.trim().is_empty() {
        return envs.into_iter().next().ok_or_else(|| "no execution environment is available".into());
    }
    let norm = format!("{}.", requested.trim().trim_end_matches('.'));
    envs.into_iter()
        .find(|(row, env)| *row == norm || env.Alias.0 == requested.trim())
        .ok_or_else(|| format!("execution environment {requested} does not exist"))
}

fn check_roles(values: &Values, requested: &TextList) -> Result<(), String> {
    let available = TrustRole::all(values);
    for role in &requested.0 {
        let want = role.0.trim();
        let norm = format!("{}.", want.trim_end_matches('.'));
        let found = available
            .iter()
            .any(|(row, entry)| entry.Enable && (*row == norm || entry.Alias.0 == want || entry.Name.0 == want));
        if !found {
            return Err(format!("required role {want} does not exist"));
        }
    }
    Ok(())
}

fn check_allowed(
    env: &ExecEnvConfig,
    privileged: bool,
    share_parent_network: bool,
    has_host_objects: bool,
) -> Result<(), String> {
    let has = |name: &str| env.Allowed.0.iter().any(|entry| entry.0 == name);
    if privileged && !has("Privileged") {
        return Err("Privileged is not listed in ExecEnv X_ISPX-CO_Allowed".into());
    }
    if share_parent_network && !has("ShareParentNetwork") {
        return Err("ShareParentNetwork is not listed in ExecEnv X_ISPX-CO_Allowed".into());
    }
    if has_host_objects && !has("HostObject") {
        return Err("HostObject is not listed in ExecEnv X_ISPX-CO_Allowed".into());
    }
    Ok(())
}

fn validate_unit(
    values: &Values,
    store: &dyn Store,
    env_ref: &str,
    unit: &UnitInput,
    network: &NetworkInput,
    has_host_objects: bool,
) -> Result<(ImageRef, String, String), String> {
    let (env_row, env) = resolve_env(values, env_ref)?;
    let image = ImageRef::parse(&unit.URL.0)?;
    check_roles(values, &unit.RequiredRoles)?;
    check_roles(values, &unit.OptionalRoles)?;
    check_allowed(&env, unit.Privileged, network.ShareParentNetwork, has_host_objects)?;
    store.verify(&image)?;
    let version = if unit.ModuleVersion.0.trim().is_empty() {
        image.default_version()
    } else {
        unit.ModuleVersion.0.trim().to_string()
    };
    Ok((image, env_row, version))
}

fn new_uuid() -> String {
    let a = random().unwrap_or(1);
    let b = random().unwrap_or(2);
    let c = random().unwrap_or(3);
    let d = random().unwrap_or(4);
    format!("{a:08x}-{:04x}-4{:03x}-{:04x}-{c:08x}{:04x}", b >> 16, b & 0x0fff, (d >> 16) & 0x3fff | 0x8000, d & 0xffff)
}

fn fail_op(bus: &mut Bus<()>, id: u64, meta: (&str, &str, &str, &str), started: Time, why: String) -> io::Result<()> {
    let (uuid, du_ref, version, op) = meta;
    emit_change(bus, (uuid, du_ref, version, "Failed", op), false, "", (started, Time::now()), (FAULT_INVALID, &why))?;
    bus.ran(id, Err(why))
}

fn to_ops_set(row: &str, pairs: Vec<(&str, String)>) -> Vec<Op> {
    pairs.into_iter().map(|(k, v)| Op::Set { path: format!("{row}{k}"), value: v }).collect()
}

fn handle_install(
    bus: &mut Bus<()>,
    state: &mut State,
    store: &dyn Store,
    id: u64,
    given: &Values,
    started: Time,
) -> io::Result<()> {
    let unit = UnitInput::read(given, "");
    let only = InstallOnly::read(given, "");
    let resources = ResourcesInput::read(given, "");
    let network = NetworkInput::read(given, "");
    let host_objects = HostObjectInput::all(given);
    let uuid = if only.UUID.0.trim().is_empty() { new_uuid() } else { only.UUID.0.trim().to_string() };

    let validated = if DeploymentUnitConfig::all(&bus.values).iter().any(|(_, du)| du.UUID.0 == uuid) {
        Err(format!("deployment unit with UUID {uuid} is already installed"))
    } else {
        validate_unit(&bus.values, store, &only.ExecutionEnvRef.0, &unit, &network, !host_objects.is_empty())
    };

    let (image, env_row, version) = match validated {
        Ok(ok) => ok,
        Err(why) => return fail_op(bus, id, (&uuid, "", &unit.ModuleVersion.0, "Install"), started, why),
    };

    let installing_row = format!("{DEPLOYMENT_UNITS}{}.", next_free_number(&bus.values, DEPLOYMENT_UNITS));
    say_du(bus, &installing_row, &uuid, DuStatus::Installing, false, "", Time(None), Time(None))?;

    let name = image.short_name();
    let du_alias = unique_alias(&bus.values, DEPLOYMENT_UNITS, &name, &uuid);
    let eu_alias = unique_alias(&bus.values, EXECUTION_UNITS, &name, &uuid);
    let env_ref = env_row.trim_end_matches('.');
    let du = DeploymentUnitConfig {
        UUID: uuid.as_str().into(),
        Alias: du_alias.as_str().into(),
        Name: name.as_str().into(),
        URL: unit.URL.0.as_str().into(),
        Version: version.as_str().into(),
        ExecutionEnvRef: env_ref.into(),
    };
    let eu = ExecutionUnitConfig {
        EUID: uuid.as_str().into(),
        Alias: eu_alias.as_str().into(),
        Name: name.as_str().into(),
        AutoStart: !unit.DisableAutoStart,
        Privileged: unit.Privileged,
        AllocatedMemory: resources.AllocatedMemory,
        AllocatedDiskSpace: resources.AllocatedDiskSpace,
        AllocatedCPUPercent: resources.AllocatedCPUPercent,
        RequiredRoles: unit.RequiredRoles,
        OptionalRoles: unit.OptionalRoles,
        RegisterTrustPaths: unit.RegisterTrustPaths,
        ExecutionEnvRef: env_ref.into(),
    };
    let du_op = du.row(DEPLOYMENT_UNITS);
    let mut eu_op = eu.row(EXECUTION_UNITS);
    if (network.ShareParentNetwork || !network.AccessInterfaces.0.is_empty())
        && let Op::Add { values, .. } = &mut eu_op
    {
        values.insert("NetworkConfig.ShareParentNetwork".into(), network.ShareParentNetwork.to_string());
        values.insert("NetworkConfig.AccessInterfaces".into(), join_list(&network.AccessInterfaces));
    }

    state.next_commit += 1;
    state.pending.push(Pending {
        id,
        started,
        deadline: Instant::now() + COMMIT_TIMEOUT,
        action: Action::Install { installing_row, uuid, version, env_row },
    });
    bus.commit(state.next_commit, vec![du_op, eu_op])
}

fn handle_update(
    bus: &mut Bus<()>,
    state: &mut State,
    store: &dyn Store,
    id: u64,
    du_row: &str,
    given: &Values,
    started: Time,
) -> io::Result<()> {
    let existing = DeploymentUnitConfig::all(&bus.values).into_iter().find(|(row, _)| row == du_row);
    let Some((_, current)) = existing else {
        return fail_op(bus, id, ("", du_row, "", "Update"), started, format!("{du_row} does not exist"));
    };
    let unit = UnitInput::read(given, "");
    let _only = UpdateOnly::read(given, "");
    let resources = ResourcesInput::read(given, "");
    let network = NetworkInput::read(given, "");
    let host_objects = HostObjectInput::all(given);

    let (image, _, version) = match validate_unit(
        &bus.values,
        store,
        &current.ExecutionEnvRef.0,
        &unit,
        &network,
        !host_objects.is_empty(),
    ) {
        Ok(ok) => ok,
        Err(why) => {
            return fail_op(bus, id, (&current.UUID.0, du_row, &current.Version.0, "Update"), started, why);
        }
    };

    let eu_row = ExecutionUnitConfig::all(&bus.values)
        .into_iter()
        .find(|(_, eu)| eu.EUID.0 == current.UUID.0)
        .map(|(row, _)| row)
        .unwrap_or_default();

    say_du(bus, du_row, &current.UUID.0, DuStatus::Updating, true, &eu_row, Time(None), Time(None))?;

    let mut ops = to_ops_set(
        du_row,
        vec![("Name", image.short_name()), ("URL", unit.URL.0.clone()), ("Version", version.clone())],
    );
    if !eu_row.is_empty() {
        ops.extend(to_ops_set(
            &eu_row,
            vec![
                ("Name", image.short_name()),
                ("AutoStart", (!unit.DisableAutoStart).to_string()),
                ("Privileged", unit.Privileged.to_string()),
                ("AllocatedMemory", resources.AllocatedMemory.0.to_string()),
                ("AllocatedDiskSpace", resources.AllocatedDiskSpace.0.to_string()),
                ("AllocatedCPUPercent", resources.AllocatedCPUPercent.0.to_string()),
                ("RequiredRoles", join_list(&unit.RequiredRoles)),
                ("OptionalRoles", join_list(&unit.OptionalRoles)),
                ("RegisterTrustPaths", join_list(&unit.RegisterTrustPaths)),
                ("NetworkConfig.ShareParentNetwork", network.ShareParentNetwork.to_string()),
                ("NetworkConfig.AccessInterfaces", join_list(&network.AccessInterfaces)),
            ],
        ));
    }

    state.next_commit += 1;
    state.pending.push(Pending {
        id,
        started,
        deadline: Instant::now() + COMMIT_TIMEOUT,
        action: Action::Update { du_row: du_row.to_string(), eu_row, uuid: current.UUID.0, url: unit.URL.0, version },
    });
    bus.commit(state.next_commit, ops)
}

fn handle_uninstall(
    bus: &mut Bus<()>,
    state: &mut State,
    id: u64,
    du_row: &str,
    given: &Values,
    started: Time,
) -> io::Result<()> {
    let _input = UninstallInput::read(given, "");
    let existing = DeploymentUnitConfig::all(&bus.values).into_iter().find(|(row, _)| row == du_row);
    let Some((_, current)) = existing else {
        return fail_op(bus, id, ("", du_row, "", "Uninstall"), started, format!("{du_row} does not exist"));
    };
    let eu_row = ExecutionUnitConfig::all(&bus.values)
        .into_iter()
        .find(|(_, eu)| eu.EUID.0 == current.UUID.0)
        .map(|(row, _)| row)
        .unwrap_or_default();

    say_du(bus, du_row, &current.UUID.0, DuStatus::Uninstalling, true, &eu_row, Time(None), Time(None))?;

    let mut ops = Vec::new();
    if !eu_row.is_empty() {
        ops.push(Op::Delete { path: eu_row.clone() });
    }
    ops.push(Op::Delete { path: du_row.to_string() });

    state.next_commit += 1;
    state.pending.push(Pending {
        id,
        started,
        deadline: Instant::now() + COMMIT_TIMEOUT,
        action: Action::Uninstall {
            du_row: du_row.to_string(),
            eu_row,
            uuid: current.UUID.0,
            version: current.Version.0,
        },
    });
    bus.commit(state.next_commit, ops)
}

fn resolve_pending(bus: &mut Bus<()>, state: &mut State) -> io::Result<()> {
    let mut done = Vec::new();
    let mut keep = Vec::new();
    for pending in std::mem::take(&mut state.pending) {
        let ready = match &pending.action {
            Action::Install { uuid, .. } => {
                DeploymentUnitConfig::all(&bus.values).iter().any(|(_, du)| du.UUID.0 == *uuid)
                    && ExecutionUnitConfig::all(&bus.values).iter().any(|(_, eu)| eu.EUID.0 == *uuid)
            }
            Action::Update { du_row, url, version, .. } => {
                bus.values.get(&format!("{du_row}URL")).is_some_and(|v| v == url)
                    && bus.values.get(&format!("{du_row}Version")).is_some_and(|v| v == version)
            }
            Action::Uninstall { du_row, .. } => !bus.values.contains_key(&format!("{du_row}UUID")),
        };
        if ready {
            done.push(pending);
        } else {
            keep.push(pending);
        }
    }
    state.pending = keep;

    for pending in done {
        let now = Time::now();
        match pending.action {
            Action::Install { installing_row, uuid, version, env_row } => {
                let du_row = DeploymentUnitConfig::all(&bus.values)
                    .into_iter()
                    .find(|(_, du)| du.UUID.0 == uuid)
                    .map(|(row, _)| row)
                    .unwrap_or_else(|| installing_row.clone());
                let eu_row = ExecutionUnitConfig::all(&bus.values)
                    .into_iter()
                    .find(|(_, eu)| eu.EUID.0 == uuid)
                    .map(|(row, _)| row)
                    .unwrap_or_default();
                if installing_row != du_row {
                    bus.gone(&installing_row)?;
                }
                say_du(bus, &du_row, &uuid, DuStatus::Installed, true, &eu_row, now, now)?;
                if !eu_row.is_empty() {
                    say_eu(bus, &eu_row, &version)?;
                }
                emit_change(
                    bus,
                    (&uuid, &du_row, &version, "Installed", "Install"),
                    true,
                    &eu_row,
                    (pending.started, now),
                    (0, ""),
                )?;
                let mut out = Picture::default();
                out.say(
                    "",
                    &InstallOutput {
                        UUID: uuid.as_str().into(),
                        Version: version.as_str().into(),
                        ExecEnvRef: env_row.trim_end_matches('.').into(),
                    },
                );
                bus.ran(pending.id, Ok(out))?;
            }
            Action::Update { du_row, eu_row, uuid, version, .. } => {
                say_du(bus, &du_row, &uuid, DuStatus::Installed, true, &eu_row, Time(None), now)?;
                if !eu_row.is_empty() {
                    say_eu(bus, &eu_row, &version)?;
                }
                emit_change(
                    bus,
                    (&uuid, &du_row, &version, "Installed", "Update"),
                    true,
                    &eu_row,
                    (pending.started, now),
                    (0, ""),
                )?;
                bus.ran(pending.id, Ok(Picture::default()))?;
            }
            Action::Uninstall { du_row, eu_row, uuid, version } => {
                bus.gone(&du_row)?;
                if !eu_row.is_empty() {
                    bus.gone(&eu_row)?;
                }
                emit_change(
                    bus,
                    (&uuid, &du_row, &version, "Uninstalled", "Uninstall"),
                    false,
                    "",
                    (pending.started, now),
                    (0, ""),
                )?;
                bus.ran(pending.id, Ok(Picture::default()))?;
            }
        }
    }
    Ok(())
}

fn expire_pending(bus: &mut Bus<()>, state: &mut State) -> io::Result<()> {
    let now = Instant::now();
    let mut expired = Vec::new();
    let mut keep = Vec::new();
    for pending in std::mem::take(&mut state.pending) {
        if now >= pending.deadline {
            expired.push(pending);
        } else {
            keep.push(pending);
        }
    }
    state.pending = keep;
    for pending in expired {
        let (du_row, uuid, version, op) = match pending.action {
            Action::Install { installing_row, uuid, version, .. } => {
                bus.gone(&installing_row)?;
                (installing_row, uuid, version, "Install")
            }
            Action::Update { du_row, uuid, version, .. } => (du_row, uuid, version, "Update"),
            Action::Uninstall { du_row, uuid, version, .. } => (du_row, uuid, version, "Uninstall"),
        };
        fail_op(bus, pending.id, (&uuid, &du_row, &version, op), pending.started, "commit did not land".into())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::objects::ROLES;
    use super::*;
    use store::{MemoryStore, sha256_hex};

    fn base_values(allowed: &str) -> Values {
        Values::from([
            (format!("{EXEC_ENVS}1.Alias"), "default".into()),
            (format!("{EXEC_ENVS}1.Enable"), "true".into()),
            (format!("{EXEC_ENVS}1.X_ISPX-CO_Allowed"), allowed.into()),
            (format!("{ROLES}1.Enable"), "true".into()),
            (format!("{ROLES}1.Alias"), "reader".into()),
            (format!("{ROLES}1.Name"), "Reader".into()),
        ])
    }

    fn text_list(items: &[&str]) -> TextList {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn validates_allowed_permissions_and_roles() {
        let values = base_values("");
        let (_, env) = resolve_env(&values, "").unwrap();
        assert!(check_allowed(&env, false, false, false).is_ok());
        assert!(check_allowed(&env, true, false, false).unwrap_err().contains("Privileged"));
        assert!(check_allowed(&env, false, true, false).unwrap_err().contains("ShareParentNetwork"));
        assert!(check_allowed(&env, false, false, true).unwrap_err().contains("HostObject"));
        assert!(check_roles(&values, &text_list(&["reader"])).is_ok());
        assert!(check_roles(&values, &text_list(&["Device.LocalAgent.ControllerTrust.Role.1"])).is_ok());
        assert!(check_roles(&values, &text_list(&["missing-role"])).unwrap_err().contains("missing-role"));

        let values = base_values("Privileged,ShareParentNetwork,HostObject");
        let (_, env) = resolve_env(&values, "").unwrap();
        assert!(check_allowed(&env, true, true, true).is_ok());
    }

    #[test]
    fn check_rejects_unknown_allowed_name() {
        let mut values = base_values("Bogus");
        assert!(check(&values).unwrap().1.contains("Bogus"));
        values.insert(format!("{EXEC_ENVS}1.X_ISPX-CO_Allowed"), "HostObject,Privileged".into());
        assert!(check(&values).is_none());
    }

    #[test]
    fn memory_store_checks_digest() {
        let digest = sha256_hex(b"one");
        let store = MemoryStore::with(&[(digest.as_str(), b"one")]);
        let ok = ImageRef::parse(&format!("portal@sha256:{digest}")).unwrap();
        assert_eq!(store.verify(&ok).unwrap(), 3);
        let bad = ImageRef::parse(&format!("portal@sha256:{}", "a".repeat(64))).unwrap();
        assert!(store.verify(&bad).is_err());
    }

    #[test]
    fn unique_alias_appends_uuid_suffix_when_taken() {
        let mut values = Values::new();
        assert_eq!(unique_alias(&values, DEPLOYMENT_UNITS, "portal", "12345678-aaaa-bbbb-cccc-dddddddddddd"), "portal");
        values.insert(format!("{DEPLOYMENT_UNITS}1.Alias"), "portal".into());
        assert_eq!(
            unique_alias(&values, DEPLOYMENT_UNITS, "portal", "12345678-aaaa-bbbb-cccc-dddddddddddd"),
            "portal-12345678"
        );
    }

    #[test]
    fn defs_have_commands_event_and_keyed_tables() {
        let all = defs();
        assert!(all.iter().any(|d| d.path == format!("{ROOT}InstallDU()")));
        assert!(all.iter().any(|d| d.path == format!("{DEPLOYMENT_UNITS}{{i}}.Update()")));
        assert!(all.iter().any(|d| d.path == format!("{DEPLOYMENT_UNITS}{{i}}.Uninstall()")));
        assert!(all.iter().any(|d| d.path == DU_STATE_CHANGE));
    }
}

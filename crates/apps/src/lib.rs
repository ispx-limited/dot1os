//! The apps manager: owns `Device.SoftwareModules.` (decision 0039).
//!
//! Covers install, update and uninstall of deployment units and execution units
//! from local files or HTTPS OCI registries (pinned by SHA-256 digest), running
//! OCI images inside isolated containers (`dot1os-jail`), `SetRequestedState()`,
//! `AutoRestart`, role and `X_ISPX-CO_Allowed` validation, non-blocking fetches,
//! startup reconciliation and garbage collection, and `DUStateChange!` events.

mod data;
mod network;
mod objects;
mod registry;
mod runner;
mod store;
mod trust;
mod unpack;

pub use objects::defs;
use objects::{
    ALLOWED_NAMES, AppNetState, ApplicationDataInput, DEPLOYMENT_UNITS, DU_STATE_CHANGE, DeploymentUnitConfig,
    DeploymentUnitState, DuStatus, EXEC_ENVS, EXECUTION_UNITS, EnvVarInput, EuStatus, ExecEnvApplicationData,
    ExecEnvApplicationDataState, ExecEnvConfig, ExecEnvRunStatus, ExecEnvState, ExecutionUnitAutoRestart,
    ExecutionUnitConfig, ExecutionUnitEnvVar, ExecutionUnitHostObject, ExecutionUnitNetworkConfig,
    ExecutionUnitNetworkState, ExecutionUnitState, FaultCode, HostObjectInput, InstallOnly, InstallOutput,
    NetworkInput, ROOT, RequestedState, RequestedStateInput, ResourcesInput, RetainPolicy, StateChange, TextList,
    TrustRole, UninstallInput, UnitInput, UpdateOnly,
};
use registry::{DEFAULT_TIMEOUT, Platform};
pub use runner::run_container;
use runner::{ContainerSpec, ExitInfo, HostMountSpec, RunningApp};
pub use store::sha256_hex;
use store::{AppStore, BlobStore, ImageRef, Source};

use dot1os_bus::{Gather, Op, rows};
use dot1os_sdk::{Bus, List, Next, Object, Picture, Time, Values, Wrong, random};
use dot1os_tls::Authorities;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, chown};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(1);
const COMMIT_TIMEOUT: Duration = Duration::from_secs(10);
const DATA_SAVE_DEBOUNCE: Duration = Duration::from_secs(3);
const FAULT_INVALID: u32 = 7004;
const BUDGET_EXCEEDED_MSG: &str = "daily flash write budget exceeded";
const DEFAULT_PIDS_MAX: u32 = 64;
const DEFAULT_UID_OUTSIDE: u32 = 65534;
const BROKER_UID: u32 = 111;
const CONTROLLERS: &str = "Device.LocalAgent.Controller.";
const RUN_DIR_BASE: &str = "/run/dot1os/apps";

#[derive(Debug, Clone, PartialEq)]
struct DataVolSpec {
    name: String,
    cap_mib: u32,
    retain: RetainPolicy,
    access_path: String,
}

#[derive(Debug, Clone)]
struct ActiveDataVol {
    row: String,
    euid: String,
    key: String,
    host_dir: PathBuf,
    cap_mib: u32,
    retain: RetainPolicy,
    mounted: bool,
    last_saved_hash: u64,
    last_seen_hash: u64,
    dirty_since: Option<Instant>,
    usage_bytes: u64,
}

/// Tracks which optional fields were explicitly passed in `Update()` so omitted settings stay intact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UpdateFields {
    auto_start: bool,
    privileged: bool,
    mem: bool,
    disk: bool,
    cpu: bool,
    req_roles: bool,
    opt_roles: bool,
    trust_paths: bool,
    share_parent_net: bool,
    access_ifaces: bool,
    port_mappings: bool,
    env_vars: bool,
    app_data: bool,
    signature: bool,
}

impl UpdateFields {
    fn all() -> UpdateFields {
        UpdateFields {
            auto_start: true,
            privileged: true,
            mem: true,
            disk: true,
            cpu: true,
            req_roles: true,
            opt_roles: true,
            trust_paths: true,
            share_parent_net: true,
            access_ifaces: true,
            port_mappings: true,
            env_vars: true,
            app_data: true,
            signature: true,
        }
    }

    fn from_given(given: &Values) -> UpdateFields {
        let has_key = |k: &str| given.contains_key(k);
        let has_prefix = |p: &str| given.keys().any(|k| k.starts_with(p));
        UpdateFields {
            auto_start: has_key("DisableAutoStart"),
            privileged: has_key("Privileged"),
            mem: has_key("AllocatedMemory"),
            disk: has_key("AllocatedDiskSpace"),
            cpu: has_key("AllocatedCPUPercent"),
            req_roles: has_key("RequiredRoles"),
            opt_roles: has_key("OptionalRoles"),
            trust_paths: has_key("RegisterTrustPaths"),
            share_parent_net: has_key("NetworkConfig.ShareParentNetwork"),
            access_ifaces: has_key("NetworkConfig.AccessInterfaces"),
            port_mappings: has_prefix("NetworkConfig.PortMapping."),
            env_vars: has_prefix("EnvVariable."),
            app_data: has_prefix("ApplicationData."),
            signature: has_key("X_ISPX-CO_Signature"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct PendingUnitCfg {
    auto_start: bool,
    privileged: bool,
    mem: i64,
    disk: i64,
    cpu: i64,
    req_roles: TextList,
    opt_roles: TextList,
    trust_paths: TextList,
    share_parent_net: bool,
    access_ifaces: TextList,
    port_mappings: Vec<network::PortMappingSpec>,
    host_mounts: Vec<HostMountSpec>,
    env_vars: Vec<(String, String)>,
    app_data: Vec<DataVolSpec>,
    has_app_data: bool,
    retain_data: bool,
    signature: String,
    provided: UpdateFields,
}

impl PendingUnitCfg {
    #[allow(clippy::too_many_arguments)]
    fn from_inputs(
        unit: &UnitInput,
        res: &ResourcesInput,
        net: &NetworkInput,
        port_mappings: Vec<network::PortMappingSpec>,
        host_objects: &[(String, HostObjectInput)],
        env_inputs: &[(String, EnvVarInput)],
        app_data: Vec<DataVolSpec>,
        has_app_data: bool,
        retain_data: bool,
        provided: UpdateFields,
    ) -> PendingUnitCfg {
        let host_mounts = host_objects
            .iter()
            .map(|(_, h)| HostMountSpec {
                source: h.Source.0.clone(),
                destination: h.Destination.0.clone(),
                read_only: h.Options.0.split(',').any(|o| o.trim() == "ro"),
            })
            .collect();
        let env_vars = env_inputs
            .iter()
            .filter(|(_, e)| !e.Key.0.is_empty())
            .map(|(_, e)| (e.Key.0.clone(), e.Value.0.clone()))
            .collect();
        PendingUnitCfg {
            auto_start: !unit.DisableAutoStart,
            privileged: unit.Privileged,
            mem: res.AllocatedMemory.0,
            disk: res.AllocatedDiskSpace.0,
            cpu: res.AllocatedCPUPercent.0,
            req_roles: unit.RequiredRoles.clone(),
            opt_roles: unit.OptionalRoles.clone(),
            trust_paths: unit.RegisterTrustPaths.clone(),
            share_parent_net: net.ShareParentNetwork,
            access_ifaces: net.AccessInterfaces.clone(),
            port_mappings,
            host_mounts,
            env_vars,
            app_data,
            has_app_data,
            retain_data,
            signature: unit.Signature.0.trim().to_string(),
            provided,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct UnitCommit {
    uuid: String,
    name: String,
    url: String,
    version: String,
    cfg: PendingUnitCfg,
}

#[derive(Debug, Clone, PartialEq)]
enum Event {
    InstallReady {
        id: u64,
        started: Time,
        installing_row: String,
        env_row: String,
        unit: UnitCommit,
        result: Result<Vec<String>, String>,
    },
    UpdateReady {
        id: u64,
        started: Time,
        du_row: String,
        eu_row: String,
        unit: UnitCommit,
        result: Result<Vec<String>, String>,
    },
    Reconciled {
        du_row: String,
        uuid: String,
        version: String,
        result: Result<Vec<String>, String>,
    },
    AppExited {
        eu_row: String,
        info: ExitInfo,
    },
}

#[derive(Debug, Clone, PartialEq)]
enum Action {
    Install { installing_row: String, uuid: String, version: String, env_row: String },
    Update { du_row: String, eu_row: String, uuid: String, url: String, version: String },
    Uninstall { du_row: String, eu_row: String, data_rows: Vec<String>, uuid: String, version: String },
}

#[derive(Debug, Clone)]
struct Pending {
    id: u64,
    started: Time,
    deadline: Instant,
    action: Action,
}

#[derive(Debug, Clone)]
struct EuFault {
    code: FaultCode,
    message: String,
}

#[derive(Debug, Clone)]
struct RestartPlan {
    retries: u32,
    at: Instant,
}

#[derive(Default)]
struct State {
    next_commit: u64,
    ensured_env: bool,
    reconciled_startup: bool,
    in_flight: usize,
    reconciling: BTreeSet<String>,
    fetching_du: BTreeSet<String>,
    pending: Vec<Pending>,
    running: BTreeMap<String, RunningApp>,
    eu_faults: BTreeMap<String, EuFault>,
    restarts: BTreeMap<String, RestartPlan>,
    auto_started: BTreeSet<String>,
    restart_after_update: BTreeSet<String>,
    active_data: BTreeMap<String, Vec<ActiveDataVol>>,
    data_usage_by_row: BTreeMap<String, u64>,
    flash_budget: data::FlashBudget,
    erase_cycles: u32,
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
        if !env.NetworkRange.0.trim().is_empty()
            && let Err(why) = network::parse_range(&env.NetworkRange.0)
        {
            return Some((format!("{row}X_ISPX-CO_NetworkRange"), why));
        }
        if let Err(why) = trust::validate_allowed_registries(&env.AllowedRegistries) {
            return Some((format!("{row}X_ISPX-CO_AllowedRegistries"), why));
        }
    }
    None
}

fn load_authorities() -> Authorities {
    match std::env::var("DOT1OS_USP_AUTHORITY") {
        Ok(path) if !path.trim().is_empty() => Authorities::File(PathBuf::from(path.trim())),
        _ => Authorities::Public,
    }
}

pub fn run() -> io::Result<()> {
    let root = std::env::var("DOT1OS_APPS").unwrap_or_else(|_| "/var/lib/dot1os/apps".into());
    let store = Arc::new(AppStore::open(&root)?);
    let default_cycles = if store.flash_stats().is_ubi { 100_000 } else { 10_000 };
    let erase_cycles = std::env::var("DOT1OS_FLASH_CYCLES")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|&c| c > 0)
        .unwrap_or(default_cycles);
    let authorities = Arc::new(load_authorities());
    let mut bus = Bus::<Event>::open(
        defs(),
        &[objects::ROOT, "Device.DeviceInfo.", "Device.LocalAgent.", "Device.IP.", "Device.Firewall.", "Device.NAT."],
        || {},
    )?;
    let mut state = State { erase_cycles, ..State::default() };
    let mut last_tick = Instant::now();
    loop {
        let next = bus.next(WAIT)?;
        let quiet = matches!(next, Next::Quiet);
        drain_app_commits(&mut bus, &mut state, store.as_ref());
        match next {
            Next::Changed => {
                ensure_exec_env(&mut bus, &mut state)?;
                reconcile_startup(&mut bus, &mut state, &store, &authorities)?;
                resolve_pending(&mut bus, &mut state, store.as_ref())?;
                maybe_autostart(&mut bus, &mut state, store.as_ref());
            }
            Next::Check(id, wanted) => {
                bus.answer(id, check(&wanted))?;
                continue;
            }
            Next::Run(id, path, given) => {
                handle_command(&mut bus, &mut state, &store, &authorities, id, &path, &given)?;
            }
            Next::Quiet | Next::Log { .. } | Next::Event { .. } => {}
            Next::Own(event) => {
                handle_event(&mut bus, &mut state, store.as_ref(), event)?;
                maybe_autostart(&mut bus, &mut state, store.as_ref());
            }
        }
        // Run periodic housekeeping even when watched tables change frequently enough to starve `Next::Quiet`.
        if quiet || last_tick.elapsed() >= WAIT {
            last_tick = Instant::now();
            expire_pending(&mut bus, &mut state)?;
            tick_data_saves(&bus.values, &mut state, store.as_ref());
            tick_restarts(&mut bus, &mut state, store.as_ref())?;
        }
        publish_steady(&mut bus, &state, store.as_ref())?;
    }
}

fn ensure_exec_env(bus: &mut Bus<Event>, state: &mut State) -> io::Result<()> {
    if state.ensured_env || !ExecEnvConfig::all(&bus.values).is_empty() {
        state.ensured_env = true;
        return Ok(());
    }
    state.ensured_env = true;
    state.next_commit += 1;
    let env = ExecEnvConfig { Alias: "default".into(), Enable: true, ..ExecEnvConfig::first() };
    bus.commit(state.next_commit, vec![env.row(EXEC_ENVS)])
}

fn reconcile_startup(
    bus: &mut Bus<Event>,
    state: &mut State,
    store: &Arc<AppStore>,
    authorities: &Arc<Authorities>,
) -> io::Result<()> {
    if state.reconciled_startup {
        return Ok(());
    }
    state.reconciled_startup = true;
    let _ = store.clean_temps();
    let platform = Platform::current();
    let dus = live_dus(&bus.values);
    let eus = live_eus(&bus.values);

    for (du_row, du) in dus {
        let Ok(image) = ImageRef::parse(&du.URL.0) else { continue };
        if !matches!(image.source, Source::Registry { .. }) {
            continue;
        }
        let env_row = if du.ExecutionEnvRef.0.trim().is_empty() {
            format!("{EXEC_ENVS}1.")
        } else {
            format!("{}.", du.ExecutionEnvRef.0.trim().trim_end_matches('.'))
        };
        let env_cfg = ExecEnvConfig::read(&bus.values, &env_row);
        if let Err(why) = trust::registry_allowed(&image, &env_cfg.AllowedRegistries).and_then(|()| {
            trust::check_signature_policy(&image.digest, &du.Signature.0, env_cfg.RequireSignature, &bus.values)
        }) {
            let eu_row = eus.iter().find(|(_, eu)| eu.EUID.0 == du.UUID.0).map(|(r, _)| r.clone()).unwrap_or_default();
            if !eu_row.is_empty() {
                state.eu_faults.insert(eu_row, EuFault { code: FaultCode::UnStartable, message: why });
            }
            continue;
        }
        if registry::inspect_stored(store.as_ref(), &image, platform).is_ok() {
            continue;
        }
        let eu_row = eus.iter().find(|(_, eu)| eu.EUID.0 == du.UUID.0).map(|(r, _)| r.as_str()).unwrap_or("");
        state.reconciling.insert(du_row.clone());
        state.in_flight += 1;
        say_du(bus, &du_row, &du.UUID.0, DuStatus::Installing, false, eu_row, Time(None), Time(None))?;

        let tell = bus.teller();
        let store_bg = Arc::clone(store);
        let auth_bg = Arc::clone(authorities);
        let uuid = du.UUID.0.clone();
        let version = du.Version.0.clone();
        thread::spawn(move || {
            let result = registry::fetch_image(store_bg.as_ref(), &auth_bg, &image, None, platform, DEFAULT_TIMEOUT);
            let _ = tell(Event::Reconciled { du_row, uuid, version, result });
        });
    }
    maybe_gc(state, store.as_ref(), &bus.values);
    Ok(())
}

fn maybe_gc(state: &State, store: &dyn BlobStore, values: &Values) {
    if state.in_flight > 0 || !state.pending.is_empty() {
        return;
    }
    let platform = Platform::current();
    let mut live = BTreeSet::new();
    for (_, du) in live_dus(values) {
        let Ok(image) = ImageRef::parse(&du.URL.0) else { return };
        match image.source {
            Source::Local => {
                live.insert(image.digest);
            }
            Source::Registry { .. } => {
                // Skip GC if any persisted app cannot be inspected, so we never delete its blobs.
                let Ok(digests) = registry::inspect_stored(store, &image, platform) else { return };
                live.extend(digests);
            }
        }
    }
    if let Ok(existing) = store.list_blobs() {
        for digest in existing {
            if !live.contains(&digest) {
                let _ = store.remove_blob(&digest);
            }
        }
    }
}

fn ensure_usp_socket_dir(store: &AppStore, euid: &str) -> Option<String> {
    let base = store.broker_dir();
    let dir = base.join(euid);
    if fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let _ = fs::set_permissions(&base, fs::Permissions::from_mode(0o711));
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o755));
    if fs::metadata("/proc/self").is_ok_and(|m| std::os::unix::fs::MetadataExt::uid(&m) == 0) {
        let _ = chown(&base, Some(BROKER_UID), Some(BROKER_UID));
        let _ = chown(&dir, Some(BROKER_UID), Some(BROKER_UID));
    }
    Some(dir.to_string_lossy().into_owned())
}

fn env_row_for(eu: &ExecutionUnitConfig) -> String {
    if eu.ExecutionEnvRef.0.is_empty() {
        format!("{EXEC_ENVS}1.")
    } else {
        format!("{}.", eu.ExecutionEnvRef.0.trim_end_matches('.'))
    }
}

fn app_share_bytes(values: &Values, state: &State, store: &AppStore, env_row: &str) -> (u64, u64) {
    let env = ExecEnvConfig::read(values, env_row);
    let stats = store.flash_stats();
    let daily = data::daily_budget_bytes(
        stats.total_bytes,
        state.erase_cycles,
        env.FlashLifeYears.0.max(1) as u32,
        env.DailyFlashBudgetKiB.0.max(0) as u32,
    );
    let app_count = live_eus(values).len();
    (daily, data::per_app_share_bytes(daily, app_count))
}

fn drain_app_commits(bus: &mut Bus<Event>, state: &mut State, store: &AppStore) {
    let commits = bus.take_app_commits();
    if commits.is_empty() {
        return;
    }
    state.flash_budget.roll_day_if_needed(data::FlashBudget::current_day());
    let eus = live_eus(&bus.values);
    for (owner, bytes) in commits {
        let Some(euid) = owner.strip_prefix("app:") else { continue };
        let Some((eu_row, eu)) = eus.iter().find(|(_, eu)| eu.EUID.0 == euid) else { continue };
        let env_row = env_row_for(eu);
        let (_, share) = app_share_bytes(&bus.values, state, store, &env_row);
        if state.flash_budget.record_write(euid, bytes, share) {
            state.eu_faults.insert(
                eu_row.clone(),
                EuFault { code: FaultCode::FailureWhileActive, message: BUDGET_EXCEEDED_MSG.into() },
            );
        }
    }
}

fn app_data_rows_for(values: &Values, uuid: &str) -> Vec<(String, ExecEnvApplicationData)> {
    ExecEnvApplicationData::all(values)
        .into_iter()
        .filter(|(row, d)| {
            d.ApplicationUUID.0 == uuid && !d.Name.0.is_empty() && values.contains_key(&format!("{row}Name"))
        })
        .collect()
}

fn prepare_eu_data(
    values: &Values,
    store: &AppStore,
    euid: &str,
    uid_outside: u32,
) -> Result<(Vec<ActiveDataVol>, Vec<HostMountSpec>), String> {
    prepare_eu_data_in(Path::new(RUN_DIR_BASE), values, store, euid, uid_outside)
}

fn prepare_eu_data_in(
    base_dir: &Path,
    values: &Values,
    store: &AppStore,
    euid: &str,
    uid_outside: u32,
) -> Result<(Vec<ActiveDataVol>, Vec<HostMountSpec>), String> {
    let rows = app_data_rows_for(values, euid);
    let mut active: Vec<ActiveDataVol> = Vec::new();
    let mut mounts = Vec::new();
    for (row, vol) in rows {
        let key = data::data_key(euid, &vol.Name.0);
        let cap_mib = vol.Capacity.0.max(1) as u32;
        let cap_bytes = (cap_mib as usize).saturating_mul(1024 * 1024);
        let host_dir = base_dir.join(euid).join("data").join(&vol.Name.0);
        let mounted = match data::mount_data_dir(&host_dir, cap_mib, uid_outside) {
            Ok(m) => m,
            Err(err) => {
                for a in active {
                    data::unmount_data_dir(&a.host_dir, a.mounted);
                }
                return Err(format!("cannot mount ApplicationData {}: {err}", vol.Name.0));
            }
        };
        if vol.Retain == RetainPolicy::Forever
            && let Some(archive) = store.read_data(&key, cap_bytes)?
        {
            data::restore_dir(&host_dir, &archive, cap_bytes, uid_outside)?;
        }
        let fp = data::dir_fingerprint(&host_dir);
        let usage = data::dir_usage_bytes(&host_dir);
        mounts.push(HostMountSpec {
            source: host_dir.to_string_lossy().into_owned(),
            destination: vol.AccessPath.0.clone(),
            read_only: false,
        });
        active.push(ActiveDataVol {
            row,
            euid: euid.to_string(),
            key,
            host_dir,
            cap_mib,
            retain: vol.Retain,
            mounted,
            last_saved_hash: fp,
            last_seen_hash: fp,
            dirty_since: None,
            usage_bytes: usage,
        });
    }
    Ok((active, mounts))
}

fn save_one_volume(
    values: &Values,
    state: &mut State,
    store: &AppStore,
    eu_row: &str,
    vol: &mut ActiveDataVol,
    final_save: bool,
) {
    if vol.retain != RetainPolicy::Forever {
        return;
    }
    let cap_bytes = (vol.cap_mib as usize).saturating_mul(1024 * 1024);
    let archive = match data::pack_dir(&vol.host_dir, cap_bytes) {
        Ok(a) => a,
        Err(why) => {
            state.eu_faults.insert(eu_row.to_string(), EuFault { code: FaultCode::FailureWhileActive, message: why });
            return;
        }
    };
    let env_row = env_row_for(&ExecutionUnitConfig::read(values, eu_row));
    let (_, share) = app_share_bytes(values, state, store, &env_row);
    let size = archive.len() as u64;
    if !final_save && !state.flash_budget.can_save_periodic(&vol.euid, size, share) {
        state.flash_budget.mark_exceeded(&vol.euid);
        state.eu_faults.insert(
            eu_row.to_string(),
            EuFault { code: FaultCode::FailureWhileActive, message: BUDGET_EXCEEDED_MSG.into() },
        );
        return;
    }
    match store.put_data(&vol.key, &archive) {
        Ok(()) => {
            vol.last_saved_hash = vol.last_seen_hash;
            vol.dirty_since = None;
            if state.flash_budget.record_write(&vol.euid, size, share) {
                state.eu_faults.insert(
                    eu_row.to_string(),
                    EuFault { code: FaultCode::FailureWhileActive, message: BUDGET_EXCEEDED_MSG.into() },
                );
            }
        }
        Err(why) => {
            state.eu_faults.insert(eu_row.to_string(), EuFault { code: FaultCode::FailureWhileActive, message: why });
        }
    }
}

fn tick_data_saves(values: &Values, state: &mut State, store: &AppStore) {
    if state.flash_budget.roll_day_if_needed(data::FlashBudget::current_day()) {
        state.eu_faults.retain(|_, f| f.message != BUDGET_EXCEEDED_MSG);
    }
    let now = Instant::now();
    let eu_rows: Vec<String> = state.active_data.keys().cloned().collect();
    for eu_row in eu_rows {
        let Some(mut vols) = state.active_data.remove(&eu_row) else { continue };
        for vol in &mut vols {
            vol.usage_bytes = data::dir_usage_bytes(&vol.host_dir);
            state.data_usage_by_row.insert(vol.row.clone(), vol.usage_bytes);
            if vol.retain != RetainPolicy::Forever {
                continue;
            }
            let fp = data::dir_fingerprint(&vol.host_dir);
            if fp != vol.last_seen_hash {
                vol.last_seen_hash = fp;
                if fp != vol.last_saved_hash {
                    vol.dirty_since = Some(now);
                } else {
                    vol.dirty_since = None;
                }
            }
            if fp != vol.last_saved_hash
                && vol.dirty_since.is_some_and(|t| now.saturating_duration_since(t) >= DATA_SAVE_DEBOUNCE)
            {
                save_one_volume(values, state, store, &eu_row, vol, false);
            }
        }
        state.active_data.insert(eu_row, vols);
    }
}

fn finalize_eu_data(values: &Values, state: &mut State, store: &AppStore, eu_row: &str, save: bool) {
    let Some(mut vols) = state.active_data.remove(eu_row) else { return };
    for vol in &mut vols {
        let fp = data::dir_fingerprint(&vol.host_dir);
        vol.last_seen_hash = fp;
        vol.usage_bytes = data::dir_usage_bytes(&vol.host_dir);
        state.data_usage_by_row.insert(vol.row.clone(), vol.usage_bytes);
        if save && vol.retain == RetainPolicy::Forever && fp != vol.last_saved_hash {
            save_one_volume(values, state, store, eu_row, vol, true);
        }
        data::unmount_data_dir(&vol.host_dir, vol.mounted);
    }
    if let Some(eu_dir) = vols.first().and_then(|v| v.host_dir.parent()) {
        let _ = fs::remove_dir_all(eu_dir);
    }
}

fn build_spec(
    values: &Values,
    store: &AppStore,
    du: &DeploymentUnitConfig,
    eu_row: &str,
    eu: &ExecutionUnitConfig,
    data_mounts: Vec<HostMountSpec>,
) -> ContainerSpec {
    let net = ExecutionUnitNetworkConfig::read(values, &format!("{eu_row}NetworkConfig."));
    let env_row = env_row_for(eu);
    let range = ExecEnvConfig::read(values, &env_row).NetworkRange.0;
    let slot = network::slot_for_eu(values, eu_row, &range).unwrap_or(0);
    let app_network = if !net.ShareParentNetwork && slot > 0 {
        network::slot_addrs(&range, slot).ok().map(|s| s.to_spec())
    } else {
        None
    };
    let host_mounts = ExecutionUnitHostObject::inside(values, eu_row)
        .into_iter()
        .map(|(_, h)| HostMountSpec {
            source: h.Source.0,
            destination: h.Destination.0,
            read_only: h.Options.0.split(',').any(|o| o.trim() == "ro"),
        })
        .collect();
    let env_vars = ExecutionUnitEnvVar::inside(values, eu_row)
        .into_iter()
        .filter(|(_, e)| !e.Key.0.is_empty())
        .map(|(_, e)| (e.Key.0, e.Value.0))
        .collect();
    let usp_socket_dir = ensure_usp_socket_dir(store, &eu.EUID.0);
    ContainerSpec {
        store_root: store.spec().to_string(),
        eu_id: eu.EUID.0.clone(),
        hostname: if eu.Alias.0.is_empty() { "app".into() } else { eu.Alias.0.clone() },
        image_url: du.URL.0.clone(),
        privileged: eu.Privileged,
        share_parent_network: net.ShareParentNetwork,
        network: app_network,
        mem_kib: eu.AllocatedMemory.0,
        cpu_pct: eu.AllocatedCPUPercent.0,
        pids_max: DEFAULT_PIDS_MAX,
        host_mounts,
        data_mounts,
        usp_socket_dir,
        env_vars,
        uid_outside: DEFAULT_UID_OUTSIDE,
    }
}

fn start_eu(bus: &Bus<Event>, state: &mut State, store: &AppStore, eu_row: &str) -> Result<(), String> {
    if let Some(app) = state.running.get(eu_row) {
        // Queue restart if shutdown is in flight so rapid Idle -> Active transitions do not stall Idle.
        if app.is_stopping() {
            state.restart_after_update.insert(eu_row.to_string());
        }
        return Ok(());
    }
    let eus = live_eus(&bus.values);
    let Some((_, eu)) = eus.into_iter().find(|(r, _)| r == eu_row) else {
        return Err(format!("{eu_row} does not exist"));
    };
    let dus = live_dus(&bus.values);
    let Some((du_row, du)) = dus.into_iter().find(|(_, du)| du.UUID.0 == eu.EUID.0) else {
        return Err(format!("deployment unit for {eu_row} does not exist"));
    };
    if state.reconciling.contains(&du_row) || state.fetching_du.contains(&du_row) {
        return Err(format!("deployment unit {du_row} is still being fetched"));
    }
    let image = ImageRef::parse(&du.URL.0)?;
    if !matches!(image.source, Source::Registry { .. }) {
        return Err("local non-OCI images cannot be executed".into());
    }
    let env_row = env_row_for(&eu);
    let env_cfg = ExecEnvConfig::read(&bus.values, &env_row);
    trust::registry_allowed(&image, &env_cfg.AllowedRegistries)?;
    trust::check_signature_policy(&image.digest, &du.Signature.0, env_cfg.RequireSignature, &bus.values)?;
    let uid_outside = if eu.Privileged { 0 } else { DEFAULT_UID_OUTSIDE };
    let (active_vols, data_mounts) = prepare_eu_data(&bus.values, store, &eu.EUID.0, uid_outside)?;
    let spec = build_spec(&bus.values, store, &du, eu_row, &eu, data_mounts);
    let alias = if eu.Alias.0.is_empty() { eu.EUID.0.clone() } else { eu.Alias.0.clone() };
    let eu_row_owned = eu_row.to_string();
    let tell = bus.teller();
    let running = match runner::spawn_app(alias, spec, move |info| {
        let _ = tell(Event::AppExited { eu_row: eu_row_owned, info });
    }) {
        Ok(r) => r,
        Err(why) => {
            for vol in active_vols {
                data::unmount_data_dir(&vol.host_dir, vol.mounted);
            }
            return Err(why);
        }
    };
    for vol in &active_vols {
        state.data_usage_by_row.insert(vol.row.clone(), vol.usage_bytes);
    }
    state.active_data.insert(eu_row.to_string(), active_vols);
    if state.eu_faults.get(eu_row).is_some_and(|f| f.message != BUDGET_EXCEEDED_MSG) {
        state.eu_faults.remove(eu_row);
    }
    state.restarts.remove(eu_row);
    state.running.insert(eu_row.to_string(), running);
    Ok(())
}

fn is_uninstalling(state: &State, du_row: &str, eu_row: &str) -> bool {
    state
        .pending
        .iter()
        .any(|p| matches!(&p.action, Action::Uninstall { du_row: d, eu_row: e, .. } if d == du_row || e == eu_row))
}

fn maybe_autostart(bus: &mut Bus<Event>, state: &mut State, store: &AppStore) {
    let dus = live_dus(&bus.values);
    for (eu_row, eu) in live_eus(&bus.values) {
        if !eu.AutoStart || state.auto_started.contains(&eu_row) || state.running.contains_key(&eu_row) {
            continue;
        }
        let Some((du_row, du)) = dus.iter().find(|(_, du)| du.UUID.0 == eu.EUID.0) else { continue };
        if state.reconciling.contains(du_row)
            || state.fetching_du.contains(du_row)
            || is_uninstalling(state, du_row, &eu_row)
        {
            continue;
        }
        let Ok(image) = ImageRef::parse(&du.URL.0) else { continue };
        if !matches!(image.source, Source::Registry { .. }) {
            state.auto_started.insert(eu_row);
            continue;
        }
        if registry::inspect_stored(store, &image, Platform::current()).is_err() {
            continue;
        }
        state.auto_started.insert(eu_row.clone());
        if let Err(why) = start_eu(bus, state, store, &eu_row) {
            state.eu_faults.insert(eu_row, EuFault { code: FaultCode::FailureOnAutoStart, message: why });
        }
    }
}

fn tick_restarts(bus: &mut Bus<Event>, state: &mut State, store: &AppStore) -> io::Result<()> {
    let now = Instant::now();
    let due: Vec<String> =
        state.restarts.iter().filter(|(_, plan)| now >= plan.at).map(|(row, _)| row.clone()).collect();
    for eu_row in due {
        if let Err(why) = start_eu(bus, state, store, &eu_row) {
            state.restarts.remove(&eu_row);
            state.eu_faults.insert(eu_row, EuFault { code: FaultCode::FailureOnAutoStart, message: why });
        }
    }
    Ok(())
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

fn live_dus(values: &Values) -> Vec<(String, DeploymentUnitConfig)> {
    // Filter out rows whose config keys were already deleted while status is still being withdrawn.
    DeploymentUnitConfig::all(values)
        .into_iter()
        .filter(|(row, _)| values.contains_key(&format!("{row}UUID")))
        .collect()
}

fn live_eus(values: &Values) -> Vec<(String, ExecutionUnitConfig)> {
    ExecutionUnitConfig::all(values).into_iter().filter(|(row, _)| values.contains_key(&format!("{row}EUID"))).collect()
}

#[allow(clippy::too_many_arguments)]
fn say_du(
    bus: &mut Bus<Event>,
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

#[allow(clippy::too_many_arguments)]
fn say_eu(
    bus: &mut Bus<Event>,
    row: &str,
    status: EuStatus,
    fault: Option<&EuFault>,
    version: &str,
    disk_kib: i64,
    mem_kib: i64,
    app_data_list: Vec<String>,
    marked_reasons: Vec<String>,
    budget_exceeded: bool,
    written_today_kib: u32,
) -> io::Result<()> {
    let (code, msg) = match fault {
        Some(f) => (f.code, f.message.as_str()),
        None => (FaultCode::NoFault, ""),
    };
    let marked = !marked_reasons.is_empty();
    bus.say(
        row,
        &ExecutionUnitState {
            Status: status,
            ExecutionFaultCode: code,
            ExecutionFaultMessage: msg.into(),
            Version: version.into(),
            DiskSpaceInUse: dot1os_sdk::Number(disk_kib),
            MemoryInUse: dot1os_sdk::Number(mem_kib),
            References: List::default(),
            ApplicationDataList: app_data_list.into_iter().collect(),
            Marked: marked,
            MarkedReasons: marked_reasons.into_iter().collect(),
            FlashBudgetExceeded: budget_exceeded,
            FlashWrittenTodayKiB: written_today_kib,
        },
    )
}

fn emit_change(
    bus: &mut Bus<Event>,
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

fn resolve_role_refs(values: &Values, req: &TextList, opt: &TextList) -> Vec<String> {
    let available = TrustRole::all(values);
    let mut out = Vec::new();
    for role in req.0.iter().chain(&opt.0) {
        let want = role.0.trim();
        let norm = format!("{}.", want.trim_end_matches('.'));
        if let Some((row, _)) = available
            .iter()
            .find(|(r, entry)| entry.Enable && (*r == norm || entry.Alias.0 == want || entry.Name.0 == want))
        {
            let trimmed = row.trim_end_matches('.').to_string();
            if !out.contains(&trimmed) {
                out.push(trimmed);
            }
        }
    }
    out
}

fn find_app_controller(values: &Values, uuid: &str) -> Option<String> {
    let want = format!("app::{uuid}");
    rows::rows(values, CONTROLLERS)
        .into_iter()
        .find(|row| values.get(&format!("{row}EndpointID")).is_some_and(|v| v == &want))
}

fn marked_reasons_for(values: &Values, eu_row: &str, eu: &ExecutionUnitConfig) -> Vec<String> {
    let mut reasons = Vec::new();
    if eu.Privileged {
        reasons.push("Privileged".into());
    }
    let net = ExecutionUnitNetworkConfig::read(values, &format!("{eu_row}NetworkConfig."));
    if net.ShareParentNetwork {
        reasons.push("ShareParentNetwork".into());
    }
    if !ExecutionUnitHostObject::inside(values, eu_row).is_empty() {
        reasons.push("HostObject".into());
    }
    let available = TrustRole::all(values);
    let assigned = resolve_role_refs(values, &eu.RequiredRoles, &eu.OptionalRoles);
    for role_ref in assigned {
        let row = format!("{role_ref}.");
        if available.iter().any(|(r, entry)| *r == row && entry.InspectsHome) {
            reasons.push("InspectsHome".into());
            break;
        }
    }
    reasons
}

fn publish_steady(bus: &mut Bus<Event>, state: &State, store: &AppStore) -> io::Result<()> {
    let roles = TrustRole::all(&bus.values)
        .into_iter()
        .filter(|(_, role)| role.Enable)
        .map(|(row, _)| row.trim_end_matches('.').to_string())
        .gather::<Vec<_>>();
    let dus = live_dus(&bus.values);
    let eus = live_eus(&bus.values);
    let all_data: Vec<(String, ExecEnvApplicationData)> = ExecEnvApplicationData::all(&bus.values)
        .into_iter()
        .filter(|(row, _)| bus.values.contains_key(&format!("{row}Name")))
        .collect();
    let stats = store.flash_stats();
    let total_written_kib = (state.flash_budget.total_written_today() / 1024) as u32;
    let wear_pct = if state.erase_cycles > 0 {
        ((u64::from(stats.max_ec) * 100) / u64::from(state.erase_cycles)).min(100) as u32
    } else {
        0
    };
    let avail_kib = (stats.avail_bytes / 1024) as i64;

    let mut marked_apps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut eu_reasons: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (eu_row, eu) in &eus {
        let reasons = marked_reasons_for(&bus.values, eu_row, eu);
        if !reasons.is_empty() {
            let env_key = env_row_for(eu);
            marked_apps.entry(env_key).or_default().push(eu_row.trim_end_matches('.').to_string());
        }
        eu_reasons.insert(eu_row.clone(), reasons);
    }
    for (row, env) in ExecEnvConfig::all(&bus.values) {
        let status = if env.Enable { ExecEnvRunStatus::Up } else { ExecEnvRunStatus::Disabled };
        let marked = marked_apps.remove(&row).unwrap_or_default();
        let daily_bytes = data::daily_budget_bytes(
            stats.total_bytes,
            state.erase_cycles,
            env.FlashLifeYears.0.max(1) as u32,
            env.DailyFlashBudgetKiB.0.max(0) as u32,
        );
        let shown = ExecEnvState {
            Name: env.Alias,
            Status: status,
            Type: "OCI".into(),
            Vendor: "dot1os".into(),
            Version: env!("CARGO_PKG_VERSION").into(),
            AvailableDiskSpace: dot1os_sdk::Number(avail_kib),
            AvailableRoles: roles.iter().cloned().collect(),
            MarkedApps: marked.into_iter().collect(),
            FlashMaxEraseCount: stats.max_ec,
            FlashEraseCycles: state.erase_cycles,
            FlashWearPercent: wear_pct,
            FlashBadBlocks: stats.bad_blocks,
            FlashDailyBudgetKiB: (daily_bytes / 1024) as u32,
            FlashWrittenTodayKiB: total_written_kib,
        };
        bus.say(&row, &shown)?;
    }

    for (data_row, _) in &all_data {
        let bytes = state.data_usage_by_row.get(data_row).copied().unwrap_or(0);
        let mib = if bytes == 0 { 0 } else { bytes.div_ceil(1024 * 1024) as u32 };
        bus.say(data_row, &ExecEnvApplicationDataState { Utilization: mib })?;
    }

    let busy_du: BTreeSet<String> = state
        .pending
        .iter()
        .map(|p| match &p.action {
            Action::Install { installing_row, .. } => installing_row.clone(),
            Action::Update { du_row, .. } | Action::Uninstall { du_row, .. } => du_row.clone(),
        })
        .chain(state.reconciling.iter().cloned())
        .chain(state.fetching_du.iter().cloned())
        .gather();

    for (du_row, du) in &dus {
        if busy_du.contains(du_row) {
            continue;
        }
        let eu_ref = eus.iter().find(|(_, eu)| eu.EUID.0 == du.UUID.0).map(|(r, _)| r.as_str()).unwrap_or("");
        say_du(bus, du_row, &du.UUID.0, DuStatus::Installed, true, eu_ref, Time(None), Time(None))?;
    }
    for (eu_row, eu) in eus {
        let version = dus.iter().find(|(_, du)| du.UUID.0 == eu.EUID.0).map_or("", |(_, du)| du.Version.0.as_str());
        let (status, mem_kib) = if let Some(app) = state.running.get(&eu_row) {
            (EuStatus::Active, app.memory_in_use_kib())
        } else if state.restarts.contains_key(&eu_row) {
            (EuStatus::Restarting, -1)
        } else {
            (EuStatus::Idle, -1)
        };
        let mut data_refs = Vec::new();
        let mut disk_bytes = 0u64;
        for (data_row, d) in &all_data {
            if d.ApplicationUUID.0 == eu.EUID.0 {
                data_refs.push(data_row.trim_end_matches('.').to_string());
                disk_bytes = disk_bytes.saturating_add(state.data_usage_by_row.get(data_row).copied().unwrap_or(0));
            }
        }
        let reasons = eu_reasons.remove(&eu_row).unwrap_or_default();
        let exceeded = state.flash_budget.is_exceeded(&eu.EUID.0);
        let written_kib = (state.flash_budget.written(&eu.EUID.0) / 1024) as u32;
        say_eu(
            bus,
            &eu_row,
            status,
            state.eu_faults.get(&eu_row),
            version,
            (disk_bytes / 1024) as i64,
            mem_kib,
            data_refs,
            reasons,
            exceeded,
            written_kib,
        )?;
        let net = ExecutionUnitNetworkConfig::read(&bus.values, &format!("{eu_row}NetworkConfig."));
        let env_row = env_row_for(&eu);
        let range = ExecEnvConfig::read(&bus.values, &env_row).NetworkRange.0;
        let slot = network::slot_for_eu(&bus.values, &eu_row, &range).unwrap_or(0);
        let iface_name = if !net.ShareParentNetwork && slot > 0 { format!("app{slot}") } else { String::new() };
        let app_v4 = if slot > 0 { network::slot_addrs(&range, slot).ok().map(|s| s.app_v4) } else { None };
        let (policies, pms) = network::find_app_refs(&bus.values, &eu_row, &eu.Alias.0, app_v4);
        bus.say(
            &format!("{eu_row}NetworkConfig."),
            &ExecutionUnitNetworkState {
                AccessInterfaceRefList: policies.into_iter().map(|r| r.trim_end_matches('.').to_string()).collect(),
                PortMappingRefList: pms.into_iter().map(|r| r.trim_end_matches('.').to_string()).collect(),
            },
        )?;
        let eu_num = eu_row.trim_end_matches('.').rsplit('.').next().unwrap_or("0");
        bus.say(&format!("apps.ExecutionUnit.{eu_num}."), &AppNetState { Interface: iface_name.into() })?;
    }
    Ok(())
}

fn handle_command(
    bus: &mut Bus<Event>,
    state: &mut State,
    store: &Arc<AppStore>,
    authorities: &Arc<Authorities>,
    id: u64,
    path: &str,
    given: &Values,
) -> io::Result<()> {
    let started = Time::now();
    if path == format!("{ROOT}InstallDU()") {
        return handle_install(bus, state, store, authorities, (id, started), given);
    }
    if let Some(du_row) = path.strip_suffix("Update()") {
        return handle_update(bus, state, store, authorities, (id, started), du_row, given);
    }
    if let Some(du_row) = path.strip_suffix("Uninstall()") {
        return handle_uninstall(bus, state, store.as_ref(), id, du_row, given, started);
    }
    if let Some(eu_row) = path.strip_suffix("SetRequestedState()") {
        return handle_set_requested_state(bus, state, store.as_ref(), id, eu_row, given);
    }
    bus.ran(id, Err(format!("unknown command {path}")))
}

fn handle_set_requested_state(
    bus: &mut Bus<Event>,
    state: &mut State,
    store: &AppStore,
    id: u64,
    eu_row: &str,
    given: &Values,
) -> io::Result<()> {
    let input = RequestedStateInput::read(given, "");
    if !live_eus(&bus.values).iter().any(|(r, _)| r == eu_row) {
        return bus.ran(id, Err(format!("{eu_row} does not exist")));
    }
    match input.RequestedState {
        RequestedState::Active => {
            state.restarts.remove(eu_row);
            match start_eu(bus, state, store, eu_row) {
                Ok(()) => bus.ran(id, Ok(Picture::default())),
                Err(why) => {
                    state
                        .eu_faults
                        .insert(eu_row.to_string(), EuFault { code: FaultCode::FailureOnStart, message: why.clone() });
                    bus.ran(id, Err(why))
                }
            }
        }
        RequestedState::Idle => {
            state.restarts.remove(eu_row);
            state.restart_after_update.remove(eu_row);
            if let Some(app) = state.running.get(eu_row) {
                app.request_stop();
            }
            bus.ran(id, Ok(Picture::default()))
        }
    }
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

fn validate_app_data(
    env: &ExecEnvConfig,
    inputs: &[(String, ApplicationDataInput)],
) -> Result<Vec<DataVolSpec>, String> {
    let mut names = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut total_kib = 0i64;
    let mut out = Vec::new();
    for (_, input) in inputs {
        let name = input.Name.0.trim();
        if name.is_empty() {
            return Err("ApplicationData Name must not be empty".into());
        }
        if input.Encrypted {
            return Err("encrypted ApplicationData volumes are not yet supported".into());
        }
        if !names.insert(name.to_string()) {
            return Err(format!("duplicate ApplicationData Name {name}"));
        }
        let access_path = data::validate_access_path(&input.AccessPath.0)?;
        if !paths.insert(access_path.clone()) {
            return Err(format!("duplicate ApplicationData AccessPath {access_path}"));
        }
        let cap_mib = input.Capacity.0.max(1) as u32;
        total_kib = total_kib.saturating_add(i64::from(cap_mib) * 1024);
        out.push(DataVolSpec { name: name.to_string(), cap_mib, retain: input.Retain, access_path });
    }
    if env.AllocatedDiskSpace.0 > 0 && total_kib > env.AllocatedDiskSpace.0 {
        return Err(format!(
            "ApplicationData capacity ({total_kib} KiB) exceeds ExecEnv AllocatedDiskSpace ({} KiB)",
            env.AllocatedDiskSpace.0
        ));
    }
    Ok(out)
}

fn validate_meta(
    values: &Values,
    env_ref: &str,
    unit: &UnitInput,
    network: &NetworkInput,
    has_host_objects: bool,
) -> Result<(ImageRef, String, String), String> {
    let (env_row, env) = resolve_env(values, env_ref)?;
    let image = ImageRef::parse(&unit.URL.0)?;
    trust::registry_allowed(&image, &env.AllowedRegistries)?;
    trust::check_signature_policy(&image.digest, &unit.Signature.0, env.RequireSignature, values)?;
    check_roles(values, &unit.RequiredRoles)?;
    check_roles(values, &unit.OptionalRoles)?;
    check_allowed(&env, unit.Privileged, network.ShareParentNetwork, has_host_objects)?;
    let version = if unit.ModuleVersion.0.trim().is_empty() {
        image.default_version()
    } else {
        unit.ModuleVersion.0.trim().to_string()
    };
    Ok((image, env_row, version))
}

fn creds_of(unit: &UnitInput) -> Option<(String, String)> {
    if unit.Username.0.is_empty() && unit.Password.0.is_empty() {
        None
    } else {
        Some((unit.Username.0.clone(), unit.Password.0.clone()))
    }
}

fn new_uuid() -> String {
    let a = random().unwrap_or(1);
    let b = random().unwrap_or(2);
    let c = random().unwrap_or(3);
    let d = random().unwrap_or(4);
    format!("{a:08x}-{:04x}-4{:03x}-{:04x}-{c:08x}{:04x}", b >> 16, b & 0x0fff, (d >> 16) & 0x3fff | 0x8000, d & 0xffff)
}

fn fail_op(
    bus: &mut Bus<Event>,
    id: u64,
    meta: (&str, &str, &str, &str),
    started: Time,
    why: String,
) -> io::Result<()> {
    let (uuid, du_ref, version, op) = meta;
    emit_change(bus, (uuid, du_ref, version, "Failed", op), false, "", (started, Time::now()), (FAULT_INVALID, &why))?;
    bus.ran(id, Err(why))
}

fn to_ops_set(row: &str, pairs: Vec<(&str, String)>) -> Vec<Op> {
    pairs.into_iter().map(|(k, v)| Op::Set { path: format!("{row}{k}"), value: v }).collect()
}

fn commit_install(
    bus: &mut Bus<Event>,
    state: &mut State,
    op: (u64, Time),
    installing_row: String,
    env_row: String,
    unit: UnitCommit,
) -> io::Result<()> {
    let (id, started) = op;
    let UnitCommit { uuid, name, url, version, cfg } = unit;
    let du_alias = unique_alias(&bus.values, DEPLOYMENT_UNITS, &name, &uuid);
    let eu_alias = unique_alias(&bus.values, EXECUTION_UNITS, &name, &uuid);
    let env_ref = env_row.trim_end_matches('.');
    let du = DeploymentUnitConfig {
        UUID: uuid.as_str().into(),
        Alias: du_alias.as_str().into(),
        Name: name.as_str().into(),
        URL: url.as_str().into(),
        Version: version.as_str().into(),
        ExecutionEnvRef: env_ref.into(),
        Signature: cfg.signature.as_str().into(),
    };
    let role_refs = resolve_role_refs(&bus.values, &cfg.req_roles, &cfg.opt_roles);
    let eu = ExecutionUnitConfig {
        EUID: uuid.as_str().into(),
        Alias: eu_alias.as_str().into(),
        Name: name.as_str().into(),
        AutoStart: cfg.auto_start,
        Privileged: cfg.privileged,
        AllocatedMemory: dot1os_sdk::Number(cfg.mem),
        AllocatedDiskSpace: dot1os_sdk::Number(cfg.disk),
        AllocatedCPUPercent: dot1os_sdk::Number(cfg.cpu),
        RequiredRoles: cfg.req_roles,
        OptionalRoles: cfg.opt_roles,
        RegisterTrustPaths: cfg.trust_paths,
        ExecutionEnvRef: env_ref.into(),
    };
    let du_op = du.row(DEPLOYMENT_UNITS);
    let mut eu_op = eu.row(EXECUTION_UNITS);
    let env_cfg = ExecEnvConfig::read(&bus.values, &env_row);
    let net_addrs = if !cfg.share_parent_net && network::has_network_tables(&bus.values) {
        Some(network::allocate_slot(&bus.values, &env_cfg.NetworkRange.0).map_err(io::Error::other)?)
    } else {
        None
    };
    if (cfg.share_parent_net || !cfg.access_ifaces.0.is_empty())
        && let Op::Add { values, .. } = &mut eu_op
    {
        values.insert("NetworkConfig.ShareParentNetwork".into(), cfg.share_parent_net.to_string());
        values.insert("NetworkConfig.AccessInterfaces".into(), join_list(&cfg.access_ifaces));
    }
    let mut ops = vec![du_op, eu_op];
    if bus.values.keys().any(|k| k.starts_with("Device.LocalAgent.")) {
        let ctrl_alias = unique_alias(&bus.values, CONTROLLERS, &format!("app-{eu_alias}"), &uuid);
        let mut ctrl_vals = BTreeMap::new();
        ctrl_vals.insert("Enable".into(), "true".into());
        ctrl_vals.insert("Alias".into(), ctrl_alias.clone());
        ctrl_vals.insert("EndpointID".into(), format!("app::{uuid}"));
        ctrl_vals.insert("AssignedRole".into(), role_refs.join(","));
        ops.push(Op::Add { table: CONTROLLERS.into(), number: None, values: ctrl_vals });
        let mut mtp_vals = BTreeMap::new();
        mtp_vals.insert("Enable".into(), "true".into());
        mtp_vals.insert("Alias".into(), "uds".into());
        mtp_vals.insert("Protocol".into(), "UDS".into());
        ops.push(Op::Add {
            table: format!("{CONTROLLERS}[Alias==\"{ctrl_alias}\"].MTP."),
            number: None,
            values: mtp_vals,
        });
    }
    if let Some(addrs) = &net_addrs {
        ops.extend(network::build_install_ops(&uuid, &eu_alias, addrs, &cfg.access_ifaces, &cfg.port_mappings));
    }
    for (idx, hm) in cfg.host_mounts.iter().enumerate() {
        let mut values = BTreeMap::new();
        values.insert("Alias".into(), format!("mount-{}", idx + 1));
        values.insert("Source".into(), hm.source.clone());
        values.insert("Destination".into(), hm.destination.clone());
        values.insert("Options".into(), if hm.read_only { "ro".into() } else { "rw".into() });
        ops.push(Op::Add { table: format!("{EXECUTION_UNITS}[EUID=={uuid}].HostObject."), number: None, values });
    }
    for (idx, (k, v)) in cfg.env_vars.iter().enumerate() {
        let mut values = BTreeMap::new();
        values.insert("Alias".into(), format!("env-{}", idx + 1));
        values.insert("Key".into(), k.clone());
        values.insert("Value".into(), v.clone());
        ops.push(Op::Add { table: format!("{EXECUTION_UNITS}[EUID=={uuid}].EnvVariable."), number: None, values });
    }
    for vol in &cfg.app_data {
        let alias = unique_alias(
            &bus.values,
            &format!("{env_row}ApplicationData."),
            &format!("{eu_alias}-{}", vol.name),
            &uuid,
        );
        let mut values = BTreeMap::new();
        values.insert("Alias".into(), alias);
        values.insert("Name".into(), vol.name.clone());
        values.insert("Capacity".into(), vol.cap_mib.to_string());
        values.insert("Encrypted".into(), "false".into());
        values.insert(
            "Retain".into(),
            match vol.retain {
                RetainPolicy::UntilStopped => "UntilStopped",
                RetainPolicy::Forever => "Forever",
            }
            .into(),
        );
        values.insert("AccessPath".into(), vol.access_path.clone());
        values.insert("ApplicationUUID".into(), uuid.clone());
        ops.push(Op::Add { table: format!("{env_row}ApplicationData."), number: None, values });
    }

    state.next_commit += 1;
    state.pending.push(Pending {
        id,
        started,
        deadline: Instant::now() + COMMIT_TIMEOUT,
        action: Action::Install { installing_row, uuid, version, env_row },
    });
    bus.commit(state.next_commit, ops)
}

fn build_update_ops(
    values: &Values,
    store: &AppStore,
    data_usage_by_row: &mut BTreeMap<String, u64>,
    du_row: &str,
    eu_row: &str,
    unit: &UnitCommit,
) -> Vec<Op> {
    let UnitCommit { uuid, name, url, version, cfg } = unit;
    let p = cfg.provided;
    let mut du_sets = vec![("Name", name.clone()), ("URL", url.clone()), ("Version", version.clone())];
    if p.signature {
        du_sets.push(("X_ISPX-CO_Signature", cfg.signature.clone()));
    }
    let mut ops = to_ops_set(du_row, du_sets);
    if eu_row.is_empty() {
        return ops;
    }

    let mut eu_sets = vec![("Name", name.clone())];
    if p.auto_start {
        eu_sets.push(("AutoStart", cfg.auto_start.to_string()));
    }
    if p.privileged {
        eu_sets.push(("Privileged", cfg.privileged.to_string()));
    }
    if p.mem {
        eu_sets.push(("AllocatedMemory", cfg.mem.to_string()));
    }
    if p.disk {
        eu_sets.push(("AllocatedDiskSpace", cfg.disk.to_string()));
    }
    if p.cpu {
        eu_sets.push(("AllocatedCPUPercent", cfg.cpu.to_string()));
    }
    if p.req_roles {
        eu_sets.push(("RequiredRoles", join_list(&cfg.req_roles)));
    }
    if p.opt_roles {
        eu_sets.push(("OptionalRoles", join_list(&cfg.opt_roles)));
    }
    if p.trust_paths {
        eu_sets.push(("RegisterTrustPaths", join_list(&cfg.trust_paths)));
    }
    if p.share_parent_net {
        eu_sets.push(("NetworkConfig.ShareParentNetwork", cfg.share_parent_net.to_string()));
    }
    if p.access_ifaces {
        eu_sets.push(("NetworkConfig.AccessInterfaces", join_list(&cfg.access_ifaces)));
    }
    ops.extend(to_ops_set(eu_row, eu_sets));

    let eu_cfg = ExecutionUnitConfig::read(values, eu_row);
    let existing_net = ExecutionUnitNetworkConfig::read(values, &format!("{eu_row}NetworkConfig."));
    let effective_share_parent =
        if p.share_parent_net { cfg.share_parent_net } else { existing_net.ShareParentNetwork };
    let env_row = if eu_cfg.ExecutionEnvRef.0.is_empty() {
        format!("{EXEC_ENVS}1.")
    } else {
        format!("{}.", eu_cfg.ExecutionEnvRef.0.trim_end_matches('.'))
    };
    let range = ExecEnvConfig::read(values, &env_row).NetworkRange.0;
    let slot = network::slot_for_eu(values, eu_row, &range).unwrap_or(0);
    let app_v4 = if slot > 0 { network::slot_addrs(&range, slot).ok().map(|s| s.app_v4) } else { None };
    if (p.req_roles || p.opt_roles)
        && let Some(ctrl_row) = find_app_controller(values, uuid)
    {
        let eff_req = if p.req_roles { &cfg.req_roles } else { &eu_cfg.RequiredRoles };
        let eff_opt = if p.opt_roles { &cfg.opt_roles } else { &eu_cfg.OptionalRoles };
        let role_refs = resolve_role_refs(values, eff_req, eff_opt);
        ops.push(Op::Set { path: format!("{ctrl_row}AssignedRole"), value: role_refs.join(",") });
    }
    if p.env_vars {
        for (old_row, _) in ExecutionUnitEnvVar::inside(values, eu_row) {
            ops.push(Op::Delete { path: old_row });
        }
        for (idx, (k, v)) in cfg.env_vars.iter().enumerate() {
            let mut vals = BTreeMap::new();
            vals.insert("Alias".into(), format!("env-{}", idx + 1));
            vals.insert("Key".into(), k.clone());
            vals.insert("Value".into(), v.clone());
            ops.push(Op::Add { table: format!("{eu_row}EnvVariable."), number: None, values: vals });
        }
    }
    let existing_data = app_data_rows_for(values, uuid);
    if cfg.has_app_data && p.app_data {
        let keep_names: BTreeSet<&str> = cfg.app_data.iter().map(|v| v.name.as_str()).collect();
        for (old_row, old_vol) in &existing_data {
            if !cfg.retain_data || !keep_names.contains(old_vol.Name.0.as_str()) {
                let _ = store.remove_data(&data::data_key(uuid, &old_vol.Name.0));
                data_usage_by_row.remove(old_row);
            }
            ops.push(Op::Delete { path: old_row.clone() });
        }
        for vol in &cfg.app_data {
            let alias = unique_alias(
                values,
                &format!("{env_row}ApplicationData."),
                &format!("{}-{}", eu_cfg.Alias.0, vol.name),
                uuid,
            );
            let mut vals = BTreeMap::new();
            vals.insert("Alias".into(), alias);
            vals.insert("Name".into(), vol.name.clone());
            vals.insert("Capacity".into(), vol.cap_mib.to_string());
            vals.insert("Encrypted".into(), "false".into());
            vals.insert(
                "Retain".into(),
                match vol.retain {
                    RetainPolicy::UntilStopped => "UntilStopped",
                    RetainPolicy::Forever => "Forever",
                }
                .into(),
            );
            vals.insert("AccessPath".into(), vol.access_path.clone());
            vals.insert("ApplicationUUID".into(), uuid.clone());
            ops.push(Op::Add { table: format!("{env_row}ApplicationData."), number: None, values: vals });
        }
    } else if !cfg.retain_data {
        for (old_row, old_vol) in &existing_data {
            let _ = store.remove_data(&data::data_key(uuid, &old_vol.Name.0));
            data_usage_by_row.remove(old_row);
        }
    }
    let replace_policies = p.access_ifaces || p.share_parent_net;
    let replace_pms = p.port_mappings || p.share_parent_net;
    if replace_policies || replace_pms {
        ops.extend(network::build_selective_cleanup_ops(
            values,
            eu_row,
            &eu_cfg.Alias.0,
            app_v4,
            replace_policies,
            replace_pms,
            false,
        ));
        if !effective_share_parent && let Some(ip_row) = network::find_ip_iface(values, eu_row) {
            if replace_policies {
                let eff_access = if p.access_ifaces { &cfg.access_ifaces } else { &existing_net.AccessInterfaces };
                ops.extend(network::build_policy_ops(&eu_cfg.Alias.0, ip_row.trim_end_matches('.'), eff_access));
            }
            if replace_pms
                && p.port_mappings
                && let Some(v4) = app_v4
            {
                ops.extend(network::build_port_mapping_ops(&eu_cfg.Alias.0, v4, &cfg.port_mappings));
            }
        }
    }
    ops
}

fn commit_update(
    bus: &mut Bus<Event>,
    state: &mut State,
    store: &AppStore,
    op: (u64, Time),
    du_row: String,
    eu_row: String,
    unit: UnitCommit,
) -> io::Result<()> {
    let (id, started) = op;
    if let Some(app) = state.running.get(&eu_row) {
        state.restart_after_update.insert(eu_row.clone());
        app.request_stop();
    }
    let ops = build_update_ops(&bus.values, store, &mut state.data_usage_by_row, &du_row, &eu_row, &unit);
    let UnitCommit { uuid, url, version, .. } = unit;

    state.next_commit += 1;
    state.pending.push(Pending {
        id,
        started,
        deadline: Instant::now() + COMMIT_TIMEOUT,
        action: Action::Update { du_row, eu_row, uuid, url, version },
    });
    bus.commit(state.next_commit, ops)
}

fn handle_install(
    bus: &mut Bus<Event>,
    state: &mut State,
    store: &Arc<AppStore>,
    authorities: &Arc<Authorities>,
    op: (u64, Time),
    given: &Values,
) -> io::Result<()> {
    let (id, started) = op;
    let unit = UnitInput::read(given, "");
    let only = InstallOnly::read(given, "");
    let resources = ResourcesInput::read(given, "");
    let network = NetworkInput::read(given, "");
    let host_objects = HostObjectInput::all(given);
    let env_inputs = EnvVarInput::all(given);
    let data_inputs = ApplicationDataInput::all(given);
    let uuid = if only.UUID.0.trim().is_empty() { new_uuid() } else { only.UUID.0.trim().to_string() };

    let validated = if live_dus(&bus.values).iter().any(|(_, du)| du.UUID.0 == uuid) {
        Err(format!("deployment unit with UUID {uuid} is already installed"))
    } else {
        validate_meta(&bus.values, &only.ExecutionEnvRef.0, &unit, &network, !host_objects.is_empty())
    };
    let port_mappings = match network::parse_port_mappings(given) {
        Ok(pm) => pm,
        Err(why) => return fail_op(bus, id, (&uuid, "", &unit.ModuleVersion.0, "Install"), started, why),
    };
    let (image, env_row, version) = match validated {
        Ok(ok) => ok,
        Err(why) => return fail_op(bus, id, (&uuid, "", &unit.ModuleVersion.0, "Install"), started, why),
    };
    let env_cfg = ExecEnvConfig::read(&bus.values, &env_row);
    let app_data = match validate_app_data(&env_cfg, &data_inputs) {
        Ok(d) => d,
        Err(why) => return fail_op(bus, id, (&uuid, "", &unit.ModuleVersion.0, "Install"), started, why),
    };
    let has_app_data = !data_inputs.is_empty();
    let cfg = PendingUnitCfg::from_inputs(
        &unit,
        &resources,
        &network,
        port_mappings,
        &host_objects,
        &env_inputs,
        app_data,
        has_app_data,
        true,
        UpdateFields::all(),
    );
    let name = image.short_name();
    let creds = creds_of(&unit);
    let commit = UnitCommit { uuid, name, url: unit.URL.0, version, cfg };
    let installing_row = format!("{DEPLOYMENT_UNITS}{}.", next_free_number(&bus.values, DEPLOYMENT_UNITS));

    match image.source {
        Source::Local => {
            if let Err(why) = store.verify_local(&image) {
                return fail_op(bus, id, (&commit.uuid, "", &commit.version, "Install"), started, why);
            }
            say_du(bus, &installing_row, &commit.uuid, DuStatus::Installing, false, "", Time(None), Time(None))?;
            commit_install(bus, state, (id, started), installing_row, env_row, commit)
        }
        Source::Registry { .. } => {
            say_du(bus, &installing_row, &commit.uuid, DuStatus::Installing, false, "", Time(None), Time(None))?;
            state.in_flight += 1;
            let tell = bus.teller();
            let store_bg = Arc::clone(store);
            let auth_bg = Arc::clone(authorities);
            thread::spawn(move || {
                let c_ref = creds.as_ref().map(|(u, p)| (u.as_str(), p.as_str()));
                let result = registry::fetch_image(
                    store_bg.as_ref(),
                    &auth_bg,
                    &image,
                    c_ref,
                    Platform::current(),
                    DEFAULT_TIMEOUT,
                );
                let _ = tell(Event::InstallReady { id, started, installing_row, env_row, unit: commit, result });
            });
            Ok(())
        }
    }
}

fn handle_update(
    bus: &mut Bus<Event>,
    state: &mut State,
    store: &Arc<AppStore>,
    authorities: &Arc<Authorities>,
    op: (u64, Time),
    du_row: &str,
    given: &Values,
) -> io::Result<()> {
    let (id, started) = op;
    let existing = live_dus(&bus.values).into_iter().find(|(row, _)| row == du_row);
    let Some((_, current)) = existing else {
        return fail_op(bus, id, ("", du_row, "", "Update"), started, format!("{du_row} does not exist"));
    };
    let unit = UnitInput::read(given, "");
    let only = UpdateOnly::read(given, "");
    let resources = ResourcesInput::read(given, "");
    let network = NetworkInput::read(given, "");
    let host_objects = HostObjectInput::all(given);
    let env_inputs = EnvVarInput::all(given);
    let data_inputs = ApplicationDataInput::all(given);

    let (image, env_row, version) =
        match validate_meta(&bus.values, &current.ExecutionEnvRef.0, &unit, &network, !host_objects.is_empty()) {
            Ok(ok) => ok,
            Err(why) => {
                return fail_op(bus, id, (&current.UUID.0, du_row, &current.Version.0, "Update"), started, why);
            }
        };
    let port_mappings = match network::parse_port_mappings(given) {
        Ok(pm) => pm,
        Err(why) => return fail_op(bus, id, (&current.UUID.0, du_row, &current.Version.0, "Update"), started, why),
    };
    let env_cfg = ExecEnvConfig::read(&bus.values, &env_row);
    let app_data = match validate_app_data(&env_cfg, &data_inputs) {
        Ok(d) => d,
        Err(why) => return fail_op(bus, id, (&current.UUID.0, du_row, &current.Version.0, "Update"), started, why),
    };
    let eu_row = live_eus(&bus.values)
        .into_iter()
        .find(|(_, eu)| eu.EUID.0 == current.UUID.0)
        .map(|(r, _)| r)
        .unwrap_or_default();
    let cfg = PendingUnitCfg::from_inputs(
        &unit,
        &resources,
        &network,
        port_mappings,
        &host_objects,
        &env_inputs,
        app_data,
        !data_inputs.is_empty(),
        only.RetainData,
        UpdateFields::from_given(given),
    );
    let name = image.short_name();
    let creds = creds_of(&unit);
    let commit = UnitCommit { uuid: current.UUID.0, name, url: unit.URL.0, version, cfg };

    match image.source {
        Source::Local => {
            if let Err(why) = store.verify_local(&image) {
                return fail_op(bus, id, (&commit.uuid, du_row, &current.Version.0, "Update"), started, why);
            }
            say_du(bus, du_row, &commit.uuid, DuStatus::Updating, true, &eu_row, Time(None), Time(None))?;
            commit_update(bus, state, store.as_ref(), (id, started), du_row.to_string(), eu_row, commit)
        }
        Source::Registry { .. } => {
            say_du(bus, du_row, &commit.uuid, DuStatus::Updating, true, &eu_row, Time(None), Time(None))?;
            state.fetching_du.insert(du_row.to_string());
            state.in_flight += 1;
            let tell = bus.teller();
            let store_bg = Arc::clone(store);
            let auth_bg = Arc::clone(authorities);
            let du_row = du_row.to_string();
            thread::spawn(move || {
                let c_ref = creds.as_ref().map(|(u, p)| (u.as_str(), p.as_str()));
                let result = registry::fetch_image(
                    store_bg.as_ref(),
                    &auth_bg,
                    &image,
                    c_ref,
                    Platform::current(),
                    DEFAULT_TIMEOUT,
                );
                let _ = tell(Event::UpdateReady { id, started, du_row, eu_row, unit: commit, result });
            });
            Ok(())
        }
    }
}

fn handle_uninstall(
    bus: &mut Bus<Event>,
    state: &mut State,
    store: &AppStore,
    id: u64,
    du_row: &str,
    given: &Values,
    started: Time,
) -> io::Result<()> {
    let input = UninstallInput::read(given, "");
    let existing = live_dus(&bus.values).into_iter().find(|(row, _)| row == du_row);
    let Some((_, current)) = existing else {
        return fail_op(bus, id, ("", du_row, "", "Uninstall"), started, format!("{du_row} does not exist"));
    };
    let eu_row = live_eus(&bus.values)
        .into_iter()
        .find(|(_, eu)| eu.EUID.0 == current.UUID.0)
        .map(|(r, _)| r)
        .unwrap_or_default();

    state.restarts.remove(&eu_row);
    state.eu_faults.remove(&eu_row);
    if let Some(app) = state.running.remove(&eu_row) {
        app.request_stop();
    }
    finalize_eu_data(&bus.values, state, store, &eu_row, input.RetainData);
    state.flash_budget.remove_app(&current.UUID.0);

    say_du(bus, du_row, &current.UUID.0, DuStatus::Uninstalling, true, &eu_row, Time(None), Time(None))?;

    let mut ops = vec![Op::RevertOwner { owner: format!("app:{}", current.UUID.0) }];
    let mut data_rows = Vec::new();
    if !input.RetainData {
        for (data_row, vol) in app_data_rows_for(&bus.values, &current.UUID.0) {
            let _ = store.remove_data(&data::data_key(&current.UUID.0, &vol.Name.0));
            state.data_usage_by_row.remove(&data_row);
            ops.push(Op::Delete { path: data_row.clone() });
            data_rows.push(data_row);
        }
    }
    if let Some(ctrl_row) = find_app_controller(&bus.values, &current.UUID.0) {
        ops.push(Op::Delete { path: ctrl_row });
    }
    if !eu_row.is_empty() {
        let eu_cfg = ExecutionUnitConfig::read(&bus.values, &eu_row);
        let env_row = if eu_cfg.ExecutionEnvRef.0.is_empty() {
            format!("{EXEC_ENVS}1.")
        } else {
            format!("{}.", eu_cfg.ExecutionEnvRef.0.trim_end_matches('.'))
        };
        let range = ExecEnvConfig::read(&bus.values, &env_row).NetworkRange.0;
        let slot = network::slot_for_eu(&bus.values, &eu_row, &range).unwrap_or(0);
        let app_v4 = if slot > 0 { network::slot_addrs(&range, slot).ok().map(|s| s.app_v4) } else { None };
        ops.extend(network::build_cleanup_ops(&bus.values, &eu_row, &eu_cfg.Alias.0, app_v4, true));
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
            data_rows,
            uuid: current.UUID.0,
            version: current.Version.0,
        },
    });
    bus.commit(state.next_commit, ops)
}

fn handle_event(bus: &mut Bus<Event>, state: &mut State, store: &AppStore, event: Event) -> io::Result<()> {
    match event {
        Event::InstallReady { id, started, installing_row, env_row, unit, result } => {
            state.in_flight = state.in_flight.saturating_sub(1);
            match result {
                Ok(_) => commit_install(bus, state, (id, started), installing_row, env_row, unit),
                Err(why) => {
                    bus.gone(&installing_row)?;
                    fail_op(bus, id, (&unit.uuid, "", &unit.version, "Install"), started, why)
                }
            }
        }
        Event::UpdateReady { id, started, du_row, eu_row, unit, result } => {
            state.fetching_du.remove(&du_row);
            state.in_flight = state.in_flight.saturating_sub(1);
            match result {
                Ok(_) => commit_update(bus, state, store, (id, started), du_row, eu_row, unit),
                Err(why) => {
                    say_du(bus, &du_row, &unit.uuid, DuStatus::Installed, true, &eu_row, Time(None), Time(None))?;
                    fail_op(bus, id, (&unit.uuid, &du_row, &unit.version, "Update"), started, why)
                }
            }
        }
        Event::Reconciled { du_row, uuid, version, result } => {
            state.reconciling.remove(&du_row);
            state.in_flight = state.in_flight.saturating_sub(1);
            let now = Time::now();
            let eu_row =
                live_eus(&bus.values).into_iter().find(|(_, eu)| eu.EUID.0 == uuid).map(|(r, _)| r).unwrap_or_default();
            match result {
                Ok(_) => {
                    say_du(bus, &du_row, &uuid, DuStatus::Installed, true, &eu_row, Time(None), now)?;
                    emit_change(
                        bus,
                        (&uuid, &du_row, &version, "Installed", "Install"),
                        true,
                        &eu_row,
                        (now, now),
                        (0, ""),
                    )?;
                }
                Err(why) => {
                    say_du(bus, &du_row, &uuid, DuStatus::Installed, false, &eu_row, Time(None), now)?;
                    emit_change(
                        bus,
                        (&uuid, &du_row, &version, "Failed", "Install"),
                        false,
                        &eu_row,
                        (now, now),
                        (FAULT_INVALID, &why),
                    )?;
                }
            }
            maybe_gc(state, store, &bus.values);
            Ok(())
        }
        Event::AppExited { eu_row, info } => {
            state.running.remove(&eu_row);
            finalize_eu_data(&bus.values, state, store, &eu_row, true);
            if info.oom_killed {
                state.eu_faults.insert(
                    eu_row.clone(),
                    EuFault { code: FaultCode::FailureWhileActive, message: "stopped: out of memory".into() },
                );
            } else if info.pids_hit {
                state.eu_faults.insert(
                    eu_row.clone(),
                    EuFault { code: FaultCode::FailureWhileActive, message: "stopped: process limit reached".into() },
                );
            } else if !info.stopped_by_request && info.code != 0 {
                state.eu_faults.insert(
                    eu_row.clone(),
                    EuFault {
                        code: FaultCode::FailureWhileActive,
                        message: format!("exited with status {}", info.code),
                    },
                );
            } else if info.stopped_by_request
                && state.eu_faults.get(&eu_row).is_some_and(|f| f.message != BUDGET_EXCEEDED_MSG)
            {
                state.eu_faults.remove(&eu_row);
            }

            if state.restart_after_update.remove(&eu_row)
                && !state.pending.iter().any(|p| matches!(&p.action, Action::Update { eu_row: r, .. } if r == &eu_row))
            {
                if let Err(why) = start_eu(bus, state, store, &eu_row) {
                    state.eu_faults.insert(eu_row, EuFault { code: FaultCode::FailureOnStart, message: why });
                }
            } else if !info.stopped_by_request && live_eus(&bus.values).iter().any(|(r, _)| r == &eu_row) {
                let ar = ExecutionUnitAutoRestart::read(&bus.values, &format!("{eu_row}AutoRestart."));
                if ar.Enable {
                    let prev = state.restarts.get(&eu_row).map(|p| p.retries).unwrap_or(0);
                    if prev < ar.MaximumRetryCount {
                        let mult = (ar.RetryIntervalMultiplier.max(1000) as f64) / 1000.0;
                        let secs = ((ar.RetryMinimumWaitInterval as f64) * mult.powi(prev as i32))
                            .min(ar.RetryMaximumWaitInterval as f64)
                            .max(1.0);
                        state.restarts.insert(
                            eu_row,
                            RestartPlan { retries: prev + 1, at: Instant::now() + Duration::from_secs_f64(secs) },
                        );
                    }
                }
            }
            Ok(())
        }
    }
}

fn resolve_pending(bus: &mut Bus<Event>, state: &mut State, store: &AppStore) -> io::Result<()> {
    let mut done = Vec::new();
    let mut keep = Vec::new();
    for pending in std::mem::take(&mut state.pending) {
        let ready = match &pending.action {
            Action::Install { uuid, .. } => {
                live_dus(&bus.values).iter().any(|(_, du)| du.UUID.0 == *uuid)
                    && live_eus(&bus.values).iter().any(|(_, eu)| eu.EUID.0 == *uuid)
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
                let du_row = live_dus(&bus.values)
                    .into_iter()
                    .find(|(_, du)| du.UUID.0 == uuid)
                    .map(|(row, _)| row)
                    .unwrap_or_else(|| installing_row.clone());
                let eu_row = live_eus(&bus.values)
                    .into_iter()
                    .find(|(_, eu)| eu.EUID.0 == uuid)
                    .map(|(row, _)| row)
                    .unwrap_or_default();
                if installing_row != du_row {
                    bus.gone(&installing_row)?;
                }
                say_du(bus, &du_row, &uuid, DuStatus::Installed, true, &eu_row, now, now)?;
                if !eu_row.is_empty() {
                    let eu_cfg = ExecutionUnitConfig::read(&bus.values, &eu_row);
                    let reasons = marked_reasons_for(&bus.values, &eu_row, &eu_cfg);
                    let data_refs = app_data_rows_for(&bus.values, &uuid)
                        .into_iter()
                        .map(|(r, _)| r.trim_end_matches('.').to_string())
                        .collect();
                    say_eu(bus, &eu_row, EuStatus::Idle, None, &version, 0, -1, data_refs, reasons, false, 0)?;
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
                    let eu_cfg = ExecutionUnitConfig::read(&bus.values, &eu_row);
                    let reasons = marked_reasons_for(&bus.values, &eu_row, &eu_cfg);
                    let data_refs = app_data_rows_for(&bus.values, &uuid)
                        .into_iter()
                        .map(|(r, _)| r.trim_end_matches('.').to_string())
                        .collect();
                    let exceeded = state.flash_budget.is_exceeded(&uuid);
                    let written_kib = (state.flash_budget.written(&uuid) / 1024) as u32;
                    say_eu(
                        bus,
                        &eu_row,
                        EuStatus::Idle,
                        state.eu_faults.get(&eu_row),
                        &version,
                        0,
                        -1,
                        data_refs,
                        reasons,
                        exceeded,
                        written_kib,
                    )?;
                }
                if !state.running.contains_key(&eu_row)
                    && state.restart_after_update.remove(&eu_row)
                    && let Err(why) = start_eu(bus, state, store, &eu_row)
                {
                    state.eu_faults.insert(eu_row.clone(), EuFault { code: FaultCode::FailureOnStart, message: why });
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
            Action::Uninstall { du_row, eu_row, data_rows, uuid, version } => {
                state.auto_started.remove(&eu_row);
                state.restarts.remove(&eu_row);
                if let Some(app) = state.running.remove(&eu_row) {
                    app.request_stop();
                }
                finalize_eu_data(&bus.values, state, store, &eu_row, false);
                bus.gone(&du_row)?;
                if !eu_row.is_empty() {
                    bus.gone(&eu_row)?;
                }
                for data_row in data_rows {
                    bus.gone(&data_row)?;
                }
                maybe_gc(state, store, &bus.values);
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

fn expire_pending(bus: &mut Bus<Event>, state: &mut State) -> io::Result<()> {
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
    const ROLES: &str = "Device.LocalAgent.ControllerTrust.Role.";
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
        assert_eq!(store.verify_local(&ok).unwrap(), 3);
        let bad = ImageRef::parse(&format!("portal@sha256:{}", "a".repeat(64))).unwrap();
        assert!(store.verify_local(&bad).is_err());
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
        assert!(all.iter().any(|d| d.path == format!("{EXECUTION_UNITS}{{i}}.SetRequestedState()")));
        assert!(all.iter().any(|d| d.path == DU_STATE_CHANGE));
        assert!(all.iter().any(|d| d.path == format!("{EXEC_ENVS}{{i}}.ApplicationData.{{i}}.Capacity")));
    }

    #[test]
    fn validates_application_data_inputs() {
        let env = ExecEnvConfig { AllocatedDiskSpace: dot1os_sdk::Number(2048), ..ExecEnvConfig::first() };
        let good = [(
            "1".into(),
            ApplicationDataInput {
                Name: "state".into(),
                Capacity: dot1os_sdk::Number(1),
                Encrypted: false,
                Retain: RetainPolicy::Forever,
                AccessPath: "/data".into(),
            },
        )];
        let parsed = validate_app_data(&env, &good).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].access_path, "/data");

        let mut dup = good.to_vec();
        dup.push(("2".into(), good[0].1.clone()));
        assert!(validate_app_data(&env, &dup).unwrap_err().contains("duplicate"));

        let enc = [("1".into(), ApplicationDataInput { Encrypted: true, ..good[0].1.clone() })];
        assert!(validate_app_data(&env, &enc).unwrap_err().contains("encrypted"));

        let too_big = [("1".into(), ApplicationDataInput { Capacity: dot1os_sdk::Number(4), ..good[0].1.clone() })];
        assert!(validate_app_data(&env, &too_big).unwrap_err().contains("AllocatedDiskSpace"));
    }

    #[test]
    fn application_data_saves_restores_and_respects_budget() {
        let dir = std::env::temp_dir().join(format!("dot1os-apps-data-life-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = AppStore::open(dir.to_str().unwrap()).unwrap();
        let euid = format!("test-data-{}", std::process::id());
        let env_row = format!("{EXEC_ENVS}1.");
        let eu_row = format!("{EXECUTION_UNITS}1.");
        let data_row = format!("{env_row}ApplicationData.1.");
        let values = Values::from([
            (format!("{env_row}Alias"), "default".into()),
            (format!("{env_row}Enable"), "true".into()),
            (format!("{env_row}X_ISPX-CO_DailyFlashBudgetKiB"), "1".into()),
            (format!("{eu_row}EUID"), euid.clone()),
            (format!("{data_row}Alias"), "a-state".into()),
            (format!("{data_row}Name"), "state".into()),
            (format!("{data_row}Capacity"), "1".into()),
            (format!("{data_row}Retain"), "Forever".into()),
            (format!("{data_row}AccessPath"), "/data".into()),
            (format!("{data_row}ApplicationUUID"), euid.clone()),
        ]);
        let mut state = State { erase_cycles: 100_000, ..State::default() };

        // Start, write file, debounce-save into store, finalize (unmount + cleanup).
        let run_base = dir.join("run");
        let (vols, mounts) = prepare_eu_data_in(&run_base, &values, &store, &euid, 65534).unwrap();
        assert_eq!(mounts.len(), 1);
        let host_dir = vols[0].host_dir.clone();
        fs::write(host_dir.join("state.txt"), b"persisted-v1").unwrap();
        state.active_data.insert(eu_row.clone(), vols);
        // First tick notices dirty; mark dirty_since in the past to trigger periodic save.
        tick_data_saves(&values, &mut state, &store);
        state.active_data.get_mut(&eu_row).unwrap()[0].dirty_since =
            Some(Instant::now() - DATA_SAVE_DEBOUNCE - Duration::from_millis(50));
        tick_data_saves(&values, &mut state, &store);
        // Exceeded budget (tar archive > 1 KiB), so periodic save is refused with fault!
        assert!(state.flash_budget.is_exceeded(&euid));
        assert!(state.eu_faults.get(&eu_row).is_some_and(|f| f.message.contains("budget")));

        // Final save on exit still persists the data to the store.
        finalize_eu_data(&values, &mut state, &store, &eu_row, true);
        assert!(!host_dir.exists());

        // Restart restores persisted-v1.
        let (vols2, _) = prepare_eu_data_in(&run_base, &values, &store, &euid, 65534).unwrap();
        assert_eq!(fs::read(vols2[0].host_dir.join("state.txt")).unwrap(), b"persisted-v1");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_autostart_while_uninstall_is_pending() {
        let mut state = State::default();
        assert!(!is_uninstalling(
            &state,
            "Device.SoftwareModules.DeploymentUnit.1.",
            "Device.SoftwareModules.ExecutionUnit.1."
        ));
        state.pending.push(Pending {
            id: 1,
            started: Time(None),
            deadline: Instant::now() + Duration::from_secs(10),
            action: Action::Uninstall {
                du_row: "Device.SoftwareModules.DeploymentUnit.1.".into(),
                eu_row: "Device.SoftwareModules.ExecutionUnit.1.".into(),
                data_rows: Vec::new(),
                uuid: "u-1".into(),
                version: "1.0".into(),
            },
        });
        assert!(is_uninstalling(
            &state,
            "Device.SoftwareModules.DeploymentUnit.1.",
            "Device.SoftwareModules.ExecutionUnit.9."
        ));
        assert!(is_uninstalling(
            &state,
            "Device.SoftwareModules.DeploymentUnit.9.",
            "Device.SoftwareModules.ExecutionUnit.1."
        ));
        assert!(!is_uninstalling(
            &state,
            "Device.SoftwareModules.DeploymentUnit.2.",
            "Device.SoftwareModules.ExecutionUnit.2."
        ));
    }

    #[test]
    fn update_preserves_omitted_env_roles_and_network_rules() {
        let dir = std::env::temp_dir().join(format!("dot1os-apps-update-preserve-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = AppStore::open(dir.to_str().unwrap()).unwrap();
        let du_row = format!("{DEPLOYMENT_UNITS}1.");
        let eu_row = format!("{EXECUTION_UNITS}1.");
        let values = Values::from([
            (format!("{EXEC_ENVS}1.Alias"), "default".into()),
            (format!("{EXEC_ENVS}1.NetworkRange"), "172.30.0.0/16".into()),
            (format!("{du_row}UUID"), "u-1".into()),
            (format!("{du_row}Alias"), "ui".into()),
            (format!("{du_row}ExecutionEnvRef"), format!("{EXEC_ENVS}1")),
            (format!("{eu_row}EUID"), "u-1".into()),
            (format!("{eu_row}Alias"), "ui".into()),
            (format!("{eu_row}ExecutionEnvRef"), format!("{EXEC_ENVS}1")),
            (format!("{eu_row}RequiredRoles"), "subscriber-ui".into()),
            (format!("{eu_row}EnvVariable.1.Alias"), "env-1".into()),
            (format!("{eu_row}EnvVariable.1.Key"), "UI_USERNAME".into()),
            (format!("{eu_row}EnvVariable.1.Value"), "admin".into()),
            (format!("{CONTROLLERS}2.EndpointID"), "app::u-1".into()),
            (format!("{CONTROLLERS}2.AssignedRole"), "Device.LocalAgent.ControllerTrust.Role.2".into()),
            ("Device.LocalAgent.ControllerTrust.Role.2.Alias".into(), "subscriber-ui".into()),
            ("Device.LocalAgent.ControllerTrust.Role.2.Enable".into(), "true".into()),
            ("Device.IP.Interface.4.LowerLayers".into(), format!("{EXECUTION_UNITS}[EUID==\"u-1\"]")),
            ("Device.IP.Interface.4.IPv4Address.1.IPAddress".into(), "172.30.0.5".into()),
            ("Device.Firewall.Policy.1.Alias".into(), "ui-out-1".into()),
            ("Device.Firewall.Policy.1.SourceInterface".into(), "Device.IP.Interface.4".into()),
            ("Device.NAT.PortMapping.1.Alias".into(), "ui-pm-1".into()),
            ("Device.NAT.PortMapping.1.InternalClient".into(), "172.30.0.6".into()),
        ]);

        // 1. URL-only Update must not delete env vars, policies, or port mappings, or clear roles/limits.
        let url_only = Values::from([("URL".into(), "docker://example.com/ui@sha256:aaa".into())]);
        let cfg_only = PendingUnitCfg::from_inputs(
            &UnitInput::read(&url_only, ""),
            &ResourcesInput::read(&url_only, ""),
            &NetworkInput::read(&url_only, ""),
            Vec::new(),
            &[],
            &[],
            Vec::new(),
            false,
            true,
            UpdateFields::from_given(&url_only),
        );
        let commit_only = UnitCommit {
            uuid: "u-1".into(),
            name: "ui".into(),
            url: "docker://example.com/ui@sha256:aaa".into(),
            version: "aaa".into(),
            cfg: cfg_only,
        };
        let mut usage = BTreeMap::new();
        let ops = build_update_ops(&values, &store, &mut usage, &du_row, &eu_row, &commit_only);
        assert!(ops.iter().all(|op| !matches!(op, Op::Delete { .. })), "unexpected delete: {ops:?}");
        assert!(ops.iter().all(|op| !matches!(op, Op::Set { path, .. } if path.ends_with("AssignedRole") || path.ends_with("RequiredRoles") || path.ends_with("AllocatedMemory") || path.ends_with("AutoStart") || path.ends_with("X_ISPX-CO_Signature"))), "unexpected overwrite: {ops:?}");

        // 2. Explicit EnvVariable replaces only EnvVariable while leaving policies and port mappings intact.
        let env_only = Values::from([
            ("URL".into(), "docker://example.com/ui@sha256:bbb".into()),
            ("EnvVariable.1.Key".into(), "NEW_KEY".into()),
            ("EnvVariable.1.Value".into(), "val".into()),
        ]);
        let env_inputs = EnvVarInput::all(&env_only);
        let cfg_env = PendingUnitCfg::from_inputs(
            &UnitInput::read(&env_only, ""),
            &ResourcesInput::read(&env_only, ""),
            &NetworkInput::read(&env_only, ""),
            Vec::new(),
            &[],
            &env_inputs,
            Vec::new(),
            false,
            true,
            UpdateFields::from_given(&env_only),
        );
        let commit_env = UnitCommit {
            uuid: "u-1".into(),
            name: "ui".into(),
            url: "docker://example.com/ui@sha256:bbb".into(),
            version: "bbb".into(),
            cfg: cfg_env,
        };
        let ops_env = build_update_ops(&values, &store, &mut usage, &du_row, &eu_row, &commit_env);
        assert!(ops_env.contains(&Op::Delete { path: format!("{eu_row}EnvVariable.1.") }));
        assert!(
            ops_env.iter().all(
                |op| !matches!(op, Op::Delete { path } if path.contains("Firewall") || path.contains("PortMapping"))
            )
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

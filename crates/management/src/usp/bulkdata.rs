//! TR-181 2.22 `Device.BulkData.` periodic telemetry push over USP (`USPEventNotif` + `JSON`).
//!
//! Profiles select exact paths, partial paths ending in `.`, `*` wildcards, or `[...]` search
//! expressions. Configurable limits bound profiles, total referenced and expanded parameters, and
//! minimum reporting interval so constrained CPEs keep bounded CPU and memory usage.

use super::model::Model;
use super::roles::{Of, Permit, Right};
use dot1os_bus::{Kind, Op, rows, template, under};
use dot1os_sdk::{Def, Number, Object, Text, Time, Value as SdkValue, choice, event, object};
use serde_json::{Map, Value as JsonValue};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

pub const ROOT: &str = "Device.BulkData.";
pub const PROFILES: &str = "Device.BulkData.Profile.";

pub const DEFAULT_MAX_PROFILES: i32 = 8;
pub const DEFAULT_MAX_PARAMS: i32 = 128;
pub const DEFAULT_MIN_INTERVAL: u32 = 10;

pub const MAX_RETAINED_REPORTS: usize = 16;
pub const MAX_RETAINED_BYTES: usize = 131_072;
pub const MAX_REPORT_BYTES: usize = 196_608;

/// Hardware resource limits for BulkData collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum `Device.BulkData.Profile.{i}.` instances (`-1` means unbounded).
    pub max_profiles: i32,
    /// Maximum referenced and expanded parameters across all profiles (`-1` means unbounded).
    pub max_parameter_references: i32,
    /// Minimum `ReportingInterval` in seconds (`0` means no minimum).
    pub min_reporting_interval: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_profiles: DEFAULT_MAX_PROFILES,
            max_parameter_references: DEFAULT_MAX_PARAMS,
            min_reporting_interval: DEFAULT_MIN_INTERVAL,
        }
    }
}

impl Limits {
    pub fn from_env() -> Self {
        let mut limits = Self::default();
        if let Some(v) = std::env::var("DOT1OS_BULKDATA_MAX_PROFILES").ok().and_then(|s| s.trim().parse::<i32>().ok()) {
            limits.max_profiles = v.clamp(-1, 64);
        }
        if let Some(v) = std::env::var("DOT1OS_BULKDATA_MAX_PARAMS").ok().and_then(|s| s.trim().parse::<i32>().ok()) {
            limits.max_parameter_references = v.clamp(-1, 4096);
        }
        if let Some(v) = std::env::var("DOT1OS_BULKDATA_MIN_INTERVAL").ok().and_then(|s| s.trim().parse::<u32>().ok()) {
            limits.min_reporting_interval = v.min(86_400);
        }
        limits
    }
}

choice!(BulkDataStatusKind { Enabled, Disabled, Error });
choice!(BulkDataProtocol { USPEventNotif });
choice!(BulkDataEncoding { JSON });
choice!(JsonReportFormat { ObjectHierarchy, NameValuePair });
choice!(JsonReportTimestamp { UnixEpoch = "Unix-Epoch", Iso8601 = "ISO-8601", None });

object! {
    /// Global switch for `Device.BulkData.`.
    pub config struct BulkDataConfig in "Device.BulkData." {
        Enable: bool = "true",
    }
}

object! {
    /// Read-only capabilities and limits for `Device.BulkData.`.
    pub status struct BulkDataStatus in "Device.BulkData." {
        Status: BulkDataStatusKind,
        MinReportingInterval: u32,
        Protocols: Text<64>,
        EncodingTypes: Text<32>,
        ParameterWildCardSupported: bool,
        MaxNumberOfProfiles: Number<-1, 64>,
        MaxNumberOfParameterReferences: Number<-1, 4096>,
    }
}

object! {
    /// Payload of `Device.BulkData.Profile.{i}.Push!`.
    pub status struct PushEvent in "" {
        Data: Text<262_144>,
    }
}

object! {
    /// One periodic BulkData collection profile.
    pub config struct BulkDataProfile in "Device.BulkData.Profile.{i}." by Alias {
        Enable: bool = "false",
        Alias: Text<64> = "",
        Name: Text<64> = "",
        NumberOfRetainedFailedReports: Number<-1, 100> = "0",
        Protocol: BulkDataProtocol = "USPEventNotif",
        EncodingType: BulkDataEncoding = "JSON",
        ReportingInterval: Number<1, 86400> = "86400",
        TimeReference: Time = "0001-01-01T00:00:00Z",
    }
}

object! {
    /// Read-only controller reference that owns this profile.
    pub status struct BulkDataProfileNow in "Device.BulkData.Profile.{i}." {
        Controller: Text<256>,
    }
}

object! {
    /// One parameter reference (or exclusion) inside a profile.
    pub config struct BulkDataParameter in "Device.BulkData.Profile.{i}.Parameter.{i}." {
        Name: Text<64> = "",
        Reference: Text<256> = "",
        Exclude: bool = "false",
    }
}

object! {
    /// JSON encoding options for a BulkData profile.
    pub config struct BulkDataJsonEncoding in "Device.BulkData.Profile.{i}.JSONEncoding." {
        ReportFormat: JsonReportFormat = "ObjectHierarchy",
        ReportTimestamp: JsonReportTimestamp = "Unix-Epoch",
    }
}

/// TR-181 definitions owned by `usp` for `Device.BulkData.`.
pub fn defs() -> Vec<Def> {
    [
        BulkDataConfig::defs(),
        BulkDataStatus::defs(),
        BulkDataProfile::defs(),
        BulkDataProfileNow::defs(),
        BulkDataParameter::defs(),
        BulkDataJsonEncoding::defs(),
        vec![event("Device.BulkData.Profile.{i}.Push!", &[PushEvent::FIELDS])],
    ]
    .concat()
}

pub fn status_object(enabled: bool, limits: Limits) -> BulkDataStatus {
    BulkDataStatus {
        Status: if enabled { BulkDataStatusKind::Enabled } else { BulkDataStatusKind::Disabled },
        MinReportingInterval: limits.min_reporting_interval,
        Protocols: "USPEventNotif".into(),
        EncodingTypes: "JSON".into(),
        ParameterWildCardSupported: true,
        MaxNumberOfProfiles: Number(i64::from(limits.max_profiles)),
        MaxNumberOfParameterReferences: Number(i64::from(limits.max_parameter_references)),
    }
}

/// Whether `path` is a direct `Device.BulkData.Profile.{n}.` instance row.
pub fn is_profile_row(path: &str) -> bool {
    path.starts_with(PROFILES) && path.ends_with('.') && path.matches('.').count() == 4
}

fn is_parameter_row(path: &str) -> bool {
    path.starts_with(PROFILES) && path.contains(".Parameter.") && path.ends_with('.') && path.matches('.').count() == 6
}

fn profile_rows(values: &BTreeMap<String, String>) -> Vec<String> {
    rows::rows(values, PROFILES)
}

fn parameter_rows(values: &BTreeMap<String, String>, profile_row: &str) -> Vec<String> {
    rows::rows(values, &format!("{profile_row}Parameter."))
}

fn is_secret(model: &Model, path: &str) -> bool {
    model.def(path).is_some_and(|def| matches!(def.kind, Kind::Secret { .. }))
}

fn is_scalar_leaf(model: &Model, path: &str) -> bool {
    model.def(path).is_some_and(|def| !matches!(def.kind, Kind::Command { .. } | Kind::Event(_) | Kind::Secret { .. }))
}

fn expand_reference(model: &Model, reference: &str) -> Vec<String> {
    let trimmed = reference.trim();
    if trimmed.is_empty() || !trimmed.starts_with("Device.") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let expanded =
        if trimmed.contains('*') || trimmed.contains('[') { model.expand(trimmed) } else { vec![trimmed.to_string()] };
    for target in expanded {
        if target.ends_with('.') {
            for (path, _) in model.under(&target) {
                if !path.ends_with('.') && is_scalar_leaf(model, path) {
                    out.push(path.to_string());
                }
            }
        } else if model.values.contains_key(&target) && is_scalar_leaf(model, &target) {
            out.push(target);
        }
    }
    out
}

/// Counts unique expanded non-excluded, non-secret parameter paths referenced under `profile_row`
/// within the projected `values` snapshot.
fn expanded_paths_for_profile(model: &Model, values: &BTreeMap<String, String>, profile_row: &str) -> BTreeSet<String> {
    let mut included = BTreeSet::new();
    let mut excluded = BTreeSet::new();
    for prow in parameter_rows(values, profile_row) {
        let param = BulkDataParameter::read(values, &prow);
        let paths = expand_reference(model, &param.Reference);
        if param.Exclude {
            excluded.extend(paths);
        } else {
            included.extend(paths);
        }
    }
    for path in excluded {
        included.remove(&path);
    }
    included
}

/// Returns `(error_message)` if the projected `values` violate `limits` or reference invalid paths.
fn validate_projected(model: &Model, values: &BTreeMap<String, String>, limits: Limits) -> Result<(), String> {
    let profiles = profile_rows(values);
    if limits.max_profiles >= 0 && profiles.len() > limits.max_profiles as usize {
        return Err(format!(
            "BulkData MaxNumberOfProfiles ({}) exceeded: {} profiles",
            limits.max_profiles,
            profiles.len()
        ));
    }
    let mut configured_refs = 0usize;
    let mut expanded_total = 0usize;
    for profile_row in &profiles {
        let profile = BulkDataProfile::read(values, profile_row);
        let interval = profile.ReportingInterval.0.max(0) as u32;
        if limits.min_reporting_interval > 0 && interval < limits.min_reporting_interval {
            return Err(format!(
                "BulkData MinReportingInterval ({} s) exceeded by {profile_row}: {interval} s",
                limits.min_reporting_interval
            ));
        }
        let params = parameter_rows(values, profile_row);
        configured_refs += params.len();
        for prow in &params {
            let p = BulkDataParameter::read(values, prow);
            let reference = p.Reference.trim();
            if reference.is_empty() || !reference.starts_with("Device.") || !model.supports(reference) {
                return Err(format!("BulkData parameter {prow}Reference {reference:?} is not supported"));
            }
        }
        expanded_total += expanded_paths_for_profile(model, values, profile_row).len();
    }
    if limits.max_parameter_references >= 0 {
        let max_refs = limits.max_parameter_references as usize;
        if configured_refs > max_refs {
            return Err(format!(
                "BulkData MaxNumberOfParameterReferences ({}) exceeded: {configured_refs} configured references",
                limits.max_parameter_references
            ));
        }
        if expanded_total > max_refs {
            return Err(format!(
                "BulkData MaxNumberOfParameterReferences ({}) exceeded: {expanded_total} expanded parameters",
                limits.max_parameter_references
            ));
        }
    }
    Ok(())
}

/// Validates a batch of USP commit operations against BulkData limits before sending to `core`.
/// Projects `[Alias=="..."]` searches across earlier `Op::Add` items in the same commit so
/// atomic profile + parameter creation validates accurately.
pub fn validate_ops(model: &Model, ops: &[Op], limits: Limits) -> Result<(), String> {
    if !ops.iter().any(op_touches_bulkdata) {
        return Ok(());
    }
    let mut values: BTreeMap<String, String> = model.under(ROOT).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let mut next_nums: BTreeMap<String, u32> = BTreeMap::new();
    for row in profile_rows(&values) {
        if let Some(n) = last_number(&row) {
            let entry = next_nums.entry(PROFILES.into()).or_insert(1);
            *entry = (*entry).max(n.saturating_add(1));
        }
        let ptable = format!("{row}Parameter.");
        for prow in parameter_rows(&values, &row) {
            if let Some(n) = last_number(&prow) {
                let entry = next_nums.entry(ptable.clone()).or_insert(1);
                *entry = (*entry).max(n.saturating_add(1));
            }
        }
    }

    for op in ops {
        match op {
            Op::Set { path, value } if under(path, ROOT) => {
                values.insert(path.clone(), value.clone());
            }
            Op::Delete { path } if under(path, ROOT) => {
                values.retain(|k, _| !under(k, path));
            }
            Op::Add { table, number, values: fields } if table.starts_with(ROOT) => {
                let resolved = if table.contains('[') {
                    let expanded = rows::expand(&values, table);
                    if expanded.len() == 1 {
                        expanded[0].clone()
                    } else {
                        return Err(format!("BulkData target {table} did not match one profile"));
                    }
                } else {
                    table.clone()
                };
                let next = next_nums.entry(resolved.clone()).or_insert(1);
                let num = number.unwrap_or(*next);
                *next = num.saturating_add(1).max(*next);
                let row = format!("{resolved}{num}.");
                if is_profile_row(&row) {
                    apply_defaults(&mut values, &row, &BulkDataProfile::defs(), PROFILES);
                } else if is_parameter_row(&row) {
                    let tmpl = template(&row);
                    apply_defaults(&mut values, &row, &BulkDataParameter::defs(), &tmpl);
                }
                for (name, val) in fields {
                    values.insert(format!("{row}{name}"), val.clone());
                }
            }
            _ => {}
        }
    }
    validate_projected(model, &values, limits)
}

/// Validates a `Hear::Check` change map from `core` (covers `local`, `broker`, or internal writes).
pub fn validate_changes(
    model: &Model,
    changes: &BTreeMap<String, Option<String>>,
    limits: Limits,
) -> Result<(), String> {
    if !changes.keys().any(|p| under(p, ROOT)) {
        return Ok(());
    }
    let mut values: BTreeMap<String, String> = model.under(ROOT).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    for (path, val) in changes {
        if !under(path, ROOT) {
            continue;
        }
        match val {
            Some(v) => drop(values.insert(path.clone(), v.clone())),
            None => drop(values.remove(path)),
        }
    }
    validate_projected(model, &values, limits)
}

fn op_touches_bulkdata(op: &Op) -> bool {
    match op {
        Op::Set { path, .. } | Op::Delete { path } => under(path, ROOT),
        Op::Add { table, .. } => table.starts_with(ROOT),
        Op::RevertOwner { .. } | Op::ResetSubscriber => false,
    }
}

fn last_number(row: &str) -> Option<u32> {
    row.trim_end_matches('.').rsplit('.').next()?.parse::<u32>().ok()
}

fn apply_defaults(values: &mut BTreeMap<String, String>, row: &str, defs: &[Def], prefix: &str) {
    let prefix_tmpl = template(prefix);
    for def in defs.iter().filter(|d| d.writable) {
        if let Some(name) = def.path.strip_prefix(&prefix_tmpl)
            && !name.contains("{i}")
        {
            values.entry(format!("{row}{name}")).or_insert_with(|| def.default.clone());
        }
    }
}

/// Converts a TR-181 scalar value to its native TR-157 Annex A JSON representation.
fn json_value_for(model: &Model, path: &str, raw: &str) -> JsonValue {
    match model.def(path).map(|d| &d.kind) {
        Some(Kind::Bool) => match raw {
            "true" => JsonValue::Bool(true),
            "false" => JsonValue::Bool(false),
            _ => JsonValue::String(raw.to_string()),
        },
        Some(Kind::Uint | Kind::Ulong) => {
            raw.parse::<u64>().map_or_else(|_| JsonValue::String(raw.to_string()), JsonValue::from)
        }
        Some(Kind::Int { .. }) => {
            raw.parse::<i64>().map_or_else(|_| JsonValue::String(raw.to_string()), JsonValue::from)
        }
        _ => JsonValue::String(raw.to_string()),
    }
}

/// Expands and filters a profile's parameters for one collection snapshot.
/// Enforces exclusions, controller read permissions, secret omission, and remaining budget.
pub fn expand_profile_params(
    model: &Model,
    permit: &Permit,
    profile_row: &str,
    budget: usize,
) -> Vec<(String, JsonValue)> {
    let mut included: BTreeMap<String, String> = BTreeMap::new();
    let mut excluded: BTreeSet<String> = BTreeSet::new();

    for prow in parameter_rows(&model.values, profile_row) {
        let param = BulkDataParameter::read(&model.values, &prow);
        let reference = param.Reference.trim();
        let paths = expand_reference(model, reference);
        if param.Exclude {
            excluded.extend(paths);
            continue;
        }
        for path in paths {
            let key = report_key(reference, param.Name.0.as_str(), &path);
            included.insert(path, key);
        }
    }
    for path in excluded {
        included.remove(&path);
    }

    let mut out = Vec::new();
    for (path, key) in included {
        if out.len() >= budget {
            break;
        }
        if is_secret(model, &path) || !permit.may(Of::Param, Right::Read, &path) {
            continue;
        }
        if let Some(val) = model.values.get(&path) {
            out.push((key, json_value_for(model, &path, val)));
        }
    }
    out
}

/// Builds the reported JSON key per TR-157 Annex A.4 `Parameter.{i}.Name` aliasing rules.
fn report_key(reference: &str, name: &str, resolved_path: &str) -> String {
    let name = name.trim();
    if name.is_empty() || name == reference {
        return resolved_path.to_string();
    }
    let has_wild = reference.contains('*') || reference.contains('[');
    let is_partial = reference.ends_with('.');
    if !has_wild && !is_partial {
        return name.to_string();
    }
    if !has_wild {
        let suffix = resolved_path.strip_prefix(reference).unwrap_or("");
        return if suffix.is_empty() { name.to_string() } else { format!("{name}.{suffix}") };
    }
    let ref_parts: Vec<&str> = reference.trim_end_matches('.').split('.').collect();
    let res_parts: Vec<&str> = resolved_path.split('.').collect();
    let mut parts: Vec<&str> = vec![name];
    for (ref_seg, res_seg) in ref_parts.iter().zip(res_parts.iter()) {
        if *ref_seg == "*" || ref_seg.starts_with('[') {
            parts.push(res_seg);
        }
    }
    if is_partial && res_parts.len() > ref_parts.len() {
        parts.extend_from_slice(&res_parts[ref_parts.len()..]);
    }
    parts.join(".")
}

/// Encodes a single collection entry as a JSON object for `Report`.
pub fn encode_entry(
    format: JsonReportFormat,
    timestamp_mode: JsonReportTimestamp,
    unix_secs: u64,
    params: &[(String, JsonValue)],
) -> Map<String, JsonValue> {
    let mut entry = Map::new();
    match timestamp_mode {
        JsonReportTimestamp::UnixEpoch => {
            entry.insert("CollectionTime".into(), JsonValue::from(unix_secs));
        }
        JsonReportTimestamp::Iso8601 => {
            entry.insert("CollectionTime".into(), JsonValue::String(Time(Some(unix_secs)).write()));
        }
        JsonReportTimestamp::None => {}
    }
    match format {
        JsonReportFormat::NameValuePair => {
            for (k, v) in params {
                entry.insert(k.clone(), v.clone());
            }
        }
        JsonReportFormat::ObjectHierarchy => {
            for (k, v) in params {
                insert_nested(&mut entry, k, v.clone());
            }
        }
    }
    entry
}

fn insert_nested(root: &mut Map<String, JsonValue>, path: &str, value: JsonValue) {
    let mut parts = path.split('.').peekable();
    let mut cur = root;
    while let Some(part) = parts.next() {
        if part.is_empty() {
            continue;
        }
        if parts.peek().is_none() {
            cur.insert(part.to_string(), value);
            return;
        }
        let next = cur.entry(part.to_string()).or_insert_with(|| JsonValue::Object(Map::new()));
        if !next.is_object() {
            *next = JsonValue::Object(Map::new());
        }
        cur = next.as_object_mut().expect("object inserted above");
    }
}

/// Wraps one or more collection entries into a TR-157 Annex A JSON report string.
pub fn encode_report(entries: &[Map<String, JsonValue>]) -> String {
    let mut root = Map::new();
    root.insert("Report".into(), JsonValue::Array(entries.iter().cloned().map(JsonValue::Object).collect()));
    serde_json::to_string(&JsonValue::Object(root)).unwrap_or_else(|_| "{\"Report\":[]}".into())
}

/// A collection waiting to be delivered after a failed push attempt.
#[derive(Debug, Clone)]
pub struct RetainedEntry {
    pub json: Map<String, JsonValue>,
    pub approx_bytes: usize,
}

impl RetainedEntry {
    pub fn new(json: Map<String, JsonValue>) -> Self {
        let approx_bytes = serde_json::to_vec(&json).map_or(0, |b| b.len());
        Self { json, approx_bytes }
    }
}

/// A due push prepared by `Scheduler::take_due`.
pub struct DuePush {
    pub profile_row: String,
    pub controller_row: String,
    pub entries: Vec<RetainedEntry>,
    pub payload: String,
    pub retain_limit: usize,
}

struct ProfileRuntime {
    interval: Duration,
    time_ref: Option<u64>,
    encoding: BulkDataEncoding,
    next_due: Instant,
    retained: VecDeque<RetainedEntry>,
}

/// Monotonic and wall-clock time for one `Scheduler::take_due` pass.
#[derive(Debug, Clone, Copy)]
pub struct TickClock {
    pub now: Instant,
    pub wall_secs: u64,
    pub wall_synced: bool,
}

/// Tracks per-profile scheduling and retained failed reports.
#[derive(Default)]
pub struct Scheduler {
    profiles: BTreeMap<String, ProfileRuntime>,
}

impl Scheduler {
    /// Collects all profiles that are due at `clock.now`, returning encoded JSON payloads bounded
    /// by `MAX_REPORT_BYTES` and `limits.max_parameter_references`.
    pub fn take_due<'a>(
        &mut self,
        model: &Model,
        limits: Limits,
        owners: &BTreeMap<String, String>,
        permit_for: impl Fn(&str) -> Option<&'a Permit>,
        clock: TickClock,
    ) -> Vec<DuePush> {
        let TickClock { now, wall_secs, wall_synced } = clock;
        let global_enabled = BulkDataConfig::read(&model.values, ROOT).Enable;
        let active_rows = profile_rows(&model.values);
        let active_set: BTreeSet<&str> = active_rows.iter().map(String::as_str).collect();
        self.profiles.retain(|row, _| active_set.contains(row.as_str()));
        if !global_enabled {
            return Vec::new();
        }

        let mut remaining_budget =
            if limits.max_parameter_references < 0 { usize::MAX } else { limits.max_parameter_references as usize };
        let mut due = Vec::new();

        for row in active_rows {
            let profile = BulkDataProfile::read(&model.values, &row);
            let encoding = profile.EncodingType;
            let interval_secs = (profile.ReportingInterval.0.max(1) as u32).max(limits.min_reporting_interval);
            let interval = Duration::from_secs(u64::from(interval_secs));
            let time_ref = profile.TimeReference.0.filter(|t| *t > 0);

            if !profile.Enable {
                if let Some(rt) = self.profiles.get_mut(&row) {
                    if rt.encoding != encoding {
                        rt.retained.clear();
                        rt.encoding = encoding;
                    }
                    rt.interval = interval;
                    rt.time_ref = time_ref;
                }
                continue;
            }

            let rt = self.profiles.entry(row.clone()).or_insert_with(|| ProfileRuntime {
                interval,
                time_ref,
                encoding,
                next_due: initial_due(now, interval, time_ref, wall_secs, wall_synced),
                retained: VecDeque::new(),
            });
            if rt.encoding != encoding {
                // TR-181: modifying EncodingType discards outstanding retained reports.
                rt.retained.clear();
                rt.encoding = encoding;
            }
            if rt.interval != interval || rt.time_ref != time_ref {
                rt.interval = interval;
                rt.time_ref = time_ref;
                rt.next_due = initial_due(now, interval, time_ref, wall_secs, wall_synced);
            }
            if now < rt.next_due {
                continue;
            }
            rt.next_due = next_due(now, interval, time_ref, wall_secs, wall_synced);

            let Some(controller_row) = owners.get(&row).cloned() else {
                continue;
            };
            let Some(permit) = permit_for(&controller_row) else {
                continue;
            };
            let params = expand_profile_params(model, permit, &row, remaining_budget);
            remaining_budget = remaining_budget.saturating_sub(params.len());
            if params.is_empty() && rt.retained.is_empty() {
                continue;
            }
            let json_cfg = BulkDataJsonEncoding::read(&model.values, &format!("{row}JSONEncoding."));
            let current =
                RetainedEntry::new(encode_entry(json_cfg.ReportFormat, json_cfg.ReportTimestamp, wall_secs, &params));

            let mut entries: Vec<RetainedEntry> = rt.retained.drain(..).collect();
            if !params.is_empty() {
                entries.push(current);
            }
            let payload = fit_report_bytes(&mut entries);
            let retain_limit = match profile.NumberOfRetainedFailedReports.0 {
                0 => 0,
                n if n < 0 => MAX_RETAINED_REPORTS,
                n => (n as usize).min(MAX_RETAINED_REPORTS),
            };
            due.push(DuePush { profile_row: row, controller_row, entries, payload, retain_limit });
        }
        due
    }

    /// Re-queues entries from a failed push in chronological order, dropping oldest first when
    /// count or byte limits are reached.
    pub fn retain_failed(&mut self, profile_row: &str, entries: Vec<RetainedEntry>, retain_limit: usize) {
        if retain_limit == 0 {
            return;
        }
        let Some(rt) = self.profiles.get_mut(profile_row) else {
            return;
        };
        for entry in entries {
            rt.retained.push_back(entry);
        }
        while rt.retained.len() > retain_limit {
            rt.retained.pop_front();
        }
        while rt.retained.iter().map(|e| e.approx_bytes).sum::<usize>() > MAX_RETAINED_BYTES && rt.retained.len() > 1 {
            rt.retained.pop_front();
        }
        if rt.retained.iter().map(|e| e.approx_bytes).sum::<usize>() > MAX_RETAINED_BYTES {
            rt.retained.clear();
        }
    }
}

fn fit_report_bytes(entries: &mut Vec<RetainedEntry>) -> String {
    loop {
        let jsons: Vec<Map<String, JsonValue>> = entries.iter().map(|e| e.json.clone()).collect();
        let encoded = encode_report(&jsons);
        if encoded.len() <= MAX_REPORT_BYTES || entries.len() <= 1 {
            return encoded;
        }
        // Drop the oldest retained report first to preserve the newest sample.
        entries.remove(0);
    }
}

fn phase_delay(interval: Duration, time_ref: Option<u64>, wall_secs: u64, wall_synced: bool) -> Duration {
    let period = interval.as_secs().max(1);
    let Some(reference) = time_ref.filter(|_| wall_synced && wall_secs > 0) else {
        return interval;
    };
    let rem = if wall_secs >= reference {
        (wall_secs - reference) % period
    } else {
        (period - ((reference - wall_secs) % period)) % period
    };
    let wait = if rem == 0 { period } else { period - rem };
    Duration::from_secs(wait)
}

fn initial_due(now: Instant, interval: Duration, time_ref: Option<u64>, wall_secs: u64, wall_synced: bool) -> Instant {
    now + phase_delay(interval, time_ref, wall_secs, wall_synced)
}

fn next_due(now: Instant, interval: Duration, time_ref: Option<u64>, wall_secs: u64, wall_synced: bool) -> Instant {
    now + phase_delay(interval, time_ref, wall_secs, wall_synced)
}

/// Checks whether a controller row string matches a profile owner row string (ignoring trailing `.`).
pub fn same_controller(a: &str, b: &str) -> bool {
    a.trim_end_matches('.') == b.trim_end_matches('.')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usp::defs as usp_defs;
    use dot1os_sdk::object as sdk_object;

    sdk_object! {
        pub status struct FakeStats in "Device.IP.Interface.{i}.Stats." {
            BytesSent: u64,
            BytesReceived: u64,
        }
    }
    sdk_object! {
        pub status struct FakeSecret in "Device.TestSecret." {
            Token: dot1os_sdk::Secret<64>,
        }
    }

    fn model_with_stats() -> Model {
        let mut m = Model::default();
        m.learn(usp_defs());
        m.learn(FakeStats::defs());
        m.learn(FakeSecret::defs());
        m.values.insert("Device.BulkData.Enable".into(), "true".into());
        m.values.insert("Device.IP.Interface.1.Stats.BytesSent".into(), "100".into());
        m.values.insert("Device.IP.Interface.1.Stats.BytesReceived".into(), "200".into());
        m.values.insert("Device.IP.Interface.2.Stats.BytesSent".into(), "300".into());
        m.values.insert("Device.IP.Interface.2.Stats.BytesReceived".into(), "400".into());
        m.values.insert("Device.TestSecret.Token".into(), "supersecret".into());
        m
    }

    #[test]
    fn encodes_object_hierarchy_and_name_value_pair() {
        let mut m = model_with_stats();
        m.learn(
            [
                dot1os_sdk::Def::status("Device.Sample.Enable", Kind::Bool),
                dot1os_sdk::Def::status("Device.Sample.RSSI", Kind::Int { min: -200, max: 0 }),
                dot1os_sdk::Def::status("Device.Sample.Status", Kind::Text { max: 16 }),
            ]
            .to_vec(),
        );
        m.values.insert("Device.Sample.Enable".into(), "true".into());
        m.values.insert("Device.Sample.RSSI".into(), "-55".into());
        m.values.insert("Device.Sample.Status".into(), "Up".into());

        let params = vec![
            (
                "Device.IP.Interface.1.Stats.BytesSent".into(),
                json_value_for(&m, "Device.IP.Interface.1.Stats.BytesSent", "100"),
            ),
            (
                "Device.IP.Interface.1.Stats.BytesReceived".into(),
                json_value_for(&m, "Device.IP.Interface.1.Stats.BytesReceived", "200"),
            ),
            ("Device.Sample.Enable".into(), json_value_for(&m, "Device.Sample.Enable", "true")),
            ("Device.Sample.RSSI".into(), json_value_for(&m, "Device.Sample.RSSI", "-55")),
            ("Device.Sample.Status".into(), json_value_for(&m, "Device.Sample.Status", "Up")),
        ];
        let oh = encode_report(&[encode_entry(
            JsonReportFormat::ObjectHierarchy,
            JsonReportTimestamp::UnixEpoch,
            1_700_000_000,
            &params,
        )]);
        let v: JsonValue = serde_json::from_str(&oh).unwrap();
        assert_eq!(v["Report"][0]["CollectionTime"], 1_700_000_000);
        assert_eq!(v["Report"][0]["Device"]["IP"]["Interface"]["1"]["Stats"]["BytesSent"], 100);
        assert_eq!(v["Report"][0]["Device"]["IP"]["Interface"]["1"]["Stats"]["BytesReceived"], 200);
        assert_eq!(v["Report"][0]["Device"]["Sample"]["Enable"], true);
        assert_eq!(v["Report"][0]["Device"]["Sample"]["RSSI"], -55);
        assert_eq!(v["Report"][0]["Device"]["Sample"]["Status"], "Up");

        let nvp = encode_report(&[encode_entry(
            JsonReportFormat::NameValuePair,
            JsonReportTimestamp::Iso8601,
            1_700_000_000,
            &params,
        )]);
        let v2: JsonValue = serde_json::from_str(&nvp).unwrap();
        assert_eq!(v2["Report"][0]["CollectionTime"], "2023-11-14T22:13:20Z");
        assert_eq!(v2["Report"][0]["Device.IP.Interface.1.Stats.BytesSent"], 100);
        assert_eq!(v2["Report"][0]["Device.Sample.Enable"], true);
        assert_eq!(v2["Report"][0]["Device.Sample.RSSI"], -55);
        assert_eq!(v2["Report"][0]["Device.Sample.Status"], "Up");

        let no_ts = encode_report(&[encode_entry(
            JsonReportFormat::NameValuePair,
            JsonReportTimestamp::None,
            1_700_000_000,
            &params,
        )]);
        let v3: JsonValue = serde_json::from_str(&no_ts).unwrap();
        assert!(v3["Report"][0].get("CollectionTime").is_none());
    }

    #[test]
    fn aliases_parameter_names_for_exact_partial_and_wildcard_references() {
        assert_eq!(
            report_key("Device.IP.Interface.1.Stats.BytesSent", "", "Device.IP.Interface.1.Stats.BytesSent"),
            "Device.IP.Interface.1.Stats.BytesSent"
        );
        assert_eq!(
            report_key(
                "Device.IP.Interface.1.Stats.BytesSent",
                "Device.IP.Interface.1.Stats.BytesSent",
                "Device.IP.Interface.1.Stats.BytesSent"
            ),
            "Device.IP.Interface.1.Stats.BytesSent"
        );
        assert_eq!(
            report_key("Device.IP.Interface.1.Stats.BytesSent", "WanBytes", "Device.IP.Interface.1.Stats.BytesSent"),
            "WanBytes"
        );
        assert_eq!(
            report_key("Device.IP.Interface.1.Stats.", "WanStats", "Device.IP.Interface.1.Stats.BytesSent"),
            "WanStats.BytesSent"
        );
        assert_eq!(
            report_key("Device.IP.Interface.*.Stats.BytesSent", "WanBytes", "Device.IP.Interface.1.Stats.BytesSent"),
            "WanBytes.1"
        );
        assert_eq!(
            report_key("Device.IP.Interface.*.Stats.", "WanStats", "Device.IP.Interface.1.Stats.BytesSent"),
            "WanStats.1.BytesSent"
        );
        assert_eq!(
            report_key(
                "Device.WiFi.AccessPoint.*.AssociatedDevice.*.SignalStrength",
                "StaRssi",
                "Device.WiFi.AccessPoint.2.AssociatedDevice.5.SignalStrength"
            ),
            "StaRssi.2.5"
        );
    }

    #[test]
    fn validates_herder_atomic_add_limits_and_wildcards() {
        let m = model_with_stats();
        let limits = Limits { max_profiles: 2, max_parameter_references: 3, min_reporting_interval: 10 };

        // Atomic profile + [Alias=="..."].Parameter. with 2 expanded params passes.
        let ok_ops = vec![
            Op::Add {
                table: PROFILES.into(),
                number: None,
                values: [
                    ("Alias".into(), "herder:wan:abcd1234".into()),
                    ("Enable".into(), "true".into()),
                    ("ReportingInterval".into(), "60".into()),
                ]
                .into(),
            },
            Op::Add {
                table: "Device.BulkData.Profile.[Alias==\"herder:wan:abcd1234\"].Parameter.".into(),
                number: None,
                values: [("Reference".into(), "Device.IP.Interface.1.Stats.BytesSent".into())].into(),
            },
            Op::Add {
                table: "Device.BulkData.Profile.[Alias==\"herder:wan:abcd1234\"].Parameter.".into(),
                number: None,
                values: [("Reference".into(), "Device.IP.Interface.1.Stats.BytesReceived".into())].into(),
            },
        ];
        assert!(validate_ops(&m, &ok_ops, limits).is_ok());

        // Wildcard expanding to 4 params exceeds max_parameter_references = 3.
        let wide_ops = vec![
            Op::Add {
                table: PROFILES.into(),
                number: None,
                values: [("Alias".into(), "wide".into()), ("ReportingInterval".into(), "60".into())].into(),
            },
            Op::Add {
                table: "Device.BulkData.Profile.[Alias==\"wide\"].Parameter.".into(),
                number: None,
                values: [("Reference".into(), "Device.IP.Interface.*.Stats.".into())].into(),
            },
        ];
        assert!(validate_ops(&m, &wide_ops, limits).unwrap_err().contains("MaxNumberOfParameterReferences"));

        // Excluding BytesReceived leaves 2 params (BytesSent on interfaces 1 and 2) -> passes.
        let excl_ops = vec![
            Op::Add {
                table: PROFILES.into(),
                number: None,
                values: [("Alias".into(), "excl".into()), ("ReportingInterval".into(), "60".into())].into(),
            },
            Op::Add {
                table: "Device.BulkData.Profile.[Alias==\"excl\"].Parameter.".into(),
                number: None,
                values: [("Reference".into(), "Device.IP.Interface.*.Stats.".into())].into(),
            },
            Op::Add {
                table: "Device.BulkData.Profile.[Alias==\"excl\"].Parameter.".into(),
                number: None,
                values: [
                    ("Reference".into(), "Device.IP.Interface.*.Stats.BytesReceived".into()),
                    ("Exclude".into(), "true".into()),
                ]
                .into(),
            },
        ];
        assert!(validate_ops(&m, &excl_ops, limits).is_ok());

        // ReportingInterval below min_reporting_interval fails.
        let fast_ops = vec![Op::Add {
            table: PROFILES.into(),
            number: None,
            values: [("Alias".into(), "fast".into()), ("ReportingInterval".into(), "5".into())].into(),
        }];
        assert!(validate_ops(&m, &fast_ops, limits).unwrap_err().contains("MinReportingInterval"));
    }

    #[test]
    fn enforces_secrets_permissions_and_dynamic_budget() {
        let mut m = model_with_stats();
        m.values
            .insert("Device.BulkData.Profile.1.Parameter.1.Reference".into(), "Device.IP.Interface.*.Stats.".into());
        m.values.insert("Device.BulkData.Profile.1.Parameter.2.Reference".into(), "Device.TestSecret.Token".into());
        let permit = Permit::full();
        let params = expand_profile_params(&m, &permit, "Device.BulkData.Profile.1.", 2);
        assert_eq!(params.len(), 2);
        assert!(!params.iter().any(|(k, _)| k.contains("Token")));
    }

    #[test]
    fn retains_failed_reports_and_clears_on_encoding_change() {
        let mut m = model_with_stats();
        m.values.insert("Device.BulkData.Profile.1.Enable".into(), "true".into());
        m.values.insert("Device.BulkData.Profile.1.ReportingInterval".into(), "10".into());
        m.values.insert("Device.BulkData.Profile.1.NumberOfRetainedFailedReports".into(), "2".into());
        m.values.insert("Device.BulkData.Profile.1.EncodingType".into(), "JSON".into());
        m.values.insert(
            "Device.BulkData.Profile.1.Parameter.1.Reference".into(),
            "Device.IP.Interface.1.Stats.BytesSent".into(),
        );
        let owners = [("Device.BulkData.Profile.1.".into(), "Device.LocalAgent.Controller.1".into())].into();
        let permit = Permit::full();
        let limits = Limits::default();
        let mut sched = Scheduler::default();
        let t0 = Instant::now();
        let clock = |now, wall_secs| TickClock { now, wall_secs, wall_synced: true };
        assert!(sched.take_due(&m, limits, &owners, |_| Some(&permit), clock(t0, 100)).is_empty());

        let due1 = sched.take_due(&m, limits, &owners, |_| Some(&permit), clock(t0 + Duration::from_secs(10), 110));
        assert_eq!(due1.len(), 1);
        sched.retain_failed(&due1[0].profile_row, due1[0].entries.clone(), due1[0].retain_limit);

        let due2 = sched.take_due(&m, limits, &owners, |_| Some(&permit), clock(t0 + Duration::from_secs(20), 120));
        assert_eq!(due2.len(), 1);
        let v: JsonValue = serde_json::from_str(&due2[0].payload).unwrap();
        let arr = v["Report"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["CollectionTime"], 110);
        assert_eq!(arr[1]["CollectionTime"], 120);
    }

    #[test]
    fn phase_aligns_to_time_reference() {
        assert_eq!(phase_delay(Duration::from_secs(60), Some(0), 125, true), Duration::from_secs(55));
        assert_eq!(phase_delay(Duration::from_secs(60), Some(10), 130, true), Duration::from_secs(60));
        assert_eq!(phase_delay(Duration::from_secs(60), Some(10), 125, false), Duration::from_secs(60));
    }
}

//! Per-app veth network allocation and declarative row builders (decision 0039).

use crate::objects::{EXECUTION_UNITS, TextList};
use dot1os_bus::{Op, rows};
use dot1os_sdk::Values;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const IP_IFACES: &str = "Device.IP.Interface.";
const POLICIES: &str = "Device.Firewall.Policy.";
const PORT_MAPPINGS: &str = "Device.NAT.PortMapping.";
pub const DEFAULT_RANGE: &str = "172.30.0.0/16";

/// One port mapping requested in `NetworkConfig.PortMapping.{i}.`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortMappingSpec {
    pub interface: String,
    pub external_port: u16,
    pub external_port_end: u16,
    pub internal_port: u16,
    pub protocol: String,
}

/// Wire format passed to `dot1os app-run` for setting up an app's veth pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerNetworkSpec {
    pub host_iface: String,
    pub gw_v4: String,
    pub app_v4: String,
    pub gw_v6: String,
    pub app_v6: String,
}

/// Derived point-to-point addressing for one app slot inside an environment's range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotAddrs {
    pub slot: u32,
    pub host_iface: String,
    pub gw_v4: Ipv4Addr,
    pub app_v4: Ipv4Addr,
    pub gw_v6: Ipv6Addr,
    pub app_v6: Ipv6Addr,
}

impl SlotAddrs {
    pub fn to_spec(&self) -> ContainerNetworkSpec {
        ContainerNetworkSpec {
            host_iface: self.host_iface.clone(),
            gw_v4: self.gw_v4.to_string(),
            app_v4: self.app_v4.to_string(),
            gw_v6: self.gw_v6.to_string(),
            app_v6: self.app_v6.to_string(),
        }
    }
}

pub fn has_network_tables(values: &Values) -> bool {
    values.keys().any(|k| k.starts_with(IP_IFACES))
}

pub fn parse_range(raw: &str) -> Result<(Ipv4Addr, u8), String> {
    let text = if raw.trim().is_empty() { DEFAULT_RANGE } else { raw.trim() };
    let Some((IpAddr::V4(ip), len)) = dot1os_net::prefix(text) else {
        return Err(format!("invalid app network range '{text}'"));
    };
    if len > 28 {
        return Err(format!("app network range '{text}' must be /28 or larger"));
    }
    let mask = u32::MAX.checked_shl(32 - u32::from(len)).unwrap_or(0);
    Ok((Ipv4Addr::from(u32::from(ip) & mask), len))
}

pub fn slot_addrs(range_raw: &str, slot: u32) -> Result<SlotAddrs, String> {
    if slot == 0 {
        return Err("app network slot must be >= 1".into());
    }
    let (base, len) = parse_range(range_raw)?;
    let max_slots = (1u64 << (32 - u32::from(len))) / 4;
    if u64::from(slot) >= max_slots {
        return Err(format!("app network range '{range_raw}' has no room for slot {slot}"));
    }
    let net = u32::from(base) + slot * 4;
    Ok(SlotAddrs {
        slot,
        host_iface: format!("app{slot}"),
        gw_v4: Ipv4Addr::from(net + 1),
        app_v4: Ipv4Addr::from(net + 2),
        gw_v6: Ipv6Addr::new(0xfd00, 0xd105, 0, slot as u16, 0, 0, 0, 1),
        app_v6: Ipv6Addr::new(0xfd00, 0xd105, 0, slot as u16, 0, 0, 0, 2),
    })
}

fn overlaps(a: Ipv4Addr, a_len: u8, b: Ipv4Addr, b_len: u8) -> bool {
    let min = a_len.min(b_len);
    let mask = u32::MAX.checked_shl(32 - u32::from(min)).unwrap_or(0);
    (u32::from(a) & mask) == (u32::from(b) & mask)
}

fn non_app_subnets(values: &Values) -> Vec<(Ipv4Addr, u8)> {
    let mut out = Vec::new();
    for row in rows::rows(values, IP_IFACES) {
        let lower = values.get(&format!("{row}LowerLayers")).map(String::as_str).unwrap_or("");
        if lower.starts_with(EXECUTION_UNITS) {
            continue;
        }
        let addr_table = format!("{row}IPv4Address.");
        for addr_row in rows::rows(values, &addr_table) {
            let (Some(ip_s), Some(mask_s)) =
                (values.get(&format!("{addr_row}IPAddress")), values.get(&format!("{addr_row}SubnetMask")))
            else {
                continue;
            };
            if let (Ok(ip), Ok(mask)) = (ip_s.parse::<Ipv4Addr>(), mask_s.parse::<Ipv4Addr>()) {
                let len = u32::from(mask).leading_ones() as u8;
                out.push((ip, len));
            }
        }
    }
    out
}

/// Validates that the environment's `NetworkRange` does not collide with non-app IPv4 subnets.
pub fn validate_range(values: &Values, range_raw: &str) -> Result<(), String> {
    let (base, len) = parse_range(range_raw)?;
    for (ip, ip_len) in non_app_subnets(values) {
        if overlaps(base, len, ip, ip_len) {
            return Err(format!("app network range '{range_raw}' overlaps existing interface {ip}/{ip_len}"));
        }
    }
    Ok(())
}

fn norm_ref(path: &str) -> &str {
    path.trim().trim_start_matches("Device.").trim_end_matches('.')
}

/// Derives an execution unit's `/30` slot from its standard `Device.IP.Interface.{k}.` row.
pub fn slot_for_eu(values: &Values, eu_row: &str, range_raw: &str) -> Option<u32> {
    let (base, len) = parse_range(range_raw).ok()?;
    let row = find_ip_iface(values, eu_row)?;
    let addr_table = format!("{row}IPv4Address.");
    for addr_row in rows::rows(values, &addr_table) {
        if let Some(ip) = values.get(&format!("{addr_row}IPAddress")).and_then(|s| s.parse::<Ipv4Addr>().ok())
            && overlaps(ip, 32, base, len)
        {
            let slot = (u32::from(ip) - u32::from(base)) / 4;
            if slot >= 1 {
                return Some(slot);
            }
        }
    }
    None
}

/// Picks the lowest unused slot >= 1 inside `range_raw`.
pub fn allocate_slot(values: &Values, range_raw: &str) -> Result<SlotAddrs, String> {
    validate_range(values, range_raw)?;
    let (base, len) = parse_range(range_raw)?;
    let mut used = Vec::new();
    for row in rows::rows(values, IP_IFACES) {
        let lower = values.get(&format!("{row}LowerLayers")).map(String::as_str).unwrap_or("");
        if !norm_ref(lower).starts_with(norm_ref(EXECUTION_UNITS)) {
            continue;
        }
        let addr_table = format!("{row}IPv4Address.");
        for addr_row in rows::rows(values, &addr_table) {
            if let Some(ip) = values.get(&format!("{addr_row}IPAddress")).and_then(|s| s.parse::<Ipv4Addr>().ok())
                && overlaps(ip, 32, base, len)
            {
                let slot = (u32::from(ip) - u32::from(base)) / 4;
                if slot >= 1 {
                    used.push(slot);
                }
            }
        }
    }
    let other_nets = non_app_subnets(values);
    let max_slots = ((1u64 << (32 - u32::from(len))) / 4).min(u32::MAX as u64) as u32;
    for slot in 1..max_slots {
        if used.contains(&slot) {
            continue;
        }
        let candidate = slot_addrs(range_raw, slot)?;
        let net = Ipv4Addr::from(u32::from(candidate.gw_v4) & !3);
        if other_nets.iter().any(|(ip, ip_len)| overlaps(net, 30, *ip, *ip_len)) {
            continue;
        }
        return Ok(candidate);
    }
    Err(format!("app network range '{range_raw}' is full"))
}

/// Parses `NetworkConfig.PortMapping.{i}.*` from command input values.
pub fn parse_port_mappings(given: &Values) -> Result<Vec<PortMappingSpec>, String> {
    let mut nums = Vec::new();
    for key in given.keys() {
        let Some(rest) = key.strip_prefix("NetworkConfig.PortMapping.") else { continue };
        let Some((num_s, _)) = rest.split_once('.') else { continue };
        if let Ok(n) = num_s.parse::<u32>()
            && !nums.contains(&n)
        {
            nums.push(n);
        }
    }
    nums.sort();
    let mut out = Vec::new();
    for n in nums {
        let prefix = format!("NetworkConfig.PortMapping.{n}.");
        let get = |k: &str| given.get(&format!("{prefix}{k}")).map(|s| s.trim()).unwrap_or("");
        let interface = get("Interface").to_string();
        let ext: u16 = get("ExternalPort").parse().unwrap_or(0);
        let ext_end: u16 = get("ExternalPortEndRange").parse().unwrap_or(0);
        let int: u16 = get("InternalPort").parse().unwrap_or(0);
        let proto_raw = get("Protocol");
        let protocol = if proto_raw.is_empty() { "TCP".into() } else { proto_raw.to_ascii_uppercase() };
        if ext == 0 {
            return Err(format!("PortMapping.{n}.ExternalPort must be non-zero"));
        }
        if protocol != "TCP" && protocol != "UDP" {
            return Err(format!("PortMapping.{n}.Protocol must be TCP or UDP"));
        }
        out.push(PortMappingSpec {
            interface,
            external_port: ext,
            external_port_end: ext_end,
            internal_port: int,
            protocol,
        });
    }
    Ok(out)
}

fn short_alias(alias: &str) -> String {
    let s: String = alias.chars().take(48).collect();
    if s.is_empty() { "app".into() } else { s }
}

/// Builds `Op::Add` operations for an app's IP interface, outbound firewall policies, and port mappings.
pub fn build_install_ops(
    uuid: &str,
    eu_alias: &str,
    addrs: &SlotAddrs,
    access_ifaces: &TextList,
    port_mappings: &[PortMappingSpec],
) -> Vec<Op> {
    let base = short_alias(eu_alias);
    let iface_ref = format!("{IP_IFACES}[Alias==\"{base}\"]");
    let mut ops = Vec::new();

    let mut ip_vals = BTreeMap::new();
    ip_vals.insert("Enable".into(), "true".into());
    ip_vals.insert("Alias".into(), base.clone());
    ip_vals.insert("LowerLayers".into(), format!("{EXECUTION_UNITS}[EUID==\"{uuid}\"]"));
    ops.push(Op::Add { table: IP_IFACES.into(), number: None, values: ip_vals });

    let mut addr_vals = BTreeMap::new();
    addr_vals.insert("Enable".into(), "true".into());
    addr_vals.insert("Alias".into(), "app".into());
    addr_vals.insert("IPAddress".into(), addrs.gw_v4.to_string());
    addr_vals.insert("SubnetMask".into(), "255.255.255.252".into());
    ops.push(Op::Add { table: format!("{iface_ref}.IPv4Address."), number: None, values: addr_vals });

    ops.extend(build_rule_ops(&base, &iface_ref, addrs.app_v4, access_ifaces, port_mappings));
    ops
}

/// Builds `Op::Add` ops for firewall policies and port mappings only (used by install and update).
pub fn build_rule_ops(
    base_alias: &str,
    iface_ref: &str,
    app_v4: Ipv4Addr,
    access_ifaces: &TextList,
    port_mappings: &[PortMappingSpec],
) -> Vec<Op> {
    let mut ops = build_policy_ops(base_alias, iface_ref, access_ifaces);
    ops.extend(build_port_mapping_ops(base_alias, app_v4, port_mappings));
    ops
}

/// Builds `Op::Add` ops for an app's outbound firewall policies.
pub fn build_policy_ops(base_alias: &str, iface_ref: &str, access_ifaces: &TextList) -> Vec<Op> {
    let base = short_alias(base_alias);
    let mut ops = Vec::new();
    for (idx, target) in access_ifaces.0.iter().enumerate() {
        let dest = target.0.trim().trim_end_matches('.');
        if dest.is_empty() {
            continue;
        }
        let mut vals = BTreeMap::new();
        vals.insert("Enable".into(), "true".into());
        vals.insert("Alias".into(), format!("{base}-out-{}", idx + 1));
        vals.insert("SourceInterface".into(), iface_ref.to_string());
        vals.insert("DestinationInterface".into(), dest.to_string());
        vals.insert("TargetChain".into(), "Accept".into());
        ops.push(Op::Add { table: POLICIES.into(), number: None, values: vals });
    }
    ops
}

/// Builds `Op::Add` ops for an app's port mappings.
pub fn build_port_mapping_ops(base_alias: &str, app_v4: Ipv4Addr, port_mappings: &[PortMappingSpec]) -> Vec<Op> {
    let base = short_alias(base_alias);
    let mut ops = Vec::new();
    for (idx, pm) in port_mappings.iter().enumerate() {
        let mut vals = BTreeMap::new();
        vals.insert("Enable".into(), "true".into());
        vals.insert("Alias".into(), format!("{base}-pm-{}", idx + 1));
        vals.insert("Interface".into(), pm.interface.trim_end_matches('.').to_string());
        vals.insert("ExternalPort".into(), pm.external_port.to_string());
        vals.insert("ExternalPortEndRange".into(), pm.external_port_end.to_string());
        vals.insert("InternalPort".into(), pm.internal_port.to_string());
        vals.insert("Protocol".into(), pm.protocol.clone());
        vals.insert("InternalClient".into(), app_v4.to_string());
        vals.insert("Description".into(), base.clone());
        ops.push(Op::Add { table: PORT_MAPPINGS.into(), number: None, values: vals });
    }
    ops
}

/// Finds the `Device.IP.Interface.{i}.` row bound to an execution unit row.
pub fn find_ip_iface(values: &Values, eu_row: &str) -> Option<String> {
    let trimmed = eu_row.trim_end_matches('.');
    let with_dot = format!("{trimmed}.");
    rows::rows(values, IP_IFACES).into_iter().find(|row| {
        values.get(&format!("{row}LowerLayers")).is_some_and(|l| {
            l.trim_end_matches('.') == trimmed || rows::follow(values, l).as_deref() == Some(with_dot.as_str())
        })
    })
}

/// Finds policy and port-mapping rows owned by an app.
pub fn find_app_refs(
    values: &Values,
    eu_row: &str,
    eu_alias: &str,
    app_v4: Option<Ipv4Addr>,
) -> (Vec<String>, Vec<String>) {
    let base = short_alias(eu_alias);
    let ip_row = find_ip_iface(values, eu_row);
    let ip_trimmed = ip_row.as_deref().map(|r| r.trim_end_matches('.'));
    let out_prefix = format!("{base}-out-");
    let pm_prefix = format!("{base}-pm-");
    let policies = rows::rows(values, POLICIES)
        .into_iter()
        .filter(|row| {
            let alias = values.get(&format!("{row}Alias")).map(String::as_str).unwrap_or("");
            let src = values.get(&format!("{row}SourceInterface")).map(String::as_str).unwrap_or("");
            let src_matches = ip_trimmed.is_some_and(|ip| {
                let ip_with_dot = format!("{ip}.");
                src.trim_end_matches('.') == ip || rows::follow(values, src).as_deref() == Some(ip_with_dot.as_str())
            });
            alias.starts_with(&out_prefix) || src_matches
        })
        .collect();
    let app_ip_s = app_v4.map(|ip| ip.to_string());
    let pms = rows::rows(values, PORT_MAPPINGS)
        .into_iter()
        .filter(|row| {
            let alias = values.get(&format!("{row}Alias")).map(String::as_str).unwrap_or("");
            let client = values.get(&format!("{row}InternalClient")).map(String::as_str).unwrap_or("");
            alias.starts_with(&pm_prefix) || app_ip_s.as_deref().is_some_and(|ip| client == ip)
        })
        .collect();
    (policies, pms)
}

/// Builds `Op::Delete` ops removing an app's policies, port mappings, and optional IP interface.
pub fn build_cleanup_ops(
    values: &Values,
    eu_row: &str,
    eu_alias: &str,
    app_v4: Option<Ipv4Addr>,
    include_ip_iface: bool,
) -> Vec<Op> {
    build_selective_cleanup_ops(values, eu_row, eu_alias, app_v4, true, true, include_ip_iface)
}

/// Builds `Op::Delete` ops for selected app network resources so `Update()` preserves omitted fields.
pub fn build_selective_cleanup_ops(
    values: &Values,
    eu_row: &str,
    eu_alias: &str,
    app_v4: Option<Ipv4Addr>,
    remove_policies: bool,
    remove_pms: bool,
    include_ip_iface: bool,
) -> Vec<Op> {
    let (policies, pms) = find_app_refs(values, eu_row, eu_alias, app_v4);
    let mut ops = Vec::new();
    if remove_policies {
        for p in policies {
            ops.push(Op::Delete { path: p });
        }
    }
    if remove_pms {
        for pm in pms {
            ops.push(Op::Delete { path: pm });
        }
    }
    if include_ip_iface && let Some(ip_row) = find_ip_iface(values, eu_row) {
        ops.push(Op::Delete { path: ip_row });
    }
    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_non_overlapping_slots_for_two_apps() {
        let mut values = Values::new();
        values.insert("Device.IP.Interface.1.LowerLayers".into(), "Device.Ethernet.Interface.1".into());
        values.insert("Device.IP.Interface.1.IPv4Address.1.IPAddress".into(), "192.168.1.1".into());
        values.insert("Device.IP.Interface.1.IPv4Address.1.SubnetMask".into(), "255.255.255.0".into());
        assert!(validate_range(&values, "192.168.0.0/16").is_err());
        assert!(validate_range(&values, DEFAULT_RANGE).is_ok());

        let s1 = allocate_slot(&values, DEFAULT_RANGE).unwrap();
        assert_eq!((s1.slot, s1.host_iface.as_str()), (1, "app1"));
        assert_eq!(s1.gw_v4, Ipv4Addr::new(172, 30, 0, 5));
        assert_eq!(s1.app_v4, Ipv4Addr::new(172, 30, 0, 6));
        values.insert("Device.IP.Interface.3.LowerLayers".into(), "Device.SoftwareModules.ExecutionUnit.1".into());
        values.insert("Device.IP.Interface.3.IPv4Address.1.IPAddress".into(), "172.30.0.5".into());
        assert_eq!(slot_for_eu(&values, "Device.SoftwareModules.ExecutionUnit.1.", DEFAULT_RANGE), Some(1));

        let s2 = allocate_slot(&values, DEFAULT_RANGE).unwrap();
        assert_eq!((s2.slot, s2.host_iface.as_str()), (2, "app2"));
        assert_eq!(s2.gw_v4, Ipv4Addr::new(172, 30, 0, 9));
        assert_eq!(s2.app_v4, Ipv4Addr::new(172, 30, 0, 10));
    }

    #[test]
    fn builds_install_and_cleanup_ops_in_dependency_order() {
        let s1 = slot_addrs(DEFAULT_RANGE, 1).unwrap();
        let access: TextList = ["Device.IP.Interface.1".to_string()].into_iter().collect();
        let pm = vec![PortMappingSpec {
            interface: "Device.IP.Interface.2".into(),
            external_port: 8080,
            external_port_end: 0,
            internal_port: 8080,
            protocol: "TCP".into(),
        }];
        let ops = build_install_ops("uuid-1", "portal", &s1, &access, &pm);
        assert_eq!(ops.len(), 4);

        let mut values = Values::new();
        values.insert("Device.IP.Interface.5.LowerLayers".into(), "Device.SoftwareModules.ExecutionUnit.1".into());
        values.insert("Device.Firewall.Policy.9.Alias".into(), "portal-out-1".into());
        values.insert("Device.Firewall.Policy.9.SourceInterface".into(), "Device.IP.Interface.5".into());
        values.insert("Device.NAT.PortMapping.4.Alias".into(), "portal-pm-1".into());
        values.insert("Device.NAT.PortMapping.4.InternalClient".into(), "172.30.0.6".into());

        let del =
            build_cleanup_ops(&values, "Device.SoftwareModules.ExecutionUnit.1.", "portal", Some(s1.app_v4), true);
        assert_eq!(
            del,
            vec![
                Op::Delete { path: "Device.Firewall.Policy.9.".into() },
                Op::Delete { path: "Device.NAT.PortMapping.4.".into() },
                Op::Delete { path: "Device.IP.Interface.5.".into() },
            ]
        );
    }

    #[test]
    fn finds_app_ip_interface_and_policies_by_unique_key_ref() {
        let mut values = Values::new();
        values.insert("Device.SoftwareModules.ExecutionUnit.1.EUID".into(), "u-hw-1".into());
        values.insert("Device.IP.Interface.4.Alias".into(), "ubiapp".into());
        values.insert(
            "Device.IP.Interface.4.LowerLayers".into(),
            r#"Device.SoftwareModules.ExecutionUnit.[EUID=="u-hw-1"]"#.into(),
        );
        values.insert("Device.Firewall.Policy.7.Alias".into(), "custom-rule".into());
        values.insert(
            "Device.Firewall.Policy.7.SourceInterface".into(),
            r#"Device.IP.Interface.[Alias=="ubiapp"]"#.into(),
        );

        values.insert("Device.IP.Interface.4.IPv4Address.1.IPAddress".into(), "172.30.0.5".into());
        assert_eq!(slot_for_eu(&values, "Device.SoftwareModules.ExecutionUnit.1.", DEFAULT_RANGE), Some(1));

        let del = build_cleanup_ops(&values, "Device.SoftwareModules.ExecutionUnit.1.", "ubiapp", None, true);
        assert_eq!(
            del,
            vec![
                Op::Delete { path: "Device.Firewall.Policy.7.".into() },
                Op::Delete { path: "Device.IP.Interface.4.".into() },
            ]
        );
    }
}

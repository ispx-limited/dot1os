//! TR-181 `Device.QoS.` objects, preflight validation, classification compiler,
//! interface qdisc planning, and live `QueueStats.` reporting.

use crate::nft::{Match, Rule, Then};
use dot1os_net::{CakeDiffserv, FQ_CODEL_HANDLE, QdiscSpec, QdiscStats, ROOT_HANDLE, TC_H_ROOT};
use dot1os_sdk::common::Enabled;
use dot1os_sdk::{Def, Link, List, Number, Object, Picture, Text, Values, Wrong, choice, object, tables};
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};

pub const QOS_ROOT: &str = "Device.QoS.";
pub const MAX_CLASSIFICATION: u32 = 64;
pub const MAX_QUEUE: u32 = 32;
pub const MAX_SHAPER: u32 = 16;

/// Lower 4 fwmark bits select CAKE diffserv4 tins (`0` = DSCP auto, `1..=4` = tin `0..=3`).
pub const FWMARK_TIN_MASK: u32 = 0x0f;
/// Bit 4 disables nftables flowtable offload for packets matched with `HardwareOffloadEnabled = false`.
pub const NO_OFFLOAD_MARK: u32 = 0x10;

const DEFAULT_PERCENT_BASE_BPS: u64 = 1_000_000_000;

tables!(QosInterfaces = "Device.IP.Interface.", "Device.Ethernet.Interface.", "Device.PPP.Interface.");
tables!(Queues = "Device.QoS.Queue.");

mod qos_status {
    #![allow(non_camel_case_types)]
    use dot1os_sdk::choice;
    choice!(QosStatus { Disabled, Enabled, Error_Misconfigured, Error });
}
pub use qos_status::QosStatus;

choice!(DropAlgorithm { RED, DT, WRED, BLUE });
choice!(SchedulerAlgorithm { WFQ, WRR, SP });

object! {
    pub status struct QosInfo in "Device.QoS." {
        MaxClassificationEntries: u32,
        MaxQueueEntries: u32,
        MaxShaperEntries: u32,
    }
}

object! {
    pub config struct QosConfig in "Device.QoS." {
        DefaultTrafficClass: u32 = "0",
        DefaultDSCPMark: Number<-2, 63> = "-1",
        DefaultEthernetPriorityMark: Number<-2, 7> = "-1",
    }
}

object! {
    pub config struct Queue in "Device.QoS.Queue.{i}." by Alias {
        Enable: bool = "false",
        Alias: Text<64> = "",
        TrafficClasses: List<u32, 16> = "",
        Interface: Link<QosInterfaces> = "",
        AllInterfaces: bool = "false",
        Weight: u32 = "0",
        Precedence: Number<1, 255> = "1",
        DropAlgorithm: DropAlgorithm = "DT",
        SchedulerAlgorithm: SchedulerAlgorithm = "SP",
        ShapingRate: Number<-1, 100_000_000_000> = "-1",
        AssuredRate: Number<-1, 100_000_000_000> = "-1",
        ShapingBurstSize: u32 = "0",
    }
}

object! {
    pub status struct QueueState in "Device.QoS.Queue.{i}." {
        Status: QosStatus,
        HardwareAssisted: bool,
        BufferLength: u32,
        CurrentShapingRate: Number<-1, 100_000_000_000>,
        CurrentAssuredRate: Number<-1, 100_000_000_000>,
    }
}

object! {
    pub config struct QueueStats in "Device.QoS.QueueStats.{i}." by Alias {
        Enable: bool = "false",
        Alias: Text<64> = "",
        Queue: Link<Queues> = "",
        Interface: Link<QosInterfaces> = "",
    }
}

object! {
    pub status struct QueueStatsState in "Device.QoS.QueueStats.{i}." {
        Status: Enabled,
        OutputPackets: u32,
        OutputBytes: u32,
        DroppedPackets: u32,
        DroppedBytes: u32,
        QueueOccupancyPackets: u32,
        QueueOccupancyPercentage: Number<0, 100>,
    }
}

object! {
    pub config struct Shaper in "Device.QoS.Shaper.{i}." by Alias {
        Enable: bool = "false",
        Alias: Text<64> = "",
        Interface: Link<QosInterfaces> = "",
        ShapingRate: Number<-1, 100_000_000_000> = "-1",
        ShapingBurstSize: u32 = "0",
    }
}

object! {
    pub status struct ShaperState in "Device.QoS.Shaper.{i}." {
        Status: QosStatus,
    }
}

object! {
    pub config struct Classification in "Device.QoS.Classification.{i}." by Alias {
        Enable: bool = "false",
        Order: Number<1, 65535> = "1",
        StopProcessing: bool = "true",
        Alias: Text<64> = "",
        Interface: Link<QosInterfaces> = "",
        AllInterfaces: bool = "false",
        IPVersion: Number<-1, 6> = "-1",
        DestIP: Text<43> = "",
        DestMask: Text<43> = "",
        DestIPExclude: bool = "false",
        SourceIP: Text<43> = "",
        SourceMask: Text<43> = "",
        SourceIPExclude: bool = "false",
        Protocol: Number<-1, 255> = "-1",
        ProtocolExclude: bool = "false",
        DestPort: Number<-1, 65535> = "-1",
        DestPortRangeMax: Number<-1, 65535> = "-1",
        DestPortExclude: bool = "false",
        SourcePort: Number<-1, 65535> = "-1",
        SourcePortRangeMax: Number<-1, 65535> = "-1",
        SourcePortExclude: bool = "false",
        DSCPCheck: Number<-1, 63> = "-1",
        DSCPExclude: bool = "false",
        DSCPMark: Number<-2, 63> = "-1",
        TrafficClass: Number<-1, 255> = "-1",
        HardwareOffloadEnabled: bool = "true",
    }
}

object! {
    pub status struct ClassificationState in "Device.QoS.Classification.{i}." {
        Status: QosStatus,
    }
}

object! {
    pub view struct EthIface in "Device.Ethernet.Interface.{i}." {
        Name: Text<16>,
    }
}

object! {
    pub view struct PppIface in "Device.PPP.Interface.{i}." {
        Name: Text<16>,
    }
}

/// Parameters owned under `Device.QoS.`.
pub fn defs() -> Vec<Def> {
    [
        QosInfo::defs(),
        QosConfig::defs(),
        Queue::defs(),
        QueueState::defs(),
        QueueStats::defs(),
        QueueStatsState::defs(),
        Shaper::defs(),
        ShaperState::defs(),
        Classification::defs(),
        ClassificationState::defs(),
    ]
    .concat()
}

/// Desired root qdisc configuration for a Linux interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceQdisc {
    pub port: String,
    pub rate_bps: Option<u64>,
    pub burst_bytes: u32,
    pub nat: bool,
    pub diffserv: CakeDiffserv,
}

impl InterfaceQdisc {
    pub fn to_spec(&self) -> QdiscSpec {
        QdiscSpec::Cake {
            rate_bps: self.rate_bps,
            diffserv: self.diffserv,
            nat: self.nat,
            fwmark_mask: FWMARK_TIN_MASK,
        }
    }
}

/// Compiled `Device.QoS.` state handed to the firewall reconciler.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QosPlan {
    pub qdiscs: BTreeMap<String, InterfaceQdisc>,
    pub qos_forward: Vec<Rule>,
    pub qos_output: Vec<Rule>,
    pub queue_tins: BTreeMap<String, (String, Option<usize>)>,
    pub queue_ports: BTreeMap<String, (String, Option<u64>)>,
    pub shaper_ports: BTreeMap<String, String>,
    pub has_enabled_stats: bool,
    pub has_no_offload_class: bool,
    pub queue_states: BTreeMap<String, QosStatus>,
    pub shaper_states: BTreeMap<String, QosStatus>,
    pub class_states: BTreeMap<String, QosStatus>,
}

pub(crate) fn has_config_row<T: Object>(values: &Values, row: &str) -> bool {
    T::FIELDS.iter().any(|field| values.contains_key(&format!("{row}{}", field.name)))
}

fn norm_row(path: &str) -> String {
    if path.ends_with('.') { path.to_string() } else { format!("{path}.") }
}

fn eth_bit_rate_bps(values: &Values, row: &str) -> Option<u64> {
    values
        .get(&format!("{row}CurrentBitRate"))?
        .parse::<i64>()
        .ok()
        .filter(|r| *r > 0)
        .map(|mbps| mbps as u64 * 1_000_000)
}

fn resolve_interface(values: &Values, target: &str) -> Option<(String, Option<u64>)> {
    let row = norm_row(target);
    if row.starts_with("Device.IP.Interface.") {
        let name = dot1os_sdk::common::Network::read(values, &row).Name.0;
        if name.is_empty() {
            return None;
        }
        let lower = values.get(&format!("{row}LowerLayers")).map(String::as_str).unwrap_or("");
        let bit_rate = if lower.starts_with("Device.Ethernet.Interface.") {
            eth_bit_rate_bps(values, &norm_row(lower))
        } else {
            None
        };
        return Some((name, bit_rate));
    }
    if row.starts_with("Device.Ethernet.Interface.") {
        let eth = EthIface::read(values, &row);
        if eth.Name.is_empty() {
            return None;
        }
        return Some((eth.Name.0, eth_bit_rate_bps(values, &row)));
    }
    if row.starts_with("Device.PPP.Interface.") {
        let ppp = PppIface::read(values, &row);
        if ppp.Name.is_empty() {
            return None;
        }
        return Some((ppp.Name.0, None));
    }
    None
}

fn all_active_ports(values: &Values) -> Vec<(String, Option<u64>)> {
    let mut ports = BTreeMap::<String, Option<u64>>::new();
    for (row, _) in dot1os_sdk::common::Network::all(values) {
        if let Some((name, br)) = resolve_interface(values, &row) {
            ports.entry(name).or_insert(br);
        }
    }
    ports.into_iter().collect()
}

fn rate_from_tr181(raw: i64, link_bps: Option<u64>) -> Result<Option<u64>, &'static str> {
    if raw == -1 {
        Ok(None)
    } else if raw == 0 {
        Err("ShapingRate cannot be 0; use -1 for unshaped")
    } else if raw <= 100 {
        let base = link_bps.unwrap_or(DEFAULT_PERCENT_BASE_BPS);
        Ok(Some((base.saturating_mul(raw as u64) / 100).max(1)))
    } else {
        Ok(Some(raw as u64))
    }
}

fn parse_ip_prefix(addr_raw: &str, mask_raw: &str, ip_version: i64) -> Result<Option<(IpAddr, u8)>, &'static str> {
    let addr_raw = addr_raw.trim();
    if addr_raw.is_empty() {
        return Ok(None);
    }
    let ip: IpAddr = addr_raw.parse().map_err(|_| "invalid IP address")?;
    match (ip_version, ip) {
        (4, IpAddr::V6(_)) | (6, IpAddr::V4(_)) => return Err("IP address family does not match IPVersion"),
        _ => {}
    }
    let mask_raw = mask_raw.trim();
    let max_bits = if ip.is_ipv4() { 32 } else { 128 };
    let prefix = if mask_raw.is_empty() {
        max_bits
    } else if let Some((_, bits)) = mask_raw.split_once('/') {
        let p: u8 = bits.parse().map_err(|_| "invalid IP prefix length")?;
        if p > max_bits {
            return Err("IP prefix length out of range");
        }
        p
    } else if let Ok(p) = mask_raw.parse::<u8>() {
        if p > max_bits {
            return Err("IP prefix length out of range");
        }
        p
    } else if ip.is_ipv4() {
        let mask: Ipv4Addr = mask_raw.parse().map_err(|_| "invalid IPv4 subnet mask")?;
        let raw = u32::from(mask);
        let ones = raw.leading_ones();
        if raw.trailing_zeros() + ones != 32 {
            return Err("non-contiguous IPv4 subnet mask");
        }
        ones as u8
    } else {
        return Err("invalid IPv6 mask");
    };
    Ok(Some((ip, prefix)))
}

fn parse_port_range(start: i64, max: i64) -> Result<Option<(u16, u16)>, &'static str> {
    if start < 0 {
        return Ok(None);
    }
    let lo = start as u16;
    if max < 0 {
        return Ok(Some((lo, lo)));
    }
    let hi = max as u16;
    if hi < lo {
        return Err("port range max is below start");
    }
    Ok(Some((lo, hi)))
}

fn validate_classification(cls: &Classification) -> Result<(), &'static str> {
    if !matches!(cls.IPVersion.0, -1 | 4 | 6) {
        return Err("IPVersion must be -1, 4, or 6");
    }
    if cls.DSCPMark.0 == -2 {
        return Err("DSCPMark -2 (automatic EthernetPriority mapping) is not supported");
    }
    let src_ip = parse_ip_prefix(&cls.SourceIP.0, &cls.SourceMask.0, cls.IPVersion.0)?;
    let dst_ip = parse_ip_prefix(&cls.DestIP.0, &cls.DestMask.0, cls.IPVersion.0)?;
    if let (Some((s, _)), Some((d, _))) = (src_ip, dst_ip)
        && s.is_ipv4() != d.is_ipv4()
    {
        return Err("SourceIP and DestIP families do not match");
    }
    let src_port = parse_port_range(cls.SourcePort.0, cls.SourcePortRangeMax.0)?;
    let dst_port = parse_port_range(cls.DestPort.0, cls.DestPortRangeMax.0)?;
    if (src_port.is_some() || dst_port.is_some()) && (cls.ProtocolExclude || !matches!(cls.Protocol.0, 6 | 17)) {
        return Err("port filters require Protocol TCP (6) or UDP (17)");
    }
    Ok(())
}

/// Preflight validation hook for `Device.LocalAgent.X_ISPX-CO_Validate()`.
pub fn check(values: &Values) -> Vec<Wrong> {
    let mut wrong = Vec::new();
    let classifications = Classification::all(values);
    if classifications.len() > MAX_CLASSIFICATION as usize {
        wrong.push((
            QOS_ROOT.into(),
            format!(
                "Classification count {} exceeds MaxClassificationEntries ({MAX_CLASSIFICATION})",
                classifications.len()
            ),
        ));
    }
    let queues = Queue::all(values);
    if queues.len() > MAX_QUEUE as usize {
        wrong.push((QOS_ROOT.into(), format!("Queue count {} exceeds MaxQueueEntries ({MAX_QUEUE})", queues.len())));
    }
    let shapers = Shaper::all(values);
    if shapers.len() > MAX_SHAPER as usize {
        wrong
            .push((QOS_ROOT.into(), format!("Shaper count {} exceeds MaxShaperEntries ({MAX_SHAPER})", shapers.len())));
    }
    for (row, shaper) in shapers {
        if shaper.ShapingRate.0 == 0 {
            wrong.push((format!("{row}ShapingRate"), "ShapingRate cannot be 0; use -1 for unshaped".into()));
        }
    }
    for (row, queue) in queues {
        if queue.ShapingRate.0 == 0 {
            wrong.push((format!("{row}ShapingRate"), "ShapingRate cannot be 0; use -1 for unshaped".into()));
        }
        if queue.AssuredRate.0 == 0 {
            wrong.push((format!("{row}AssuredRate"), "AssuredRate cannot be 0; use -1 for none".into()));
        }
    }
    for (row, cls) in classifications {
        if let Err(why) = validate_classification(&cls) {
            wrong.push((row, why.into()));
        }
    }
    wrong
}

/// Compiles `Device.QoS.` tables into root qdisc plans, `nftables` rules, and row states.
pub fn compile(values: &Values, nat_ports: &BTreeSet<String>) -> QosPlan {
    let mut plan = QosPlan::default();
    let mut shaper_rates = BTreeMap::<String, Option<u64>>::new();
    let mut shaper_bursts = BTreeMap::<String, u32>::new();
    let mut active_ports = BTreeSet::<String>::new();

    for (row, shaper) in Shaper::all(values).into_iter().filter(|(row, _)| has_config_row::<Shaper>(values, row)) {
        if !shaper.Enable {
            plan.shaper_states.insert(row, QosStatus::Disabled);
            continue;
        }
        let Some(target) = &shaper.Interface.0 else {
            plan.shaper_states.insert(row, QosStatus::Error_Misconfigured);
            continue;
        };
        let Some((port, link_bps)) = resolve_interface(values, target) else {
            plan.shaper_states.insert(row, QosStatus::Error_Misconfigured);
            continue;
        };
        let Ok(rate) = rate_from_tr181(shaper.ShapingRate.0, link_bps) else {
            plan.shaper_states.insert(row, QosStatus::Error_Misconfigured);
            continue;
        };
        active_ports.insert(port.clone());
        plan.shaper_ports.insert(row.clone(), port.clone());
        if let Some(bps) = rate {
            shaper_rates
                .entry(port.clone())
                .and_modify(|cur| *cur = Some(cur.map_or(bps, |prev| prev.min(bps))))
                .or_insert(Some(bps));
        } else {
            shaper_rates.entry(port.clone()).or_insert(None);
        }
        if shaper.ShapingBurstSize > 0 {
            shaper_bursts
                .entry(port)
                .and_modify(|cur| *cur = (*cur).max(shaper.ShapingBurstSize))
                .or_insert(shaper.ShapingBurstSize);
        }
        plan.shaper_states.insert(row, QosStatus::Enabled);
    }

    // Collect enabled queues grouped by interface port for deterministic tin assignment.
    let mut queues_by_port = BTreeMap::<String, Vec<(i64, String, Queue, Option<u64>)>>::new();
    let mut queue_rates = BTreeMap::<String, Option<u64>>::new();
    let mut queue_bursts = BTreeMap::<String, u32>::new();

    for (row, queue) in Queue::all(values).into_iter().filter(|(row, _)| has_config_row::<Queue>(values, row)) {
        if !queue.Enable {
            plan.queue_states.insert(row, QosStatus::Disabled);
            continue;
        }
        let targets: Vec<(String, Option<u64>)> = if queue.AllInterfaces {
            all_active_ports(values)
        } else if let Some(target) = &queue.Interface.0 {
            resolve_interface(values, target).into_iter().collect()
        } else {
            Vec::new()
        };
        if targets.is_empty() {
            plan.queue_states.insert(row, QosStatus::Error_Misconfigured);
            continue;
        }
        if rate_from_tr181(queue.ShapingRate.0, targets[0].1).is_err() {
            plan.queue_states.insert(row, QosStatus::Error_Misconfigured);
            continue;
        }
        let mut first_port = None;
        for (port, link_bps) in targets {
            let rate = rate_from_tr181(queue.ShapingRate.0, link_bps).ok().flatten();
            active_ports.insert(port.clone());
            if let Some(bps) = rate {
                queue_rates
                    .entry(port.clone())
                    .and_modify(|cur| *cur = Some(cur.map_or(bps, |prev| prev.min(bps))))
                    .or_insert(Some(bps));
            }
            if queue.ShapingBurstSize > 0 {
                queue_bursts
                    .entry(port.clone())
                    .and_modify(|cur| *cur = (*cur).max(queue.ShapingBurstSize))
                    .or_insert(queue.ShapingBurstSize);
            }
            if first_port.is_none() {
                first_port = Some((port.clone(), rate));
            }
            queues_by_port.entry(port).or_default().push((queue.Precedence.0, row.clone(), queue.clone(), rate));
        }
        if let Some(entry) = first_port {
            plan.queue_ports.insert(row.clone(), entry);
        }
        plan.queue_states.insert(row, QosStatus::Enabled);
    }

    // Map queues per port to CAKE diffserv4 tins (0=Bulk, 1=BestEffort, 2=Video, 3=Voice).
    // Track lowest Precedence per TrafficClass across all queues.
    let mut tc_tin = BTreeMap::<u32, (i64, usize)>::new();
    for (port, mut rows) in queues_by_port {
        rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let multi = rows.len() > 1;
        for (idx, (prec, row, queue, _)) in rows.into_iter().enumerate() {
            let tin = if multi { 3usize.saturating_sub(idx) } else { 1 };
            let reported_tin = if multi { Some(tin) } else { None };
            plan.queue_tins.entry(row).or_insert((port.clone(), reported_tin));
            for tc in queue.TrafficClasses.0 {
                let replace = tc_tin.get(&tc).is_none_or(|(best_prec, _)| prec < *best_prec);
                if replace {
                    tc_tin.insert(tc, (prec, tin));
                }
            }
        }
    }

    for port in active_ports {
        let rate_bps = shaper_rates.get(&port).copied().flatten().or_else(|| queue_rates.get(&port).copied().flatten());
        let burst_bytes = shaper_bursts
            .get(&port)
            .copied()
            .filter(|b| *b > 0)
            .or_else(|| queue_bursts.get(&port).copied())
            .unwrap_or(0);
        plan.qdiscs.insert(
            port.clone(),
            InterfaceQdisc {
                nat: nat_ports.contains(&port),
                port,
                rate_bps,
                burst_bytes,
                diffserv: CakeDiffserv::Diffserv4,
            },
        );
    }

    // Compile Classification.{i}. sorted by Order ascending.
    let mut classes: Vec<_> = Classification::all(values)
        .into_iter()
        .filter(|(row, _)| has_config_row::<Classification>(values, row))
        .collect();
    classes.sort_by(|a, b| a.1.Order.0.cmp(&b.1.Order.0).then_with(|| a.0.cmp(&b.0)));
    for (row, cls) in classes {
        if !cls.Enable {
            plan.class_states.insert(row, QosStatus::Disabled);
            continue;
        }
        if validate_classification(&cls).is_err() {
            plan.class_states.insert(row, QosStatus::Error_Misconfigured);
            continue;
        }
        let in_port = if cls.AllInterfaces {
            None
        } else if let Some(target) = &cls.Interface.0 {
            let Some((port, _)) = resolve_interface(values, target) else {
                plan.class_states.insert(row, QosStatus::Error_Misconfigured);
                continue;
            };
            Some(port)
        } else {
            None
        };

        let src_ip = parse_ip_prefix(&cls.SourceIP.0, &cls.SourceMask.0, cls.IPVersion.0).ok().flatten();
        let dst_ip = parse_ip_prefix(&cls.DestIP.0, &cls.DestMask.0, cls.IPVersion.0).ok().flatten();
        let src_port = parse_port_range(cls.SourcePort.0, cls.SourcePortRangeMax.0).ok().flatten();
        let dst_port = parse_port_range(cls.DestPort.0, cls.DestPortRangeMax.0).ok().flatten();

        let (mark_clear, mark_set, priority) = if cls.TrafficClass.0 >= 0 {
            if let Some(&(_, tin)) = tc_tin.get(&(cls.TrafficClass.0 as u32)) {
                (FWMARK_TIN_MASK, (tin + 1) as u32, Some((tin + 1) as u32))
            } else {
                (0, 0, None)
            }
        } else {
            (0, 0, None)
        };
        let ct_mark_set = if !cls.HardwareOffloadEnabled {
            plan.has_no_offload_class = true;
            NO_OFFLOAD_MARK
        } else {
            0
        };
        let dscp_check = if cls.DSCPCheck.0 >= 0 { Some(cls.DSCPCheck.0 as u8) } else { None };
        let dscp_mark = if cls.DSCPMark.0 >= 0 { Some(cls.DSCPMark.0 as u8) } else { None };

        let inferred_family = match (cls.IPVersion.0, src_ip, dst_ip) {
            (4, _, _) => Some(4u8),
            (6, _, _) => Some(6u8),
            (_, Some((ip, _)), _) => Some(if ip.is_ipv4() { 4 } else { 6 }),
            (_, _, Some((ip, _))) => Some(if ip.is_ipv4() { 4 } else { 6 }),
            _ => None,
        };
        let families: Vec<Option<u8>> = match inferred_family {
            Some(f) => vec![Some(f)],
            None if dscp_check.is_some() || dscp_mark.is_some() => vec![Some(4), Some(6)],
            None => vec![None],
        };

        for fam in families {
            let mut matches = Vec::new();
            if let Some(port) = &in_port {
                matches.push(Match::From(port.clone()));
            }
            match fam {
                Some(4) => matches.push(Match::Ipv4),
                Some(6) => matches.push(Match::Ipv6),
                _ => {}
            }
            if let Some((ip, prefix)) = src_ip {
                matches.push(if cls.SourceIPExclude {
                    Match::NotSender(ip, prefix)
                } else {
                    Match::Sender(ip, prefix)
                });
            }
            if let Some((ip, prefix)) = dst_ip {
                matches.push(if cls.DestIPExclude { Match::NotDest(ip, prefix) } else { Match::Dest(ip, prefix) });
            }
            if cls.Protocol.0 >= 0 {
                let p = cls.Protocol.0 as u8;
                matches.push(if cls.ProtocolExclude { Match::NotProtocol(p) } else { Match::Protocol(p) });
            }
            if let Some((lo, hi)) = src_port {
                matches.push(if cls.SourcePortExclude {
                    Match::NotSourcePort(lo, hi)
                } else {
                    Match::SourcePort(lo, hi)
                });
            }
            if let Some((lo, hi)) = dst_port {
                matches.push(if cls.DestPortExclude { Match::NotDestPort(lo, hi) } else { Match::DestPort(lo, hi) });
            }
            if let Some(dscp) = dscp_check {
                match fam {
                    Some(4) => matches.push(Match::DscpV4(dscp, cls.DSCPExclude)),
                    Some(6) => matches.push(Match::DscpV6(dscp, cls.DSCPExclude)),
                    _ => {}
                }
            }
            let dscp_v4 = if fam == Some(4) { dscp_mark } else { None };
            let dscp_v6 = if fam == Some(6) { dscp_mark } else { None };
            let stop = cls.StopProcessing;
            plan.qos_forward.push(Rule(
                matches.clone(),
                Then::Qos { dscp_v4, dscp_v6, mark_clear, mark_set, ct_mark_set, priority, stop },
            ));
            if in_port.is_none() {
                plan.qos_output.push(Rule(
                    matches,
                    Then::Qos { dscp_v4, dscp_v6, mark_clear, mark_set, ct_mark_set: 0, priority, stop },
                ));
            }
        }
        plan.class_states.insert(row, QosStatus::Enabled);
    }

    plan.has_enabled_stats = QueueStats::all(values)
        .into_iter()
        .filter(|(row, _)| has_config_row::<QueueStats>(values, row))
        .any(|(_, s)| s.Enable);
    plan
}

/// Writes `Device.QoS.`, `Shaper.`, `Queue.`, `Classification.`, and `QueueStats.` state onto `picture`.
pub fn publish(
    values: &Values,
    plan: &QosPlan,
    failed_ports: &BTreeSet<String>,
    qdisc_stats: &BTreeMap<String, Vec<QdiscStats>>,
    picture: &mut Picture,
) {
    picture.say(
        QOS_ROOT,
        &QosInfo {
            MaxClassificationEntries: MAX_CLASSIFICATION,
            MaxQueueEntries: MAX_QUEUE,
            MaxShaperEntries: MAX_SHAPER,
        },
    );
    for (row, status) in &plan.shaper_states {
        let final_status =
            if *status == QosStatus::Enabled && plan.shaper_ports.get(row).is_some_and(|p| failed_ports.contains(p)) {
                QosStatus::Error
            } else {
                *status
            };
        picture.say(row, &ShaperState { Status: final_status });
    }
    for (row, status) in &plan.queue_states {
        let port_info = plan.queue_ports.get(row);
        let failed = port_info.is_some_and(|(p, _)| failed_ports.contains(p));
        let final_status = if *status == QosStatus::Enabled && failed { QosStatus::Error } else { *status };
        let active_rate = if final_status == QosStatus::Enabled {
            port_info
                .and_then(|(p, q_rate)| plan.qdiscs.get(p).and_then(|q| q.rate_bps).or(*q_rate))
                .map(|r| r as i64)
                .unwrap_or(-1)
        } else {
            -1
        };
        let buffer_len = port_info
            .and_then(|(p, _)| qdisc_stats.get(p))
            .and_then(|list| list.iter().find(|s| s.handle == ROOT_HANDLE || s.parent == TC_H_ROOT))
            .map(|s| s.memory_limit)
            .unwrap_or(0);
        picture.say(
            row,
            &QueueState {
                Status: final_status,
                HardwareAssisted: false,
                BufferLength: buffer_len,
                CurrentShapingRate: Number(active_rate),
                CurrentAssuredRate: Number(-1),
            },
        );
    }
    for (row, status) in &plan.class_states {
        picture.say(row, &ClassificationState { Status: *status });
    }
    for (row, qs) in QueueStats::all(values).into_iter().filter(|(row, _)| has_config_row::<QueueStats>(values, row)) {
        if !qs.Enable {
            picture.say(&row, &QueueStatsState { Status: Enabled::Disabled, ..QueueStatsState::default() });
            continue;
        }
        let target: Option<(String, Option<usize>)> = if let Some(q_ref) = &qs.Queue.0 {
            plan.queue_tins.get(&norm_row(q_ref)).cloned()
        } else if let Some(if_ref) = &qs.Interface.0 {
            resolve_interface(values, if_ref).map(|(p, _)| (p, None))
        } else {
            None
        };
        let Some((port, tin_idx)) = target else {
            picture.say(&row, &QueueStatsState { Status: Enabled::Error, ..QueueStatsState::default() });
            continue;
        };
        let Some(list) = qdisc_stats.get(&port) else {
            picture.say(&row, &QueueStatsState { Status: Enabled::Error, ..QueueStatsState::default() });
            continue;
        };
        let Some(root) = list.iter().find(|s| s.handle == ROOT_HANDLE || s.parent == TC_H_ROOT) else {
            picture.say(&row, &QueueStatsState { Status: Enabled::Error, ..QueueStatsState::default() });
            continue;
        };
        let child = list.iter().find(|s| s.handle == FQ_CODEL_HANDLE);
        let state = if let Some(idx) = tin_idx
            && let Some(tin) = root.tins.get(idx)
        {
            let pct = if root.memory_limit > 0 {
                ((u64::from(tin.backlog_bytes).saturating_mul(100)) / u64::from(root.memory_limit)).min(100) as i64
            } else {
                0
            };
            QueueStatsState {
                Status: Enabled::Enabled,
                OutputPackets: tin.sent_packets as u32,
                OutputBytes: tin.sent_bytes as u32,
                DroppedPackets: tin.dropped_packets as u32,
                DroppedBytes: tin.dropped_bytes as u32,
                QueueOccupancyPackets: tin.backlog_packets,
                QueueOccupancyPercentage: Number(pct),
            }
        } else {
            let (qlen, backlog, mem_limit, drops) = if let Some(c) = child {
                (c.qlen, c.backlog, c.memory_limit.max(root.memory_limit), root.drops.saturating_add(c.drops))
            } else {
                (root.qlen, root.backlog, root.memory_limit, root.drops)
            };
            let pct = if mem_limit > 0 {
                ((u64::from(backlog).saturating_mul(100)) / u64::from(mem_limit)).min(100) as i64
            } else {
                0
            };
            QueueStatsState {
                Status: Enabled::Enabled,
                OutputPackets: root.packets as u32,
                OutputBytes: root.bytes as u32,
                DroppedPackets: drops,
                DroppedBytes: root.dropped_bytes as u32,
                QueueOccupancyPackets: qlen,
                QueueOccupancyPercentage: Number(pct),
            }
        };
        picture.say(&row, &state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot1os_net::TinStats;

    fn base_values() -> Values {
        let mut v = Values::new();
        for (row, name) in [(1, "wan"), (2, "br1")] {
            v.insert(format!("Device.IP.Interface.{row}.Name"), name.into());
        }
        v.insert("Device.IP.Interface.1.LowerLayers".into(), "Device.Ethernet.Interface.1".into());
        v.insert("Device.Ethernet.Interface.1.Name".into(), "wan".into());
        v.insert("Device.Ethernet.Interface.1.CurrentBitRate".into(), "100".into());

        // Two shapers (wan 20 Mbps, br1 50% of 1 Gbps).
        v.insert("Device.QoS.Shaper.1.Enable".into(), "true".into());
        v.insert("Device.QoS.Shaper.1.Alias".into(), "wan-shaper".into());
        v.insert("Device.QoS.Shaper.1.Interface".into(), "Device.IP.Interface.1".into());
        v.insert("Device.QoS.Shaper.1.ShapingRate".into(), "20000000".into());

        v.insert("Device.QoS.Shaper.2.Enable".into(), "true".into());
        v.insert("Device.QoS.Shaper.2.Alias".into(), "lan-shaper".into());
        v.insert("Device.QoS.Shaper.2.Interface".into(), "Device.IP.Interface.2".into());
        v.insert("Device.QoS.Shaper.2.ShapingRate".into(), "50".into());

        // Two queues on wan: voice (Precedence 1 -> tin 3), bulk (Precedence 4 -> tin 2).
        v.insert("Device.QoS.Queue.1.Enable".into(), "true".into());
        v.insert("Device.QoS.Queue.1.Alias".into(), "voice".into());
        v.insert("Device.QoS.Queue.1.Interface".into(), "Device.IP.Interface.1".into());
        v.insert("Device.QoS.Queue.1.Precedence".into(), "1".into());
        v.insert("Device.QoS.Queue.1.TrafficClasses".into(), "10".into());

        v.insert("Device.QoS.Queue.2.Enable".into(), "true".into());
        v.insert("Device.QoS.Queue.2.Alias".into(), "bulk".into());
        v.insert("Device.QoS.Queue.2.Interface".into(), "Device.IP.Interface.1".into());
        v.insert("Device.QoS.Queue.2.Precedence".into(), "4".into());
        v.insert("Device.QoS.Queue.2.TrafficClasses".into(), "20".into());

        // Two QueueStats rows (per-tin on wan + aggregate on br1).
        v.insert("Device.QoS.QueueStats.1.Enable".into(), "true".into());
        v.insert("Device.QoS.QueueStats.1.Alias".into(), "voice-stats".into());
        v.insert("Device.QoS.QueueStats.1.Queue".into(), "Device.QoS.Queue.1".into());

        v.insert("Device.QoS.QueueStats.2.Enable".into(), "true".into());
        v.insert("Device.QoS.QueueStats.2.Alias".into(), "bulk-stats".into());
        v.insert("Device.QoS.QueueStats.2.Queue".into(), "Device.QoS.Queue.2".into());

        // Two classifications (Order 1 VoIP DSCP 46 no-offload, Order 2 Bulk DSCP 8 StopProcessing=false).
        v.insert("Device.QoS.Classification.1.Enable".into(), "true".into());
        v.insert("Device.QoS.Classification.1.Alias".into(), "voip".into());
        v.insert("Device.QoS.Classification.1.Order".into(), "1".into());
        v.insert("Device.QoS.Classification.1.AllInterfaces".into(), "true".into());
        v.insert("Device.QoS.Classification.1.Protocol".into(), "17".into());
        v.insert("Device.QoS.Classification.1.DestPort".into(), "5060".into());
        v.insert("Device.QoS.Classification.1.DestPortRangeMax".into(), "5070".into());
        v.insert("Device.QoS.Classification.1.DSCPMark".into(), "46".into());
        v.insert("Device.QoS.Classification.1.TrafficClass".into(), "10".into());
        v.insert("Device.QoS.Classification.1.HardwareOffloadEnabled".into(), "false".into());
        v.insert("Device.QoS.Classification.1.StopProcessing".into(), "true".into());

        v.insert("Device.QoS.Classification.2.Enable".into(), "true".into());
        v.insert("Device.QoS.Classification.2.Alias".into(), "bulk".into());
        v.insert("Device.QoS.Classification.2.Order".into(), "2".into());
        v.insert("Device.QoS.Classification.2.Interface".into(), "Device.IP.Interface.2".into());
        v.insert("Device.QoS.Classification.2.Protocol".into(), "17".into());
        v.insert("Device.QoS.Classification.2.DestPort".into(), "9000".into());
        v.insert("Device.QoS.Classification.2.DSCPMark".into(), "8".into());
        v.insert("Device.QoS.Classification.2.TrafficClass".into(), "20".into());
        v.insert("Device.QoS.Classification.2.StopProcessing".into(), "false".into());
        v
    }

    #[test]
    fn compiles_two_shapers_queues_and_dual_stack_classifications() {
        let values = base_values();
        let nat = BTreeSet::from(["wan".to_string()]);
        let plan = compile(&values, &nat);

        assert_eq!(plan.qdiscs["wan"].rate_bps, Some(20_000_000));
        assert!(plan.qdiscs["wan"].nat);
        assert_eq!(plan.qdiscs["br1"].rate_bps, Some(500_000_000));
        assert!(!plan.qdiscs["br1"].nat);
        assert_eq!(plan.queue_tins["Device.QoS.Queue.1."], ("wan".into(), Some(3)));
        assert_eq!(plan.queue_tins["Device.QoS.Queue.2."], ("wan".into(), Some(2)));
        assert!(plan.has_enabled_stats);

        // Dual-stack VoIP rule expands to v4 + v6 in both qos_fwd and qos_out; bulk rule only in qos_fwd.
        assert_eq!(plan.qos_forward.len(), 4);
        assert_eq!(plan.qos_output.len(), 2);
        assert_eq!(
            plan.qos_forward[0].1,
            Then::Qos {
                dscp_v4: Some(46),
                dscp_v6: None,
                mark_clear: FWMARK_TIN_MASK,
                mark_set: 4,
                ct_mark_set: NO_OFFLOAD_MARK,
                priority: Some(4),
                stop: true,
            }
        );
        assert_eq!(
            plan.qos_forward[1].1,
            Then::Qos {
                dscp_v4: None,
                dscp_v6: Some(46),
                mark_clear: FWMARK_TIN_MASK,
                mark_set: 4,
                ct_mark_set: NO_OFFLOAD_MARK,
                priority: Some(4),
                stop: true,
            }
        );
        assert_eq!(
            plan.qos_forward[2].1,
            Then::Qos {
                dscp_v4: Some(8),
                dscp_v6: None,
                mark_clear: FWMARK_TIN_MASK,
                mark_set: 3,
                ct_mark_set: 0,
                priority: Some(3),
                stop: false,
            }
        );
        assert!(plan.has_no_offload_class);
        assert_eq!(
            plan.qos_output[0].1,
            Then::Qos {
                dscp_v4: Some(46),
                dscp_v6: None,
                mark_clear: FWMARK_TIN_MASK,
                mark_set: 4,
                ct_mark_set: 0,
                priority: Some(4),
                stop: true,
            }
        );
    }

    #[test]
    fn publishes_per_tin_and_failed_qdisc_status() {
        let values = base_values();
        let plan = compile(&values, &BTreeSet::new());
        let mut stats = BTreeMap::new();
        stats.insert(
            "wan".into(),
            vec![QdiscStats {
                ifindex: 2,
                handle: ROOT_HANDLE,
                parent: TC_H_ROOT,
                kind: "cake".into(),
                memory_limit: 1000,
                tins: vec![
                    TinStats::default(),
                    TinStats::default(),
                    TinStats {
                        sent_packets: 500,
                        sent_bytes: 600_000,
                        dropped_packets: 42,
                        dropped_bytes: 50_400,
                        backlog_packets: 5,
                        backlog_bytes: 250,
                    },
                    TinStats {
                        sent_packets: 90,
                        sent_bytes: 18_000,
                        dropped_packets: 0,
                        dropped_bytes: 0,
                        backlog_packets: 0,
                        backlog_bytes: 0,
                    },
                ],
                ..QdiscStats::default()
            }],
        );
        let failed = BTreeSet::from(["br1".to_string()]);
        let mut pic = Picture::default();
        publish(&values, &plan, &failed, &stats, &mut pic);

        assert_eq!(pic.get("Device.QoS.Shaper.1.Status"), Some("Enabled"));
        assert_eq!(pic.get("Device.QoS.Shaper.2.Status"), Some("Error"));
        assert_eq!(pic.get("Device.QoS.QueueStats.1.OutputPackets"), Some("90"));
        assert_eq!(pic.get("Device.QoS.QueueStats.1.DroppedPackets"), Some("0"));
        assert_eq!(pic.get("Device.QoS.QueueStats.2.OutputPackets"), Some("500"));
        assert_eq!(pic.get("Device.QoS.QueueStats.2.DroppedPackets"), Some("42"));
        assert_eq!(pic.get("Device.QoS.QueueStats.2.QueueOccupancyPercentage"), Some("25"));
    }

    #[test]
    fn check_rejects_invalid_qos_values() {
        let mut values = base_values();
        assert!(check(&values).is_empty());

        values.insert("Device.QoS.Shaper.1.ShapingRate".into(), "0".into());
        values.insert("Device.QoS.Classification.1.IPVersion".into(), "5".into());
        values.insert("Device.QoS.Classification.2.DSCPMark".into(), "-2".into());
        values.insert("Device.QoS.Classification.3.Enable".into(), "true".into());
        values.insert("Device.QoS.Classification.3.Protocol".into(), "1".into());
        values.insert("Device.QoS.Classification.3.DestPort".into(), "80".into());
        let errors = check(&values);
        assert_eq!(errors.len(), 4, "{errors:?}");
    }

    #[test]
    fn ignores_deleted_status_only_ghost_rows() {
        let mut values = Values::new();
        values.insert("Device.QoS.Shaper.1.Status".into(), "Disabled".into());
        values.insert("Device.QoS.Queue.1.Status".into(), "Disabled".into());
        values.insert("Device.QoS.QueueStats.1.Status".into(), "Disabled".into());
        values.insert("Device.QoS.Classification.1.Status".into(), "Disabled".into());

        let plan = compile(&values, &BTreeSet::new());
        assert!(plan.shaper_states.is_empty());
        assert!(plan.queue_states.is_empty());
        assert!(plan.class_states.is_empty());

        let mut pic = Picture::default();
        publish(&values, &plan, &BTreeSet::new(), &BTreeMap::new(), &mut pic);
        assert_eq!(pic.get("Device.QoS.Shaper.1.Status"), None);
        assert_eq!(pic.get("Device.QoS.Queue.1.Status"), None);
        assert_eq!(pic.get("Device.QoS.QueueStats.1.Status"), None);
        assert_eq!(pic.get("Device.QoS.Classification.1.Status"), None);
    }
}

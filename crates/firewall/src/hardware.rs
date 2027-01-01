//! Hardware backend interface for firewall rules, flow offload, QoS qdiscs, and forwarding (decision 0005).

use crate::Runtime;
use crate::nft::{self, Chain};
use dot1os_net::{FQ_CODEL_HANDLE, Netlink, QdiscSpec, QdiscStats, ROOT_HANDLE, TBF_CHILD_PARENT, TC_H_ROOT, number};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

pub use crate::nft::Offload;

/// Narrow interface between firewall/QoS policy compilation and the underlying OS or offload engine.
pub trait Hardware {
    /// Atomically replaces the active ruleset and flowtable, returning the offload mode in use.
    fn replace(&mut self, short: &[String], chains: &[Chain]) -> io::Result<Offload>;

    /// Turns IPv4 and IPv6 forwarding on once valid firewall rules are in place.
    fn enable_forwarding(&mut self) -> io::Result<()>;

    /// Reads live interface addresses and IPv6 neighbors needed for DNAT and pinholes.
    fn runtime(&mut self) -> Runtime;

    /// Expands accepted policy interfaces into leaf devices eligible for flowtable offload.
    fn flow_ports(&self, policies: &[(String, String, bool)]) -> Vec<String>;

    /// Expands a single logical interface (bridge or VLAN) to its leaf devices.
    fn expand_port(&self, port: &str) -> Vec<String>;

    /// Installs or replaces a root qdisc on `port`, returning the active qdisc kind.
    fn apply_qdisc(&mut self, port: &str, spec: &QdiscSpec) -> io::Result<String>;

    /// Clears the configured root qdisc on `port`.
    fn clear_qdisc(&mut self, port: &str) -> io::Result<()>;

    /// Reads live qdisc statistics grouped by Linux interface name.
    fn qdisc_stats(&mut self) -> BTreeMap<String, Vec<QdiscStats>>;
}

fn is_qdisc_unsupported(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::Unsupported || matches!(error.raw_os_error(), Some(2 | 95))
}

/// Linux netlink `nftables`, `rtnetlink` `tc`, and `/proc/sys` backend.
pub struct Linux;

impl Hardware for Linux {
    fn replace(&mut self, short: &[String], chains: &[Chain]) -> io::Result<Offload> {
        nft::replace(short, chains)
    }

    fn enable_forwarding(&mut self) -> io::Result<()> {
        fs::write("/proc/sys/net/ipv4/ip_forward", "1")?;
        fs::write("/proc/sys/net/ipv6/conf/all/forwarding", "1")
    }

    fn runtime(&mut self) -> Runtime {
        Runtime::from_kernel()
    }

    fn flow_ports(&self, policies: &[(String, String, bool)]) -> Vec<String> {
        crate::short_in(policies, Path::new("/sys/class/net"))
    }

    fn expand_port(&self, port: &str) -> Vec<String> {
        let mut leaves = BTreeSet::new();
        crate::resolve_flow_port(Path::new("/sys/class/net"), port, &mut BTreeSet::new(), &mut leaves);
        leaves.into_iter().collect()
    }

    fn apply_qdisc(&mut self, port: &str, spec: &QdiscSpec) -> io::Result<String> {
        let ifindex = number(port)?;
        let netlink = Netlink::open()?;
        match netlink.replace_qdisc(ifindex, TC_H_ROOT, ROOT_HANDLE, spec) {
            Ok(()) => {
                let kind = match spec {
                    QdiscSpec::Cake { .. } => "cake",
                    QdiscSpec::Tbf { .. } => "tbf",
                    QdiscSpec::FqCodel { .. } => "fq_codel",
                };
                Ok(kind.into())
            }
            Err(error) if matches!(spec, QdiscSpec::Cake { .. }) && is_qdisc_unsupported(&error) => {
                if let QdiscSpec::Cake { rate_bps: Some(bps), .. } = spec {
                    let tbf = QdiscSpec::Tbf { rate_bps: *bps, burst_bytes: 0, limit_bytes: 0 };
                    netlink.replace_qdisc(ifindex, TC_H_ROOT, ROOT_HANDLE, &tbf)?;
                    let fq = QdiscSpec::FqCodel { limit_pkts: None, memory_limit: None };
                    let _ = netlink.replace_qdisc(ifindex, TBF_CHILD_PARENT, FQ_CODEL_HANDLE, &fq);
                    Ok("tbf".into())
                } else {
                    let fq = QdiscSpec::FqCodel { limit_pkts: None, memory_limit: None };
                    netlink.replace_qdisc(ifindex, TC_H_ROOT, ROOT_HANDLE, &fq)?;
                    Ok("fq_codel".into())
                }
            }
            Err(error) => Err(error),
        }
    }

    fn clear_qdisc(&mut self, port: &str) -> io::Result<()> {
        let Ok(ifindex) = number(port) else {
            return Ok(());
        };
        Netlink::open()?.delete_root_qdisc(ifindex)
    }

    fn qdisc_stats(&mut self) -> BTreeMap<String, Vec<QdiscStats>> {
        let mut out = BTreeMap::<String, Vec<QdiscStats>>::new();
        let Ok(netlink) = Netlink::open() else { return out };
        let Ok(all) = netlink.qdisc_stats(None) else { return out };
        let mut names = BTreeMap::new();
        if let Ok(entries) = fs::read_dir("/sys/class/net") {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && let Ok(idx) = number(name)
                {
                    names.insert(idx, name.to_string());
                }
            }
        }
        for stat in all {
            if let Some(name) = names.get(&stat.ifindex) {
                out.entry(name.clone()).or_default().push(stat);
            }
        }
        out
    }
}

/// In-memory simulated firewall and QoS backend for unit tests.
#[derive(Debug)]
pub struct Simulated {
    pub hw_offload_supported: bool,
    pub cake_supported: bool,
    pub fail_replace: Option<io::ErrorKind>,
    pub fail_forwarding: Option<io::ErrorKind>,
    pub fail_qdisc: Option<io::ErrorKind>,
    pub forwarding_enabled: bool,
    pub runtime: Runtime,
    /// Optional map from logical port (for example `br1.10`) to leaf devices (`lan1`, `wlan0`).
    pub leaves: BTreeMap<String, Vec<String>>,
    /// Ports present in the simulated kernel. When empty, all policy ports are treated as present.
    pub present: BTreeSet<String>,
    /// History of every successful `replace` call.
    pub applied: Vec<(Vec<String>, Vec<Chain>, Offload)>,
    /// Active qdiscs by port.
    pub qdiscs: BTreeMap<String, QdiscSpec>,
    /// History of every qdisc apply (`Some`) or clear (`None`).
    pub qdisc_history: Vec<(String, Option<QdiscSpec>)>,
    /// Simulated qdisc stats returned by `qdisc_stats()`.
    pub simulated_stats: BTreeMap<String, Vec<QdiscStats>>,
}

impl Default for Simulated {
    fn default() -> Simulated {
        Simulated {
            hw_offload_supported: false,
            cake_supported: true,
            fail_replace: None,
            fail_forwarding: None,
            fail_qdisc: None,
            forwarding_enabled: false,
            runtime: Runtime::default(),
            leaves: BTreeMap::new(),
            present: BTreeSet::new(),
            applied: Vec::new(),
            qdiscs: BTreeMap::new(),
            qdisc_history: Vec::new(),
            simulated_stats: BTreeMap::new(),
        }
    }
}

impl Simulated {
    pub fn new(hw_offload_supported: bool) -> Simulated {
        Simulated { hw_offload_supported, ..Simulated::default() }
    }
}

impl Hardware for Simulated {
    fn replace(&mut self, short: &[String], chains: &[Chain]) -> io::Result<Offload> {
        if let Some(kind) = self.fail_replace {
            return Err(io::Error::from(kind));
        }
        let offload = if short.is_empty() {
            Offload::None
        } else if self.hw_offload_supported {
            Offload::Hardware
        } else {
            Offload::Software
        };
        self.applied.push((short.to_vec(), chains.to_vec(), offload));
        Ok(offload)
    }

    fn enable_forwarding(&mut self) -> io::Result<()> {
        if let Some(kind) = self.fail_forwarding {
            return Err(io::Error::from(kind));
        }
        self.forwarding_enabled = true;
        Ok(())
    }

    fn runtime(&mut self) -> Runtime {
        self.runtime.clone()
    }

    fn flow_ports(&self, policies: &[(String, String, bool)]) -> Vec<String> {
        let mut policy_ports = BTreeSet::new();
        for (from, to, _) in policies.iter().filter(|(.., may)| *may) {
            for port in [from, to] {
                if self.present.is_empty() || self.present.contains(port) {
                    policy_ports.insert(port.clone());
                }
            }
        }
        if policy_ports.len() < 2 {
            return Vec::new();
        }
        let mut out = BTreeSet::new();
        for port in policy_ports {
            for leaf in self.expand_port(&port) {
                out.insert(leaf);
            }
        }
        out.into_iter().collect()
    }

    fn expand_port(&self, port: &str) -> Vec<String> {
        if let Some(children) = self.leaves.get(port) { children.clone() } else { vec![port.to_string()] }
    }

    fn apply_qdisc(&mut self, port: &str, spec: &QdiscSpec) -> io::Result<String> {
        if let Some(kind) = self.fail_qdisc {
            return Err(io::Error::from(kind));
        }
        let (stored, name) = if matches!(spec, QdiscSpec::Cake { .. }) && !self.cake_supported {
            if let QdiscSpec::Cake { rate_bps: Some(bps), .. } = spec {
                (QdiscSpec::Tbf { rate_bps: *bps, burst_bytes: 0, limit_bytes: 0 }, "tbf")
            } else {
                (QdiscSpec::FqCodel { limit_pkts: None, memory_limit: None }, "fq_codel")
            }
        } else {
            let name = match spec {
                QdiscSpec::Cake { .. } => "cake",
                QdiscSpec::Tbf { .. } => "tbf",
                QdiscSpec::FqCodel { .. } => "fq_codel",
            };
            (spec.clone(), name)
        };
        self.qdiscs.insert(port.to_string(), stored.clone());
        self.qdisc_history.push((port.to_string(), Some(stored)));
        Ok(name.into())
    }

    fn clear_qdisc(&mut self, port: &str) -> io::Result<()> {
        if let Some(kind) = self.fail_qdisc {
            return Err(io::Error::from(kind));
        }
        self.qdiscs.remove(port);
        self.qdisc_history.push((port.to_string(), None));
        Ok(())
    }

    fn qdisc_stats(&mut self) -> BTreeMap<String, Vec<QdiscStats>> {
        self.simulated_stats.clone()
    }
}

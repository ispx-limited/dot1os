//! Hardware backend interface for firewall rules, flow offload, and forwarding (decision 0005).

use crate::Runtime;
use crate::nft::{self, Chain};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

pub use crate::nft::Offload;

/// Narrow interface between firewall policy compilation and the underlying OS or offload engine.
pub trait Hardware {
    /// Atomically replaces the active ruleset and flowtable, returning the offload mode in use.
    fn replace(&mut self, short: &[String], chains: &[Chain]) -> io::Result<Offload>;

    /// Turns IPv4 and IPv6 forwarding on once valid firewall rules are in place.
    fn enable_forwarding(&mut self) -> io::Result<()>;

    /// Reads live interface addresses and IPv6 neighbors needed for DNAT and pinholes.
    fn runtime(&mut self) -> Runtime;

    /// Expands accepted policy interfaces into leaf devices eligible for flowtable offload.
    fn flow_ports(&self, policies: &[(String, String, bool)]) -> Vec<String>;
}

/// Linux netlink `nftables` and `/proc/sys` backend.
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
}

/// In-memory simulated firewall backend for unit tests.
#[derive(Debug, Default)]
pub struct Simulated {
    pub hw_offload_supported: bool,
    pub fail_replace: Option<io::ErrorKind>,
    pub fail_forwarding: Option<io::ErrorKind>,
    pub forwarding_enabled: bool,
    pub runtime: Runtime,
    /// Optional map from logical port (for example `br1.10`) to leaf devices (`lan1`, `wlan0`).
    pub leaves: BTreeMap<String, Vec<String>>,
    /// Ports present in the simulated kernel. When empty, all policy ports are treated as present.
    pub present: BTreeSet<String>,
    /// History of every successful `replace` call.
    pub applied: Vec<(Vec<String>, Vec<Chain>, Offload)>,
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
            if let Some(children) = self.leaves.get(&port) {
                for child in children {
                    out.insert(child.clone());
                }
            } else {
                out.insert(port);
            }
        }
        out.into_iter().collect()
    }
}

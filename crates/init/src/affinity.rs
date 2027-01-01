//! Core-aware IRQ affinity steering and IRQ-aware RPS for physical network and
//! Wi-Fi devices. Runs in PID 1 so unprivileged managers keep no extra rights
//! and watches `RTMGRP_LINK` so dynamically created interfaces are tuned too.

use rustix::io::Errno;
use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType, bind, netlink, recv, socket_with};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::thread;

const RTMGRP_LINK: u32 = 1;

fn open_link_watcher() -> io::Result<OwnedFd> {
    let socket = socket_with(AddressFamily::NETLINK, SocketType::RAW, SocketFlags::CLOEXEC, None)?;
    bind(&socket, &netlink::SocketAddrNetlink::new(0, RTMGRP_LINK))?;
    Ok(socket)
}

/// Applies IRQ steering and RPS on boot and on subsequent link events.
pub(crate) fn watch() {
    let cpus = fs::read_to_string("/sys/devices/system/cpu/online").map_or_else(|_| vec![0], |s| online_cpu_ids(&s));
    if cpus.len() <= 1 {
        return;
    }
    let cpu_order = cpu_spread_order(Path::new("/sys/devices/system/cpu"), &cpus);
    // Bind before the initial scan so interfaces created during boot are not missed.
    let watcher = open_link_watcher();
    let mut state = State::default();
    let (sys_net, sys_wifi, proc_irq) =
        (Path::new("/sys/class/net"), Path::new("/sys/class/ieee80211"), Path::new("/proc/irq"));
    apply_in(sys_net, sys_wifi, proc_irq, &cpus, &cpu_order, &mut state);
    match watcher {
        Ok(socket) => {
            thread::spawn(move || {
                let mut buf = [0u8; 512];
                loop {
                    match recv(&socket, &mut buf[..], RecvFlags::empty()) {
                        Ok(_) | Err(Errno::NOBUFS | Errno::INTR) => {
                            apply_in(sys_net, sys_wifi, proc_irq, &cpus, &cpu_order, &mut state);
                        }
                        Err(error) => {
                            eprintln!("init: affinity watcher stopped: {error}");
                            break;
                        }
                    }
                }
            });
        }
        Err(error) => eprintln!("init: affinity watcher unavailable: {error}"),
    }
}

#[derive(Default)]
struct State {
    steered_irqs: BTreeMap<u32, usize>,
    pinned_irqs: BTreeSet<u32>,
    applied_rps: BTreeSet<u32>,
}

fn online_cpu_ids(text: &str) -> Vec<usize> {
    let mut ids = BTreeSet::new();
    for part in text.trim().split(',') {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>())
                    && b >= a
                {
                    for cpu in a..=b {
                        if cpu < 64 {
                            ids.insert(cpu);
                        }
                    }
                }
            }
            None => {
                if let Ok(cpu) = part.parse::<usize>()
                    && cpu < 64
                {
                    ids.insert(cpu);
                }
            }
        }
    }
    ids.into_iter().collect()
}

/// Orders online CPUs round-robin across physical `core_id`s so hardware IRQs
/// land on separate cores before sharing SMT threads on the same core.
fn cpu_spread_order(sys_cpu: &Path, cpus: &[usize]) -> Vec<usize> {
    let mut by_core: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &cpu in cpus {
        let core_id = fs::read_to_string(sys_cpu.join(format!("cpu{cpu}/topology/core_id")))
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(cpu);
        by_core.entry(core_id).or_default().push(cpu);
    }
    let max_depth = by_core.values().map(Vec::len).max().unwrap_or(0);
    let mut order = Vec::with_capacity(cpus.len());
    for depth in 0..max_depth {
        for members in by_core.values() {
            if let Some(&cpu) = members.get(depth) {
                order.push(cpu);
            }
        }
    }
    order
}

fn cpu_mask_hex(mask: u64) -> String {
    format!("{mask:x}")
}

fn link_basename(path: &Path) -> Option<String> {
    let target = fs::read_link(path).ok()?;
    target.file_name()?.to_str().map(str::to_owned)
}

fn action_matches_key(action: &str, key: &str) -> bool {
    let Some(rest) = action.strip_prefix(key) else {
        return false;
    };
    rest.is_empty() || matches!(rest.as_bytes()[0], b'-' | b':' | b'.' | b'_' | b'/')
}

struct NetDev {
    name: String,
    path: PathBuf,
}

struct PendingDevice {
    device_key: PathBuf,
    owner: Option<String>,
    specific_keys: Vec<String>,
    driver_key: Option<String>,
}

struct DiscoveredIrqs {
    ordered: Vec<u32>,
    by_iface: BTreeMap<String, BTreeSet<u32>>,
}

fn canonical_device_key(device_dir: &Path) -> PathBuf {
    fs::canonicalize(device_dir).unwrap_or_else(|_| device_dir.to_path_buf())
}

fn record_device(
    device_dir: &Path,
    iface_name: Option<&str>,
    by_device: &mut BTreeMap<PathBuf, BTreeSet<u32>>,
    pending: &mut Vec<PendingDevice>,
    by_iface: &mut BTreeMap<String, BTreeSet<u32>>,
) {
    let device_key = canonical_device_key(device_dir);
    let mut found_direct = false;
    let msi_dir = device_dir.join("msi_irqs");
    if msi_dir.is_dir() {
        if let Ok(entries) = fs::read_dir(&msi_dir) {
            for entry in entries.flatten() {
                if let Some(irq) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok())
                    && irq > 0
                {
                    by_device.entry(device_key.clone()).or_default().insert(irq);
                    found_direct = true;
                    if let Some(name) = iface_name {
                        by_iface.entry(name.to_owned()).or_default().insert(irq);
                    }
                }
            }
        }
    } else if let Some(irq) = fs::read_to_string(device_dir.join("irq")).ok().and_then(|s| s.trim().parse::<u32>().ok())
        && irq > 0
    {
        by_device.entry(device_key.clone()).or_default().insert(irq);
        found_direct = true;
        if let Some(name) = iface_name {
            by_iface.entry(name.to_owned()).or_default().insert(irq);
        }
    }

    // Devices with explicit `irq` or `msi_irqs` already identify their exact IRQs;
    // falling back to a shared driver name can mix in sibling devices' IRQs.
    if found_direct {
        return;
    }

    let mut specific_keys = Vec::new();
    if let Some(dev_name) = link_basename(device_dir)
        && !dev_name.is_empty()
    {
        specific_keys.push(dev_name);
    }
    if let Some(name) = iface_name
        && !name.is_empty()
        && !specific_keys.iter().any(|existing| existing == name)
    {
        specific_keys.push(name.to_owned());
    }
    let driver_key = link_basename(&device_dir.join("driver")).filter(|k| !k.is_empty());
    if !specific_keys.is_empty() || driver_key.is_some() {
        pending.push(PendingDevice { device_key, owner: iface_name.map(str::to_owned), specific_keys, driver_key });
    }
}

fn is_switch_user_port(iface: &Path) -> bool {
    fs::read_to_string(iface.join("phys_switch_id")).is_ok_and(|s| !s.trim().is_empty())
}

fn discover_device_irqs(netdevs: &[NetDev], sys_ieee80211: &Path, proc_irq: &Path) -> DiscoveredIrqs {
    let mut by_device: BTreeMap<PathBuf, BTreeSet<u32>> = BTreeMap::new();
    let mut by_iface: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    let mut pending = Vec::new();

    for netdev in netdevs {
        let device = netdev.path.join("device");
        if !device.exists() || is_switch_user_port(&netdev.path) {
            continue;
        }
        record_device(&device, Some(&netdev.name), &mut by_device, &mut pending, &mut by_iface);
    }

    if let Ok(entries) = fs::read_dir(sys_ieee80211) {
        for entry in entries.flatten() {
            let device = entry.path().join("device");
            if !device.exists() {
                continue;
            }
            record_device(&device, None, &mut by_device, &mut pending, &mut by_iface);
        }
    }

    if !pending.is_empty()
        && let Ok(entries) = fs::read_dir(proc_irq)
    {
        let mut actions = Vec::new();
        for entry in entries.flatten() {
            let Some(irq) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
            if irq == 0 {
                continue;
            }
            let Ok(children) = fs::read_dir(entry.path()) else { continue };
            for child in children.flatten() {
                if !child.file_type().is_ok_and(|ft| ft.is_dir()) {
                    continue;
                }
                if let Some(action) = child.file_name().to_str().map(str::to_owned) {
                    actions.push((irq, action));
                }
            }
        }

        for dev in &pending {
            let mut matched = false;
            for (irq, action) in &actions {
                if dev.specific_keys.iter().any(|key| action_matches_key(action, key)) {
                    matched = true;
                    by_device.entry(dev.device_key.clone()).or_default().insert(*irq);
                    if let Some(owner) = &dev.owner {
                        by_iface.entry(owner.clone()).or_default().insert(*irq);
                    }
                }
            }
            if !matched && let Some(driver) = &dev.driver_key {
                for (irq, action) in &actions {
                    if action_matches_key(action, driver) {
                        by_device.entry(dev.device_key.clone()).or_default().insert(*irq);
                        if let Some(owner) = &dev.owner {
                            by_iface.entry(owner.clone()).or_default().insert(*irq);
                        }
                    }
                }
            }
        }
    }

    // Interleave IRQs round-robin across devices so a single multi-IRQ device
    // does not consume every physical core before another device gets one.
    let mut groups: Vec<Vec<u32>> =
        by_device.into_values().filter(|irqs| !irqs.is_empty()).map(|irqs| irqs.into_iter().collect()).collect();
    groups.sort_by_key(|group| group[0]);
    let max_depth = groups.iter().map(Vec::len).max().unwrap_or(0);
    let mut ordered = Vec::new();
    let mut seen = BTreeSet::new();
    for depth in 0..max_depth {
        for group in &groups {
            if let Some(&irq) = group.get(depth)
                && seen.insert(irq)
            {
                ordered.push(irq);
            }
        }
    }

    DiscoveredIrqs { ordered, by_iface }
}

fn parse_hex_mask_first_cpu(text: &str) -> Option<usize> {
    let last = text.trim().rsplit(',').next()?.trim();
    let mask = u64::from_str_radix(last, 16).ok()?;
    (mask != 0).then(|| mask.trailing_zeros() as usize)
}

fn pinned_irq_cpu(proc_irq: &Path, irq: u32, cpu_order: &[usize]) -> usize {
    let dir = proc_irq.join(irq.to_string());
    if let Ok(text) = fs::read_to_string(dir.join("effective_affinity_list"))
        && let Some(&cpu) = online_cpu_ids(&text).first()
    {
        return cpu;
    }
    if let Ok(text) = fs::read_to_string(dir.join("effective_affinity"))
        && let Some(cpu) = parse_hex_mask_first_cpu(&text)
    {
        return cpu;
    }
    if let Ok(text) = fs::read_to_string(dir.join("smp_affinity_list"))
        && let Some(&cpu) = online_cpu_ids(&text).first()
    {
        return cpu;
    }
    if let Ok(text) = fs::read_to_string(dir.join("smp_affinity"))
        && let Some(cpu) = parse_hex_mask_first_cpu(&text)
    {
        return cpu;
    }
    cpu_order[0]
}

fn pick_least_loaded_cpu(cpu_order: &[usize], steered: &BTreeMap<u32, usize>) -> Option<usize> {
    cpu_order.iter().copied().min_by_key(|&candidate| steered.values().filter(|&&c| c == candidate).count())
}

fn steer_irqs_in(
    proc_irq: &Path,
    cpu_order: &[usize],
    irqs: &[u32],
    steered: &mut BTreeMap<u32, usize>,
    pinned: &mut BTreeSet<u32>,
) {
    if cpu_order.is_empty() {
        return;
    }
    steered.retain(|irq, _| proc_irq.join(irq.to_string()).is_dir());
    pinned.retain(|irq| proc_irq.join(irq.to_string()).is_dir());

    let new_irqs: Vec<u32> = irqs.iter().copied().filter(|irq| !steered.contains_key(irq)).collect();
    if new_irqs.is_empty() {
        return;
    }

    let mut placed_now = Vec::new();
    let mut saw_pinned = false;
    for &irq in &new_irqs {
        let Some(cpu) = pick_least_loaded_cpu(cpu_order, steered) else { break };
        let mask = cpu_mask_hex(1u64 << cpu);
        if fs::write(proc_irq.join(format!("{irq}/smp_affinity")), mask).is_ok() {
            steered.insert(irq, cpu);
            placed_now.push(irq);
        } else {
            let actual = pinned_irq_cpu(proc_irq, irq, cpu_order);
            steered.insert(irq, actual);
            pinned.insert(irq);
            saw_pinned = true;
        }
    }

    // If any IRQ in this batch could not be migrated, re-place the movable IRQs
    // from this same batch around the pinned IRQ's actual CPU.
    if saw_pinned && !placed_now.is_empty() {
        for &irq in &placed_now {
            steered.remove(&irq);
        }
        for &irq in &placed_now {
            let Some(cpu) = pick_least_loaded_cpu(cpu_order, steered) else { break };
            let mask = cpu_mask_hex(1u64 << cpu);
            if fs::write(proc_irq.join(format!("{irq}/smp_affinity")), mask).is_ok() {
                steered.insert(irq, cpu);
            } else {
                let actual = pinned_irq_cpu(proc_irq, irq, cpu_order);
                steered.insert(irq, actual);
                pinned.insert(irq);
            }
        }
    }
}

/// Steers newly discovered network and Wi-Fi IRQs across physical cores first,
/// then sets single-queue physical NIC RPS masks to exclude each interface's
/// assigned IRQ CPU. Tracks applied IRQs and `ifindex` values so manual
/// overrides are preserved.
fn apply_in(
    sys_net: &Path,
    sys_ieee80211: &Path,
    proc_irq: &Path,
    cpus: &[usize],
    cpu_order: &[usize],
    state: &mut State,
) {
    if cpus.len() <= 1 {
        return;
    }
    // Snapshot sys_net once so a netdev created mid-pass waits for the next
    // RTM_NEWLINK wakeup instead of being configured with missing IRQ metadata.
    let Ok(entries) = fs::read_dir(sys_net) else { return };
    let netdevs: Vec<NetDev> = entries
        .flatten()
        .filter_map(|entry| Some(NetDev { name: entry.file_name().to_str()?.to_owned(), path: entry.path() }))
        .collect();

    let discovered = discover_device_irqs(&netdevs, sys_ieee80211, proc_irq);
    steer_irqs_in(proc_irq, cpu_order, &discovered.ordered, &mut state.steered_irqs, &mut state.pinned_irqs);

    let all_mask = cpus.iter().fold(0u64, |mask, &cpu| mask | (1u64 << cpu));
    let mut present = BTreeSet::new();
    for netdev in &netdevs {
        let iface = &netdev.path;
        let ifindex = fs::read_to_string(iface.join("ifindex")).ok().and_then(|s| s.trim().parse::<u32>().ok());
        if let Some(index) = ifindex {
            present.insert(index);
            if state.applied_rps.contains(&index) {
                continue;
            }
        }
        if !iface.join("device").exists() {
            continue;
        }
        let Ok(queues) = fs::read_dir(iface.join("queues")) else { continue };
        let mut single = None;
        let mut many = false;
        for queue in queues.flatten() {
            if queue.file_name().as_encoded_bytes().starts_with(b"rx-") {
                if single.is_some() {
                    many = true;
                    break;
                }
                single = Some(queue.path());
            }
        }
        if many {
            continue;
        }
        let Some(q) = single else { continue };
        let exclude = discovered.by_iface.get(&netdev.name).map_or(0u64, |irqs| {
            irqs.iter().filter_map(|irq| state.steered_irqs.get(irq)).fold(0u64, |mask, &cpu| mask | (1u64 << cpu))
        });
        let rps_mask = if exclude != 0 && (all_mask & !exclude) != 0 { all_mask & !exclude } else { all_mask & !1 };
        if rps_mask == 0 {
            continue;
        }
        let hex = cpu_mask_hex(rps_mask);
        if fs::write(q.join("rps_cpus"), hex).is_ok()
            && let Some(index) = ifindex
        {
            state.applied_rps.insert(index);
        }
    }
    state.applied_rps.retain(|id| present.contains(id));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn temp_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("dot1os-affinity-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_cpu_topology(sys_cpu: &Path, mapping: &[(usize, usize)]) {
        for &(cpu, core_id) in mapping {
            let dir = sys_cpu.join(format!("cpu{cpu}/topology"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("core_id"), core_id.to_string()).unwrap();
        }
    }

    fn mk_irq(proc_irq: &Path, irq: u32, action: &str) {
        let dir = proc_irq.join(irq.to_string());
        fs::create_dir_all(dir.join(action)).unwrap();
        fs::write(dir.join("smp_affinity"), "f").unwrap();
    }

    fn mk_net_dir(sys_net: &Path, name: &str, ifindex: Option<u32>, device: bool, rx: &[&str]) {
        let dir = sys_net.join(name);
        fs::create_dir_all(dir.join("queues")).unwrap();
        if let Some(index) = ifindex {
            fs::write(dir.join("ifindex"), index.to_string()).unwrap();
        }
        if device {
            fs::create_dir_all(dir.join("device")).unwrap();
        }
        for q in rx {
            let qdir = dir.join("queues").join(q);
            fs::create_dir_all(&qdir).unwrap();
            fs::write(qdir.join("rps_cpus"), "0").unwrap();
        }
    }

    fn mk_net_link(sys_net: &Path, name: &str, ifindex: u32, dev_target: &Path, switch_port: bool) {
        let dir = sys_net.join(name);
        fs::create_dir_all(dir.join("queues/rx-0")).unwrap();
        fs::write(dir.join("ifindex"), ifindex.to_string()).unwrap();
        fs::write(dir.join("queues/rx-0/rps_cpus"), "0").unwrap();
        symlink(dev_target, dir.join("device")).unwrap();
        if switch_port {
            fs::write(dir.join("phys_switch_id"), "1\n").unwrap();
        }
    }

    #[test]
    fn online_cpu_ids_and_core_first_ordering() {
        assert_eq!(online_cpu_ids("0"), vec![0]);
        assert_eq!(online_cpu_ids("0-3\n"), vec![0, 1, 2, 3]);
        assert_eq!(online_cpu_ids("0,2-3"), vec![0, 2, 3]);
        assert_eq!(online_cpu_ids("0-63").len(), 64);

        let root = temp_root("topo");
        let smt = root.join("smt");
        write_cpu_topology(&smt, &[(0, 0), (1, 0), (2, 1), (3, 1)]);
        assert_eq!(cpu_spread_order(&smt, &[0, 1, 2, 3]), vec![0, 2, 1, 3]);

        let quad = root.join("quad");
        write_cpu_topology(&quad, &[(0, 0), (1, 1), (2, 2), (3, 3)]);
        assert_eq!(cpu_spread_order(&quad, &[0, 1, 2, 3]), vec![0, 1, 2, 3]);

        assert_eq!(cpu_spread_order(&root.join("missing"), &[0, 1, 2, 3]), vec![0, 1, 2, 3]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn enable_rps_targets_only_single_queue_physical_nics() {
        let root = temp_root("rps");
        let sys_net = root.join("sys/class/net");
        let sys_wifi = root.join("sys/class/ieee80211");
        let proc_irq = root.join("proc/irq");
        fs::create_dir_all(&sys_wifi).unwrap();
        fs::create_dir_all(&proc_irq).unwrap();

        mk_net_dir(&sys_net, "single", None, true, &["rx-0"]);
        mk_net_dir(&sys_net, "multi", None, true, &["rx-0", "rx-1"]);
        mk_net_dir(&sys_net, "virtual", None, false, &["rx-0"]);

        apply_in(&sys_net, &sys_wifi, &proc_irq, &[0], &[0], &mut State::default());
        assert_eq!(fs::read_to_string(sys_net.join("single/queues/rx-0/rps_cpus")).unwrap(), "0");

        let cpus4 = vec![0, 1, 2, 3];
        apply_in(&sys_net, &sys_wifi, &proc_irq, &cpus4, &cpus4, &mut State::default());
        assert_eq!(fs::read_to_string(sys_net.join("single/queues/rx-0/rps_cpus")).unwrap(), "e");
        assert_eq!(fs::read_to_string(sys_net.join("multi/queues/rx-0/rps_cpus")).unwrap(), "0");
        assert_eq!(fs::read_to_string(sys_net.join("multi/queues/rx-1/rps_cpus")).unwrap(), "0");
        assert_eq!(fs::read_to_string(sys_net.join("virtual/queues/rx-0/rps_cpus")).unwrap(), "0");

        let cpus64 = online_cpu_ids("0-63");
        apply_in(&sys_net, &sys_wifi, &proc_irq, &cpus64, &cpus64, &mut State::default());
        assert_eq!(fs::read_to_string(sys_net.join("single/queues/rx-0/rps_cpus")).unwrap(), "fffffffffffffffe");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn steers_ethernet_and_two_wifi_irqs_across_cores_and_aligns_rps() {
        let root = temp_root("steer");
        let sys_cpu = root.join("sys/devices/system/cpu");
        let sys_net = root.join("sys/class/net");
        let sys_wifi = root.join("sys/class/ieee80211");
        let proc_irq = root.join("proc/irq");
        let devs = root.join("devices");
        fs::create_dir_all(&sys_net).unwrap();
        fs::create_dir_all(&sys_wifi).unwrap();
        fs::create_dir_all(&proc_irq).unwrap();

        write_cpu_topology(&sys_cpu, &[(0, 0), (1, 0), (2, 1), (3, 1)]);
        let cpus = vec![0, 1, 2, 3];
        let order = cpu_spread_order(&sys_cpu, &cpus);
        assert_eq!(order, vec![0, 2, 1, 3]);

        // Platform Ethernet matched via device node name.
        let eth_dev = devs.join("10000000.ethernet");
        let eth_drv = devs.join("drivers/eth_soc");
        fs::create_dir_all(&eth_dev).unwrap();
        fs::create_dir_all(&eth_drv).unwrap();
        symlink(&eth_drv, eth_dev.join("driver")).unwrap();
        mk_net_link(&sys_net, "eth0", 2, &eth_dev, false);
        mk_irq(&proc_irq, 19, "10000000.ethernet");

        // Second platform Ethernet matched via driver prefix (e.g., driver_name-0.0).
        let eth2_dev = devs.join("20000000.ethernet");
        let eth2_drv = devs.join("drivers/eth_plat");
        fs::create_dir_all(&eth2_dev).unwrap();
        fs::create_dir_all(&eth2_drv).unwrap();
        symlink(&eth2_drv, eth2_dev.join("driver")).unwrap();
        mk_net_link(&sys_net, "eth2", 3, &eth2_dev, false);
        mk_irq(&proc_irq, 23, "eth_plat-0.0");

        // Switch user port: gets RPS, does not steer the switch MDIO IRQ.
        let sw_dev = devs.join("mdio-bus:1f");
        let sw_drv = devs.join("drivers/switch_mdio");
        fs::create_dir_all(&sw_dev).unwrap();
        fs::create_dir_all(&sw_drv).unwrap();
        symlink(&sw_drv, sw_dev.join("driver")).unwrap();
        mk_net_link(&sys_net, "lan1", 4, &sw_dev, true);
        mk_irq(&proc_irq, 20, "switch0");

        // Unrelated serial IRQ must stay untouched.
        mk_irq(&proc_irq, 18, "ttyS0");

        // Virtual bridge must stay at rps_cpus=0.
        mk_net_dir(&sys_net, "br1", Some(10), false, &["rx-0"]);

        // Two PCIe Wi-Fi radios sharing one driver, already bound at boot before wireless netdevs appear.
        let radio0 = devs.join("0000:01:00.0");
        let radio1 = devs.join("0000:02:00.0");
        let wifi_drv = devs.join("drivers/wifi_drv");
        fs::create_dir_all(&radio0).unwrap();
        fs::create_dir_all(&radio1).unwrap();
        fs::create_dir_all(&wifi_drv).unwrap();
        symlink(&wifi_drv, radio0.join("driver")).unwrap();
        symlink(&wifi_drv, radio1.join("driver")).unwrap();
        fs::write(radio0.join("irq"), "25\n").unwrap();
        fs::write(radio1.join("irq"), "26\n").unwrap();
        fs::create_dir_all(sys_wifi.join("phy0")).unwrap();
        fs::create_dir_all(sys_wifi.join("phy1")).unwrap();
        symlink(&radio0, sys_wifi.join("phy0/device")).unwrap();
        symlink(&radio1, sys_wifi.join("phy1/device")).unwrap();
        mk_irq(&proc_irq, 25, "wifi_drv");
        mk_irq(&proc_irq, 26, "wifi_drv");

        let mut state = State::default();
        apply_in(&sys_net, &sys_wifi, &proc_irq, &cpus, &order, &mut state);

        // Spread order is [0, 2, 1, 3] across IRQs 19, 23, 25, 26.
        assert_eq!(fs::read_to_string(proc_irq.join("19/smp_affinity")).unwrap(), "1");
        assert_eq!(fs::read_to_string(proc_irq.join("23/smp_affinity")).unwrap(), "4");
        assert_eq!(fs::read_to_string(proc_irq.join("25/smp_affinity")).unwrap(), "2");
        assert_eq!(fs::read_to_string(proc_irq.join("26/smp_affinity")).unwrap(), "8");
        assert_eq!(fs::read_to_string(proc_irq.join("20/smp_affinity")).unwrap(), "f");
        assert_eq!(fs::read_to_string(proc_irq.join("18/smp_affinity")).unwrap(), "f");

        assert_eq!(fs::read_to_string(sys_net.join("eth0/queues/rx-0/rps_cpus")).unwrap(), "e");
        assert_eq!(fs::read_to_string(sys_net.join("eth2/queues/rx-0/rps_cpus")).unwrap(), "b");
        assert_eq!(fs::read_to_string(sys_net.join("lan1/queues/rx-0/rps_cpus")).unwrap(), "e");
        assert_eq!(fs::read_to_string(sys_net.join("br1/queues/rx-0/rps_cpus")).unwrap(), "0");

        // Simulate manual overrides.
        fs::write(sys_net.join("eth0/queues/rx-0/rps_cpus"), "4").unwrap();
        fs::write(proc_irq.join("19/smp_affinity"), "8").unwrap();

        // Dynamically created Wi-Fi netdevs appear after boot.
        mk_net_link(&sys_net, "wifi2", 8, &radio0, false);
        mk_net_link(&sys_net, "wifi1", 9, &radio1, false);
        apply_in(&sys_net, &sys_wifi, &proc_irq, &cpus, &order, &mut state);

        assert_eq!(fs::read_to_string(sys_net.join("wifi2/queues/rx-0/rps_cpus")).unwrap(), "d");
        assert_eq!(fs::read_to_string(sys_net.join("wifi1/queues/rx-0/rps_cpus")).unwrap(), "7");
        assert_eq!(fs::read_to_string(sys_net.join("eth0/queues/rx-0/rps_cpus")).unwrap(), "4");
        assert_eq!(fs::read_to_string(proc_irq.join("19/smp_affinity")).unwrap(), "8");

        // Deleting and recreating wifi1 with a new ifindex reapplies RPS.
        fs::remove_dir_all(sys_net.join("wifi1")).unwrap();
        apply_in(&sys_net, &sys_wifi, &proc_irq, &cpus, &order, &mut state);
        assert!(!state.applied_rps.contains(&9));

        mk_net_link(&sys_net, "wifi1", 11, &radio1, false);
        apply_in(&sys_net, &sys_wifi, &proc_irq, &cpus, &order, &mut state);
        assert_eq!(fs::read_to_string(sys_net.join("wifi1/queues/rx-0/rps_cpus")).unwrap(), "7");
        assert!(state.applied_rps.contains(&11));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn steers_two_core_router_and_msi_irqs() {
        let root = temp_root("msi");
        let sys_net = root.join("sys/class/net");
        let sys_wifi = root.join("sys/class/ieee80211");
        let proc_irq = root.join("proc/irq");
        let devs = root.join("devices");
        fs::create_dir_all(&sys_net).unwrap();
        fs::create_dir_all(&sys_wifi).unwrap();
        fs::create_dir_all(&proc_irq).unwrap();

        let eth_dev = devs.join("eth_a");
        let wifi_dev = devs.join("0000:01:00.0");
        fs::create_dir_all(&eth_dev).unwrap();
        fs::create_dir_all(wifi_dev.join("msi_irqs")).unwrap();
        fs::write(eth_dev.join("irq"), "30\n").unwrap();
        fs::write(wifi_dev.join("msi_irqs/42"), "").unwrap();

        mk_net_link(&sys_net, "eth0", 2, &eth_dev, false);
        mk_net_link(&sys_net, "wifi1", 5, &wifi_dev, false);
        mk_irq(&proc_irq, 30, "eth_a");
        mk_irq(&proc_irq, 42, "wifi_msi");

        let cpus = vec![0, 1];
        let mut state = State::default();
        apply_in(&sys_net, &sys_wifi, &proc_irq, &cpus, &cpus, &mut state);

        assert_eq!(fs::read_to_string(proc_irq.join("30/smp_affinity")).unwrap(), "1");
        assert_eq!(fs::read_to_string(proc_irq.join("42/smp_affinity")).unwrap(), "2");
        assert_eq!(fs::read_to_string(sys_net.join("eth0/queues/rx-0/rps_cpus")).unwrap(), "2");
        assert_eq!(fs::read_to_string(sys_net.join("wifi1/queues/rx-0/rps_cpus")).unwrap(), "1");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn interleaves_multi_irq_ethernet_and_wifi_across_physical_cores() {
        let root = temp_root("interleave");
        let sys_cpu = root.join("sys/devices/system/cpu");
        let sys_net = root.join("sys/class/net");
        let sys_wifi = root.join("sys/class/ieee80211");
        let proc_irq = root.join("proc/irq");
        let devs = root.join("devices");
        fs::create_dir_all(&sys_net).unwrap();
        fs::create_dir_all(&sys_wifi).unwrap();
        fs::create_dir_all(&proc_irq).unwrap();

        write_cpu_topology(&sys_cpu, &[(0, 0), (1, 0), (2, 1), (3, 1)]);
        let cpus = vec![0, 1, 2, 3];
        let order = cpu_spread_order(&sys_cpu, &cpus);
        assert_eq!(order, vec![0, 2, 1, 3]);

        // Ethernet device with two driver-matched IRQs (23 active, 24 secondary).
        let eth_dev = devs.join("1fb50000.ethernet");
        let eth_drv = devs.join("drivers/eth_plat");
        fs::create_dir_all(&eth_dev).unwrap();
        fs::create_dir_all(&eth_drv).unwrap();
        symlink(&eth_drv, eth_dev.join("driver")).unwrap();
        mk_net_link(&sys_net, "eth0", 2, &eth_dev, false);
        mk_irq(&proc_irq, 23, "eth_plat-0.0");
        mk_irq(&proc_irq, 24, "eth_plat-1.0");

        // Switch user port: gets RPS, does not steer a switch IRQ.
        let sw_dev = devs.join("1fb58000.ethernet-switch");
        fs::create_dir_all(&sw_dev).unwrap();
        mk_net_link(&sys_net, "lan1", 3, &sw_dev, true);

        // Dual-band Wi-Fi device with one MSI IRQ (28) shared by phy0/phy1/wifi1/wifi2.
        let wifi_dev = devs.join("0000:01:00.0");
        fs::create_dir_all(wifi_dev.join("msi_irqs")).unwrap();
        fs::write(wifi_dev.join("msi_irqs/28"), "").unwrap();
        fs::create_dir_all(sys_wifi.join("phy0")).unwrap();
        fs::create_dir_all(sys_wifi.join("phy1")).unwrap();
        symlink(&wifi_dev, sys_wifi.join("phy0/device")).unwrap();
        symlink(&wifi_dev, sys_wifi.join("phy1/device")).unwrap();
        mk_net_link(&sys_net, "wifi1", 8, &wifi_dev, false);
        mk_net_link(&sys_net, "wifi2", 9, &wifi_dev, false);
        mk_irq(&proc_irq, 28, "wifi_msi");

        let mut state = State::default();
        apply_in(&sys_net, &sys_wifi, &proc_irq, &cpus, &order, &mut state);

        // Interleaved order [23, 28, 24] onto spread order [0, 2, 1, 3].
        assert_eq!(fs::read_to_string(proc_irq.join("23/smp_affinity")).unwrap(), "1");
        assert_eq!(fs::read_to_string(proc_irq.join("28/smp_affinity")).unwrap(), "4");
        assert_eq!(fs::read_to_string(proc_irq.join("24/smp_affinity")).unwrap(), "2");

        // eth0 excludes CPUs 0 and 1 (mask 0x3 -> 0xc), wifi1/wifi2 exclude CPU 2 (0x4 -> 0xb).
        assert_eq!(fs::read_to_string(sys_net.join("eth0/queues/rx-0/rps_cpus")).unwrap(), "c");
        assert_eq!(fs::read_to_string(sys_net.join("lan1/queues/rx-0/rps_cpus")).unwrap(), "e");
        assert_eq!(fs::read_to_string(sys_net.join("wifi1/queues/rx-0/rps_cpus")).unwrap(), "b");
        assert_eq!(fs::read_to_string(sys_net.join("wifi2/queues/rx-0/rps_cpus")).unwrap(), "b");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn steers_movable_irqs_away_from_unsteerable_msi_irq() {
        let root = temp_root("unsteerable");
        let sys_cpu = root.join("sys/devices/system/cpu");
        let sys_net = root.join("sys/class/net");
        let sys_wifi = root.join("sys/class/ieee80211");
        let proc_irq = root.join("proc/irq");
        let devs = root.join("devices");
        fs::create_dir_all(&sys_net).unwrap();
        fs::create_dir_all(&sys_wifi).unwrap();
        fs::create_dir_all(&proc_irq).unwrap();

        write_cpu_topology(&sys_cpu, &[(0, 0), (1, 0), (2, 1), (3, 1)]);
        let cpus = vec![0, 1, 2, 3];
        let order = cpu_spread_order(&sys_cpu, &cpus);
        assert_eq!(order, vec![0, 2, 1, 3]);

        // Ethernet device with two steerable driver-matched IRQs (23 active, 24 secondary).
        let eth_dev = devs.join("1fb50000.ethernet");
        let eth_drv = devs.join("drivers/eth_plat");
        fs::create_dir_all(&eth_dev).unwrap();
        fs::create_dir_all(&eth_drv).unwrap();
        symlink(&eth_drv, eth_dev.join("driver")).unwrap();
        mk_net_link(&sys_net, "eth0", 2, &eth_dev, false);
        mk_irq(&proc_irq, 23, "eth_plat-0.0");
        mk_irq(&proc_irq, 24, "eth_plat-1.0");

        // Switch user port: gets RPS, does not steer a switch IRQ.
        let sw_dev = devs.join("1fb58000.ethernet-switch");
        fs::create_dir_all(&sw_dev).unwrap();
        mk_net_link(&sys_net, "lan1", 3, &sw_dev, true);

        // Dual-band Wi-Fi device with one unsteerable MSI IRQ (28) pinned on CPU 0.
        let wifi_dev = devs.join("0000:01:00.0");
        fs::create_dir_all(wifi_dev.join("msi_irqs")).unwrap();
        fs::write(wifi_dev.join("msi_irqs/28"), "").unwrap();
        fs::create_dir_all(sys_wifi.join("phy0")).unwrap();
        fs::create_dir_all(sys_wifi.join("phy1")).unwrap();
        symlink(&wifi_dev, sys_wifi.join("phy0/device")).unwrap();
        symlink(&wifi_dev, sys_wifi.join("phy1/device")).unwrap();
        mk_net_link(&sys_net, "wifi1", 8, &wifi_dev, false);
        mk_net_link(&sys_net, "wifi2", 9, &wifi_dev, false);
        let irq28 = proc_irq.join("28");
        fs::create_dir_all(irq28.join("wifi_msi")).unwrap();
        // Make smp_affinity a directory so writes fail even when running as root.
        fs::create_dir_all(irq28.join("smp_affinity")).unwrap();
        fs::write(irq28.join("effective_affinity"), "0\n").unwrap();
        fs::write(irq28.join("effective_affinity_list"), "").unwrap();
        fs::write(irq28.join("smp_affinity_list"), "0-3\n").unwrap();

        let mut state = State::default();
        apply_in(&sys_net, &sys_wifi, &proc_irq, &cpus, &order, &mut state);

        assert!(state.pinned_irqs.contains(&28));
        assert_eq!(state.steered_irqs.get(&28), Some(&0));
        assert_eq!(fs::read_to_string(proc_irq.join("23/smp_affinity")).unwrap(), "4");
        assert_eq!(fs::read_to_string(proc_irq.join("24/smp_affinity")).unwrap(), "2");

        // eth0 excludes CPUs 2 and 1 (mask 0x6 -> 0x9); wifi1/wifi2 exclude CPU 0 (0x1 -> 0xe).
        assert_eq!(fs::read_to_string(sys_net.join("eth0/queues/rx-0/rps_cpus")).unwrap(), "9");
        assert_eq!(fs::read_to_string(sys_net.join("lan1/queues/rx-0/rps_cpus")).unwrap(), "e");
        assert_eq!(fs::read_to_string(sys_net.join("wifi1/queues/rx-0/rps_cpus")).unwrap(), "e");
        assert_eq!(fs::read_to_string(sys_net.join("wifi2/queues/rx-0/rps_cpus")).unwrap(), "e");

        // Manual overrides on movable IRQ 23 and eth0 RPS must survive subsequent passes.
        fs::write(proc_irq.join("23/smp_affinity"), "8").unwrap();
        fs::write(sys_net.join("eth0/queues/rx-0/rps_cpus"), "3").unwrap();
        apply_in(&sys_net, &sys_wifi, &proc_irq, &cpus, &order, &mut state);
        assert_eq!(fs::read_to_string(proc_irq.join("23/smp_affinity")).unwrap(), "8");
        assert_eq!(fs::read_to_string(sys_net.join("eth0/queues/rx-0/rps_cpus")).unwrap(), "3");

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn open_link_watcher_sets_cloexec() {
        let fd = open_link_watcher().unwrap();
        assert!(rustix::io::fcntl_getfd(&fd).unwrap().contains(rustix::io::FdFlags::CLOEXEC));
    }
}

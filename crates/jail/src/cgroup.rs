//! cgroup v2 limits for app containers (decision 0039).

use rustix::mount::{MountFlags, mount};
use rustix::process::{Pid, Signal, kill_process};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const CGROUP_ROOT: &str = "/sys/fs/cgroup";
const APPS_GROUP: &str = "/sys/fs/cgroup/dot1os-apps";
const DEFAULT_APP_MEM_BYTES: u64 = 8 * 1024 * 1024;
const DEFAULT_TOTAL_MEM_BYTES: u64 = 64 * 1024 * 1024;
const DEFAULT_PIDS_MAX: u32 = 64;

fn write_text(path: &Path, text: &str) -> io::Result<()> {
    fs::write(path, text)
}

fn ensure_mounted() {
    let probe = Path::new(CGROUP_ROOT).join("cgroup.controllers");
    if probe.exists() {
        return;
    }
    let _ = fs::create_dir_all(CGROUP_ROOT);
    let _ = mount("none", CGROUP_ROOT, "cgroup2", MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC, None);
}

/// Ensures the parent cgroup for all apps exists with memory, cpu and pids enabled.
pub fn ensure_parent(total_memory_kib: i64) -> io::Result<PathBuf> {
    ensure_mounted();
    let root = Path::new(CGROUP_ROOT);
    if !root.join("cgroup.controllers").exists() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "cgroup v2 is not available"));
    }
    // cgroup v2 forbids enabling subtree controllers when the root cgroup holds processes.
    // Move existing root processes into a sibling `dot1os-sys` cgroup before enabling them.
    if write_text(&root.join("cgroup.subtree_control"), "+memory +cpu +pids").is_err() {
        let sys_group = root.join("dot1os-sys");
        if fs::create_dir_all(&sys_group).is_ok()
            && let Ok(procs) = fs::read_to_string(root.join("cgroup.procs"))
        {
            for pid in procs.lines() {
                let _ = write_text(&sys_group.join("cgroup.procs"), pid.trim());
            }
        }
        let _ = write_text(&root.join("cgroup.subtree_control"), "+memory +cpu +pids");
    }
    let parent = PathBuf::from(APPS_GROUP);
    fs::create_dir_all(&parent)?;
    let _ = write_text(&parent.join("cgroup.subtree_control"), "+memory +cpu +pids");
    let limit = if total_memory_kib > 0 { (total_memory_kib as u64) * 1024 } else { DEFAULT_TOTAL_MEM_BYTES };
    let _ = write_text(&parent.join("memory.max"), &limit.to_string());
    let _ = write_text(&parent.join("memory.oom.group"), "1");
    Ok(parent)
}

/// One cgroup v2 directory per running execution unit.
pub struct AppCgroup {
    path: PathBuf,
}

impl AppCgroup {
    /// Creates and configures a cgroup under `/sys/fs/cgroup/dot1os-apps/<id>`.
    pub fn create(id: &str, mem_kib: i64, cpu_pct: i64, pids_max: u32) -> io::Result<AppCgroup> {
        let safe_id: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        if safe_id.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty cgroup name"));
        }
        let parent = ensure_parent(0)?;
        let path = parent.join(safe_id);
        let _ = fs::remove_dir(&path);
        fs::create_dir_all(&path)?;

        let mem_bytes = if mem_kib > 0 { (mem_kib as u64) * 1024 } else { DEFAULT_APP_MEM_BYTES };
        let _ = write_text(&path.join("memory.max"), &mem_bytes.to_string());
        let _ = write_text(&path.join("memory.swap.max"), "0");
        let _ = write_text(&path.join("memory.oom.group"), "1");

        let pids = if pids_max > 0 { pids_max } else { DEFAULT_PIDS_MAX };
        let _ = write_text(&path.join("pids.max"), &pids.to_string());

        if (1..=100).contains(&cpu_pct) {
            let quota = (cpu_pct as u64) * 1000;
            let _ = write_text(&path.join("cpu.max"), &format!("{quota} 100000"));
        }
        Ok(AppCgroup { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Moves `pid` into this cgroup and raises its OOM score so apps stop before managers.
    pub fn add_pid(&self, pid: u32) -> io::Result<()> {
        write_text(&self.path.join("cgroup.procs"), &pid.to_string())?;
        let _ = fs::write(format!("/proc/{pid}/oom_score_adj"), "500");
        Ok(())
    }

    /// Current memory usage in bytes, if readable.
    pub fn memory_current(&self) -> Option<u64> {
        fs::read_to_string(self.path.join("memory.current")).ok()?.trim().parse().ok()
    }

    /// Peak memory usage in bytes, if readable (`memory.peak`).
    pub fn memory_peak(&self) -> Option<u64> {
        fs::read_to_string(self.path.join("memory.peak")).ok()?.trim().parse().ok()
    }

    /// True if the kernel OOM-killed a process inside this cgroup.
    pub fn was_oom_killed(&self) -> bool {
        let Ok(events) = fs::read_to_string(self.path.join("memory.events")) else { return false };
        event_count(&events, "oom_kill") > 0 || event_count(&events, "oom") > 0
    }

    /// True if the cgroup rejected a fork because `pids.max` was reached.
    pub fn pids_rejected(&self) -> bool {
        let Ok(events) = fs::read_to_string(self.path.join("pids.events")) else { return false };
        event_count(&events, "max") > 0
    }

    /// Kills every process remaining in the cgroup.
    pub fn kill_all(&self) {
        if write_text(&self.path.join("cgroup.kill"), "1").is_ok() {
            return;
        }
        let Ok(procs) = fs::read_to_string(self.path.join("cgroup.procs")) else { return };
        for line in procs.lines() {
            if let Ok(raw) = line.trim().parse::<i32>()
                && let Some(pid) = Pid::from_raw(raw)
            {
                let _ = kill_process(pid, Signal::KILL);
            }
        }
    }

    /// Kills any lingering processes and removes the cgroup directory.
    pub fn remove(self) {
        self.kill_all();
        for _ in 0..10 {
            if fs::remove_dir(&self.path).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

fn event_count(text: &str, key: &str) -> u64 {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some(key)
            && let Some(val) = parts.next()
            && let Ok(n) = val.parse::<u64>()
        {
            return n;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cgroup_event_counters() {
        let mem = "low 0\nhigh 0\nmax 2\noom 1\noom_kill 1\n";
        assert_eq!(event_count(mem, "oom_kill"), 1);
        assert_eq!(event_count(mem, "oom"), 1);
        assert_eq!(event_count(mem, "low"), 0);
        let pids = "max 4\n";
        assert_eq!(event_count(pids, "max"), 4);
    }
}

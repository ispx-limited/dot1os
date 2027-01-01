//! Container runner and `dot1os app-run` helper (decision 0039).

use crate::network::ContainerNetworkSpec;
use crate::registry::{self, Platform};
use crate::store::{self, BlobStore, ImageRef, Source};
use crate::unpack;
use dot1os_jail::cgroup::AppCgroup;
use dot1os_jail::{ContainerMount, ContainerNetwork, ContainerSetup};
use rustix::process::{Pid, Signal, kill_process};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

pub const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_PIDS_MAX: u32 = 64;
const DEFAULT_MEM_KIB: i64 = 8192;
const DEFAULT_UID_OUTSIDE: u32 = 65534;
const MAX_LOG_LINE: usize = 1024;
const RUN_DIR_BASE: &str = "/run/dot1os/apps";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostMountSpec {
    pub source: String,
    pub destination: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContainerSpec {
    pub store_root: String,
    pub eu_id: String,
    pub hostname: String,
    pub image_url: String,
    pub privileged: bool,
    pub share_parent_network: bool,
    pub network: Option<ContainerNetworkSpec>,
    pub mem_kib: i64,
    pub cpu_pct: i64,
    pub pids_max: u32,
    pub host_mounts: Vec<HostMountSpec>,
    pub data_mounts: Vec<HostMountSpec>,
    pub usp_socket_dir: Option<String>,
    pub env_vars: Vec<(String, String)>,
    pub uid_outside: u32,
}

#[derive(Deserialize, Default)]
struct ImageConfigDoc {
    config: Option<ImageConfigFields>,
}

#[derive(Deserialize, Default)]
struct ImageConfigFields {
    #[serde(rename = "Entrypoint")]
    entrypoint: Option<Vec<String>>,
    #[serde(rename = "Cmd")]
    cmd: Option<Vec<String>>,
    #[serde(rename = "Env")]
    env: Option<Vec<String>>,
    #[serde(rename = "WorkingDir")]
    working_dir: Option<String>,
}

/// Entry point for the `dot1os app-run` subcommand.
/// Reads a `ContainerSpec` from stdin, verifies every layer by digest, unpacks layers
/// into an in-memory `tmpfs` rootfs inside isolated namespaces, and executes the app.
pub fn run_container() -> io::Result<()> {
    let mut raw = Vec::new();
    io::stdin().read_to_end(&mut raw)?;
    let spec: ContainerSpec = serde_json::from_slice(&raw)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, format!("bad container spec: {err}")))?;
    let image = ImageRef::parse(&spec.image_url)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, format!("bad image url: {err}")))?;
    let store = store::AppStore::open(&spec.store_root)
        .map_err(|err| io::Error::new(err.kind(), format!("cannot open app store: {err}")))?;
    if !matches!(image.source, Source::Registry { .. }) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "only OCI registry images can be executed"));
    }
    let (cfg_digest, layer_digests) = registry::stored_image_parts(&store, &image, Platform::current())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let cfg_bytes = store
        .read_blob(&cfg_digest, registry::MAX_MANIFEST_BYTES)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let cfg_doc: ImageConfigDoc = serde_json::from_slice(&cfg_bytes)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, format!("bad image config: {err}")))?;
    let fields = cfg_doc.config.unwrap_or_default();

    let mut argv = fields.entrypoint.unwrap_or_default();
    argv.extend(fields.cmd.unwrap_or_default());
    let mut envp = fields.env.unwrap_or_else(|| vec!["PATH=/usr/local/bin:/usr/bin:/bin".into()]);
    for (k, v) in spec.env_vars {
        let prefix = format!("{k}=");
        envp.retain(|e| !e.starts_with(&prefix));
        envp.push(format!("{k}={v}"));
    }
    let working_dir = fields.working_dir.unwrap_or_else(|| "/".into());

    let mem_kib = if spec.mem_kib > 0 { spec.mem_kib } else { DEFAULT_MEM_KIB };
    let mem_bytes = (mem_kib as u64) * 1024;
    let host_mounts = spec
        .host_mounts
        .into_iter()
        .map(|m| ContainerMount { source: PathBuf::from(m.source), destination: m.destination, read_only: m.read_only })
        .collect();
    let data_mounts = spec
        .data_mounts
        .into_iter()
        .map(|m| ContainerMount { source: PathBuf::from(m.source), destination: m.destination, read_only: false })
        .collect();
    let root_dir = PathBuf::from(RUN_DIR_BASE).join(&spec.eu_id).join("rootfs");
    let network = spec.network.and_then(|n| {
        Some(ContainerNetwork {
            host_iface: n.host_iface,
            gw_v4: n.gw_v4.parse().ok()?,
            app_v4: n.app_v4.parse().ok()?,
            gw_v6: n.gw_v6.parse().ok()?,
            app_v6: n.app_v6.parse().ok()?,
        })
    });
    let setup = ContainerSetup {
        root_dir,
        hostname: spec.hostname,
        working_dir,
        argv,
        envp,
        host_mounts,
        data_mounts,
        usp_socket_dir: spec.usp_socket_dir.map(PathBuf::from),
        privileged: spec.privileged,
        share_parent_network: spec.share_parent_network,
        network,
        mem_limit_bytes: mem_bytes,
        uid_outside: if spec.uid_outside > 0 { spec.uid_outside } else { DEFAULT_UID_OUTSIDE },
    };

    // Read and SHA-256 verify every layer before entering the unprivileged user namespace
    // (UBI device nodes are only readable by root on the host).
    let mut verified_layers = Vec::with_capacity(layer_digests.len());
    for digest in &layer_digests {
        let bytes = store
            .read_blob(digest, mem_bytes as usize)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        verified_layers.push(bytes);
    }

    let code = dot1os_jail::enter_and_exec(&setup, None, |rootfs| {
        for bytes in &verified_layers {
            unpack::unpack_layer_bytes(bytes, rootfs, mem_bytes as usize)?;
        }
        Ok(())
    })?;
    let _ = fs::remove_dir_all(PathBuf::from(RUN_DIR_BASE).join(&spec.eu_id).join("rootfs"));
    if code == 0 {
        Ok(())
    } else {
        std::process::exit(code);
    }
}

/// Outcome reported when a running app container terminates.
#[derive(Debug, Clone, PartialEq)]
pub struct ExitInfo {
    pub code: i32,
    pub oom_killed: bool,
    pub pids_hit: bool,
    pub stopped_by_request: bool,
}

/// Handle to one running app container managed by `apps`.
pub struct RunningApp {
    pub pid: u32,
    pub cgroup_path: Option<PathBuf>,
    stopping: Arc<AtomicBool>,
}

impl RunningApp {
    /// Reads current memory usage from the app's cgroup in KiB, or `-1` if unavailable.
    pub fn memory_in_use_kib(&self) -> i64 {
        let Some(path) = &self.cgroup_path else { return -1 };
        let Ok(raw) = fs::read_to_string(path.join("memory.current")) else { return -1 };
        raw.trim().parse::<u64>().map(|b| (b / 1024) as i64).unwrap_or(-1)
    }

    /// Returns true once `request_stop()` has initiated shutdown of this container.
    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Requests graceful shutdown (`SIGTERM`, 5 s grace, then `SIGKILL` / `cgroup.kill`).
    pub fn request_stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let pid = self.pid;
        let cg_path = self.cgroup_path.clone();
        thread::spawn(move || {
            if let Some(p) = Pid::from_raw(pid as i32) {
                let _ = kill_process(p, Signal::TERM);
            }
            let deadline = Instant::now() + STOP_TIMEOUT;
            while Instant::now() < deadline {
                if !PathBuf::from(format!("/proc/{pid}")).exists() {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            if let Some(path) = cg_path
                && fs::write(path.join("cgroup.kill"), "1").is_err()
                && let Some(p) = Pid::from_raw(pid as i32)
            {
                let _ = kill_process(p, Signal::KILL);
            } else if let Some(p) = Pid::from_raw(pid as i32) {
                let _ = kill_process(p, Signal::KILL);
            }
        });
    }
}

fn pipe_log(alias: String, stream: impl Read + Send + 'static) {
    thread::spawn(move || {
        let reader = BufReader::new(stream);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed: String = line.chars().take(MAX_LOG_LINE).collect();
            eprintln!("[app:{alias}] {trimmed}");
        }
    });
}

/// Spawns `dot1os app-run` with its cgroup attached and stdout/stderr logged.
/// Calls `on_exit` when the container ends.
pub fn spawn_app(
    alias: String,
    spec: ContainerSpec,
    on_exit: impl FnOnce(ExitInfo) + Send + 'static,
) -> Result<RunningApp, String> {
    let exe = std::env::current_exe().map_err(|err| format!("cannot locate dot1os binary: {err}"))?;
    let json = serde_json::to_vec(&spec).map_err(|err| format!("cannot encode spec: {err}"))?;
    let mem_kib = if spec.mem_kib > 0 { spec.mem_kib } else { DEFAULT_MEM_KIB };
    let pids_max = if spec.pids_max > 0 { spec.pids_max } else { DEFAULT_PIDS_MAX };
    let cgroup = AppCgroup::create(&spec.eu_id, mem_kib, spec.cpu_pct, pids_max).ok();
    let cgroup_path = cgroup.as_ref().map(|c| c.path().to_path_buf());

    let mut child: Child = match Command::new(exe)
        .arg("app-run")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            if let Some(cg) = cgroup {
                cg.remove();
            }
            return Err(format!("cannot start app container: {err}"));
        }
    };
    let pid = child.id();
    if let Some(ref cg) = cgroup {
        let _ = cg.add_pid(pid);
    }
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&json);
    }
    if let Some(out) = child.stdout.take() {
        pipe_log(alias.clone(), out);
    }
    if let Some(err) = child.stderr.take() {
        pipe_log(alias, err);
    }

    let stopping = Arc::new(AtomicBool::new(false));
    let stopping_bg = Arc::clone(&stopping);
    thread::spawn(move || {
        let status = child.wait();
        let code = status.ok().and_then(|s| s.code()).unwrap_or(1);
        let (oom_killed, pids_hit) = if let Some(cg) = cgroup {
            let oom = cg.was_oom_killed();
            let pids = cg.pids_rejected();
            cg.remove();
            (oom, pids)
        } else {
            (false, false)
        };
        let stopped_by_request = stopping_bg.load(Ordering::SeqCst);
        on_exit(ExitInfo { code, oom_killed, pids_hit, stopped_by_request });
    });

    Ok(RunningApp { pid, cgroup_path, stopping })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_oci_image_config() {
        let raw =
            br#"{"config":{"Entrypoint":["/app"],"Cmd":["--port","8080"],"Env":["FOO=bar"],"WorkingDir":"/srv"}}"#;
        let doc: ImageConfigDoc = serde_json::from_slice(raw).unwrap();
        let f = doc.config.unwrap();
        assert_eq!(f.entrypoint.unwrap(), vec!["/app"]);
        assert_eq!(f.cmd.unwrap(), vec!["--port", "8080"]);
        assert_eq!(f.env.unwrap(), vec!["FOO=bar"]);
        assert_eq!(f.working_dir.unwrap(), "/srv");
    }
}

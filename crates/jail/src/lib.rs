//! Linux container isolation for dot1os apps (decision 0039).
//!
//! Creates namespaces, a read-only `tmpfs` rootfs, minimal `/proc` and `/dev`,
//! optional `HostObject` bind mounts, cgroup v2 limits, zero capabilities, and a
//! seccomp-BPF allowlist. No `/sys`, no cgroupfs, and no runtime socket enter the container.

pub mod caps;
pub mod cgroup;
pub mod seccomp;

use cgroup::AppCgroup;
use dot1os_net::{Netlink, Way};
use rustix::mount::{
    MountFlags, MountPropagationFlags, UnmountFlags, mount, mount_bind_recursive, mount_change, mount_remount, unmount,
};
use rustix::process::{Pid, Signal, WaitOptions, kill_process, waitpid};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::FromRawFd;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

const DEFAULT_OUTSIDE_UID: u32 = 65534;
const DEV_NODES: [&str; 5] = ["null", "zero", "full", "random", "urandom"];

static GOT_TERM: AtomicBool = AtomicBool::new(false);

#[allow(unsafe_code)]
extern "C" fn on_sigterm(_: libc::c_int) {
    GOT_TERM.store(true, Ordering::SeqCst);
}

#[allow(unsafe_code)]
fn install_term_handler() {
    GOT_TERM.store(false, Ordering::SeqCst);
    unsafe {
        libc::signal(libc::SIGTERM, on_sigterm as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_sigterm as *const () as libc::sighandler_t);
    }
}

/// One bind-mounted host file or directory (`HostObject`).
#[derive(Debug, Clone)]
pub struct ContainerMount {
    pub source: PathBuf,
    pub destination: String,
    pub read_only: bool,
}

/// Dedicated point-to-point veth network configured for an isolated container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerNetwork {
    pub host_iface: String,
    pub gw_v4: Ipv4Addr,
    pub app_v4: Ipv4Addr,
    pub gw_v6: Ipv6Addr,
    pub app_v6: Ipv6Addr,
}

/// Full specification for isolating and executing one app container.
#[derive(Debug, Clone)]
pub struct ContainerSetup {
    pub root_dir: PathBuf,
    pub hostname: String,
    pub working_dir: String,
    pub argv: Vec<String>,
    pub envp: Vec<String>,
    pub host_mounts: Vec<ContainerMount>,
    pub data_mounts: Vec<ContainerMount>,
    pub usp_socket_dir: Option<PathBuf>,
    pub privileged: bool,
    pub share_parent_network: bool,
    pub network: Option<ContainerNetwork>,
    pub mem_limit_bytes: u64,
    pub uid_outside: u32,
}

impl Default for ContainerSetup {
    fn default() -> ContainerSetup {
        ContainerSetup {
            root_dir: PathBuf::new(),
            hostname: "app".into(),
            working_dir: "/".into(),
            argv: Vec::new(),
            envp: Vec::new(),
            host_mounts: Vec::new(),
            data_mounts: Vec::new(),
            usp_socket_dir: None,
            privileged: false,
            share_parent_network: false,
            network: None,
            mem_limit_bytes: 8 * 1024 * 1024,
            uid_outside: DEFAULT_OUTSIDE_UID,
        }
    }
}

/// Validates that `dest` is absolute and contains no `..` segments, returning its relative path.
pub fn safe_mount_dest(dest: &str) -> io::Result<PathBuf> {
    let p = Path::new(dest);
    if !p.is_absolute() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "mount destination must be absolute"));
    }
    let mut rel = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::RootDir => {}
            Component::Normal(part) => rel.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "mount destination escapes root"));
            }
        }
    }
    if rel.as_os_str().is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "mount destination cannot be /"));
    }
    Ok(rel)
}

#[allow(unsafe_code)]
fn make_pipe() -> io::Result<(File, File)> {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) })
}

#[allow(unsafe_code)]
fn write_uid_gid_map(pid: i32, uid_outside: u32) -> io::Result<()> {
    let _ = fs::write(format!("/proc/{pid}/setgroups"), "deny\n");
    let map = format!("0 {uid_outside} 1\n");
    fs::write(format!("/proc/{pid}/uid_map"), &map)?;
    fs::write(format!("/proc/{pid}/gid_map"), &map)?;
    Ok(())
}

#[allow(unsafe_code)]
fn pivot_root(new_root: &Path, put_old: &Path) -> io::Result<()> {
    let new_c = CString::new(new_root.to_string_lossy().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid root path"))?;
    let old_c = CString::new(put_old.to_string_lossy().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid old root path"))?;
    if unsafe { libc::syscall(libc::SYS_pivot_root, new_c.as_ptr(), old_c.as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[allow(unsafe_code)]
fn chroot_dot() -> io::Result<()> {
    if unsafe { libc::chroot(c".".as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    std::env::set_current_dir("/")
}

fn ensure_no_symlink_components(root: &Path, rel: &Path) -> io::Result<PathBuf> {
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(part) = comp else { continue };
        cur.push(part);
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refusing mount through symlink"));
        }
    }
    Ok(cur)
}

fn mount_bind_node(src: &Path, dest: &Path, read_only: bool) -> io::Result<()> {
    let src_meta = fs::metadata(src)?;
    if src_meta.is_dir() {
        fs::create_dir_all(dest)?;
    } else {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        if !dest.exists() {
            File::create(dest)?;
        }
    }
    mount_bind_recursive(src, dest)?;
    if read_only {
        let _ = mount_remount(dest, MountFlags::RDONLY | MountFlags::BIND, "");
    }
    Ok(())
}

fn setup_mounts(setup: &ContainerSetup, unpack_rootfs: impl FnOnce(&Path) -> Result<(), String>) -> io::Result<()> {
    let ctx = |step: &str, err: io::Error| io::Error::new(err.kind(), format!("{step}: {err}"));
    mount_change("/", MountPropagationFlags::REC | MountPropagationFlags::PRIVATE)
        .map_err(|e| ctx("private", e.into()))?;
    let root_opts = if setup.mem_limit_bytes > 0 {
        Some(CString::new(format!("mode=0755,size={}", setup.mem_limit_bytes)).unwrap())
    } else {
        Some(CString::new("mode=0755").unwrap())
    };
    mount("tmpfs", &setup.root_dir, "tmpfs", MountFlags::NOSUID | MountFlags::NODEV, root_opts.as_deref())
        .map_err(|e| ctx("mount root tmpfs", e.into()))?;

    // Unpack layers into the in-memory tmpfs root before mounting /proc, /dev or host mounts.
    unpack_rootfs(&setup.root_dir)
        .map_err(|why| io::Error::new(io::ErrorKind::InvalidData, format!("unpack: {why}")))?;

    // Create minimal mount points (no /sys, no cgroupfs, no runtime socket).
    for sub in ["proc", "dev", "tmp", ".old_root"] {
        let dir = setup.root_dir.join(sub);
        if let Ok(meta) = fs::symlink_metadata(&dir)
            && meta.file_type().is_symlink()
        {
            let _ = fs::remove_file(&dir);
        }
        fs::create_dir_all(&dir).map_err(|e| ctx("mkdir sub", e))?;
    }

    // Read-write /tmp capped to 1 MiB (or mem limit if smaller).
    let tmp_cap = setup.mem_limit_bytes.clamp(64 * 1024, 1024 * 1024);
    let tmp_opts = CString::new(format!("mode=1777,size={tmp_cap}")).unwrap();
    mount(
        "tmpfs",
        setup.root_dir.join("tmp"),
        "tmpfs",
        MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC,
        Some(tmp_opts.as_c_str()),
    )
    .map_err(|e| ctx("mount tmp", e.into()))?;

    // Fresh PID-namespaced /proc, remounted read-only so nothing in /proc can be written.
    let proc_dir = setup.root_dir.join("proc");
    mount("proc", &proc_dir, "proc", MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC, None)
        .map_err(|e| ctx("mount proc", e.into()))?;
    if !setup.privileged {
        let _ = mount_remount(
            &proc_dir,
            MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC,
            "",
        );
    }

    // Minimal /dev with only the 5 harmless nodes.
    let dev_dir = setup.root_dir.join("dev");
    let dev_opts = CString::new("mode=0755,size=65536").unwrap();
    mount("tmpfs", &dev_dir, "tmpfs", MountFlags::NOSUID | MountFlags::NOEXEC, Some(dev_opts.as_c_str()))
        .map_err(|e| ctx("mount dev", e.into()))?;
    for node in DEV_NODES {
        let src = Path::new("/dev").join(node);
        let dst = dev_dir.join(node);
        mount_bind_node(&src, &dst, false).map_err(|e| ctx(&format!("bind dev/{node}"), e))?;
    }

    // Explicit HostObject bind mounts (already validated against X_ISPX-CO_Allowed).
    for hm in &setup.host_mounts {
        let rel = safe_mount_dest(&hm.destination)?;
        let dst = ensure_no_symlink_components(&setup.root_dir, &rel)?;
        mount_bind_node(&hm.source, &dst, hm.read_only).map_err(|e| ctx("bind host", e))?;
    }

    // Per-app in-memory ApplicationData volumes (read-write, nosuid/nodev/noexec).
    for dm in &setup.data_mounts {
        let rel = safe_mount_dest(&dm.destination)?;
        let dst = ensure_no_symlink_components(&setup.root_dir, &rel)?;
        mount_bind_node(&dm.source, &dst, false).map_err(|e| ctx("bind data", e))?;
        let _ = mount_remount(&dst, MountFlags::BIND | MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC, "");
    }

    // Per-app USP Broker socket directory mounted at the TR-369 paths apps expect.
    if let Some(sock_dir) = &setup.usp_socket_dir
        && sock_dir.is_dir()
    {
        for target in ["var/run/usp", "run/usp"] {
            let dst = ensure_no_symlink_components(&setup.root_dir, Path::new(target))?;
            mount_bind_node(sock_dir, &dst, false).map_err(|e| ctx("bind usp socket", e))?;
        }
    }

    // Write /etc/resolv.conf pointing at the gateway (or matching host for ShareParentNetwork).
    let resolv = setup
        .network
        .as_ref()
        .map(|net| format!("nameserver {}\n", net.gw_v4))
        .or_else(|| if setup.share_parent_network { fs::read_to_string("/etc/resolv.conf").ok() } else { None });
    if let Some(content) = resolv {
        let dst = ensure_no_symlink_components(&setup.root_dir, Path::new("etc/resolv.conf"))?;
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| ctx("mkdir etc", e))?;
        }
        let _ = fs::remove_file(&dst);
        fs::write(&dst, content).map_err(|e| ctx("write resolv.conf", e))?;
    }

    let old_root = setup.root_dir.join(".old_root");
    match pivot_root(&setup.root_dir, &old_root) {
        Ok(()) => {
            std::env::set_current_dir("/").map_err(|e| ctx("chdir /", e))?;
            let _ = unmount("/.old_root", UnmountFlags::DETACH);
            let _ = fs::remove_dir("/.old_root");
        }
        Err(err) if err.raw_os_error() == Some(libc::EINVAL) => {
            // Linux forbids `pivot_root` on `initramfs` (every dot1os router image); fall back to `MS_MOVE` + `chroot`.
            std::env::set_current_dir(&setup.root_dir).map_err(|e| ctx("chdir root", e))?;
            let _ = fs::remove_dir(".old_root");
            rustix::mount::mount_move(".", "/").map_err(|e| ctx("mount_move", e.into()))?;
            chroot_dot().map_err(|e| ctx("chroot", e))?;
        }
        Err(err) => return Err(ctx("pivot_root", err)),
    }

    // Remount the unpacked rootfs read-only unless privileged.
    if !setup.privileged {
        let _ = mount_remount("/", MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV, "");
    }
    Ok(())
}

#[allow(unsafe_code)]
fn exec_in_container(setup: &ContainerSetup) -> io::Error {
    if let Ok(host) = CString::new(setup.hostname.as_bytes()) {
        let _ = unsafe { libc::sethostname(host.as_ptr(), host.as_bytes().len()) };
    }
    let work = if setup.working_dir.is_empty() { "/" } else { setup.working_dir.as_str() };
    if std::env::set_current_dir(work).is_err() {
        let _ = std::env::set_current_dir("/");
    }
    let Some(prog) = setup.argv.first() else {
        return io::Error::new(io::ErrorKind::InvalidInput, "image has no entrypoint or cmd");
    };
    let prog_c = match CString::new(prog.as_bytes()) {
        Ok(c) => c,
        Err(_) => return io::Error::new(io::ErrorKind::InvalidInput, "invalid program path"),
    };
    let argv_c: Vec<CString> = setup.argv.iter().filter_map(|a| CString::new(a.as_bytes()).ok()).collect();
    let mut argv_ptrs: Vec<*const libc::c_char> = argv_c.iter().map(|s| s.as_ptr()).collect();
    argv_ptrs.push(std::ptr::null());

    let envp_c: Vec<CString> = setup.envp.iter().filter_map(|e| CString::new(e.as_bytes()).ok()).collect();
    let mut envp_ptrs: Vec<*const libc::c_char> = envp_c.iter().map(|s| s.as_ptr()).collect();
    envp_ptrs.push(std::ptr::null());

    caps::close_extra_fds(3);
    if !setup.privileged {
        // ShareParentNetwork runs without a user namespace; drop from root before removing caps.
        if setup.share_parent_network {
            let uid = setup.uid_outside;
            if unsafe { libc::setresgid(uid, uid, uid) } != 0 || unsafe { libc::setresuid(uid, uid, uid) } != 0 {
                return io::Error::last_os_error();
            }
        }
        if let Err(err) = caps::drop_all() {
            return err;
        }
        if let Err(err) = seccomp::install() {
            return err;
        }
    }
    unsafe { libc::execve(prog_c.as_ptr(), argv_ptrs.as_ptr(), envp_ptrs.as_ptr()) };
    io::Error::last_os_error()
}

fn wait_with_term(child_raw: i32) -> i32 {
    let Some(pid) = Pid::from_raw(child_raw) else { return 1 };
    let mut sent_term = false;
    loop {
        if GOT_TERM.load(Ordering::SeqCst) && !sent_term {
            sent_term = true;
            let _ = kill_process(pid, Signal::TERM);
        }
        match waitpid(Some(pid), WaitOptions::NOHANG) {
            Ok(Some((_, status))) => {
                if let Some(code) = status.exit_status() {
                    return code;
                }
                if let Some(sig) = status.terminating_signal() {
                    return 128 + sig;
                }
                return 0;
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(_) => return 1,
        }
    }
}

#[allow(unsafe_code)]
fn if_index(name: &str) -> io::Result<u32> {
    let c = CString::new(name).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad interface name"))?;
    let idx = unsafe { libc::if_nametoindex(c.as_ptr()) };
    if idx == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(idx)
}

fn setup_host_veth(net: &ContainerNetwork, child_pid: u32) -> io::Result<()> {
    let nl = Netlink::open()?;
    if let Ok(old) = dot1os_net::number(&net.host_iface) {
        let _ = nl.remove(old);
    }
    nl.add_veth(&net.host_iface, "eth0", child_pid)?;
    let idx = dot1os_net::number(&net.host_iface)?;
    nl.up(idx)?;
    nl.add_address(idx, IpAddr::V4(net.gw_v4), 30)?;
    let _ = nl.add_address(idx, IpAddr::V6(net.gw_v6), 64);
    Ok(())
}

fn cleanup_host_veth(net: &ContainerNetwork) {
    if let Ok(nl) = Netlink::open()
        && let Ok(idx) = dot1os_net::number(&net.host_iface)
    {
        let _ = nl.remove(idx);
    }
}

fn setup_container_net(net: &ContainerNetwork) -> io::Result<()> {
    let nl = Netlink::open()?;
    if let Ok(lo) = if_index("lo") {
        let _ = nl.up(lo);
    }
    let eth0 = if_index("eth0")?;
    nl.up(eth0)?;
    nl.add_address(eth0, IpAddr::V4(net.app_v4), 30)?;
    nl.add_way(eth0, &Way { to: Ipv4Addr::UNSPECIFIED, prefix: 0, router: Some(net.gw_v4), order: 100 })?;
    let _ = nl.add_address(eth0, IpAddr::V6(net.app_v6), 64);
    let _ = nl.add_way6(eth0, Ipv6Addr::UNSPECIFIED, 0, net.gw_v6, 100);
    Ok(())
}

/// Enters isolated namespaces, attaches `cgroup` before unpacking rootfs into `tmpfs`,
/// executes the container entrypoint as PID 1 inside `CLONE_NEWPID`, forwards `SIGTERM`,
/// and returns the container exit status.
#[allow(unsafe_code)]
pub fn enter_and_exec(
    setup: &ContainerSetup,
    cgroup: Option<&AppCgroup>,
    unpack_rootfs: impl FnOnce(&Path) -> Result<(), String>,
) -> io::Result<i32> {
    if setup.argv.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "container argv is empty"));
    }
    let use_user_ns = !setup.privileged && !setup.share_parent_network;
    let use_net_ns = !setup.privileged && !setup.share_parent_network;
    // Create the mountpoint before unsharing so an unprivileged user namespace can mount onto it.
    fs::create_dir_all(&setup.root_dir)?;
    if use_user_ns && let Ok(root_c) = CString::new(setup.root_dir.to_string_lossy().as_bytes()) {
        let _ = unsafe { libc::chown(root_c.as_ptr(), setup.uid_outside, setup.uid_outside) };
    }
    let (mut ready_r, mut ready_w) = make_pipe()?;
    let (mut go_r, mut go_w) = make_pipe()?;

    let child_pid = unsafe { libc::fork() };
    if child_pid < 0 {
        return Err(io::Error::last_os_error());
    }
    if child_pid == 0 {
        drop(ready_r);
        drop(go_w);
        let mut flags = libc::CLONE_NEWNS | libc::CLONE_NEWPID | libc::CLONE_NEWUTS;
        // Small kernels omit System V IPC (`CONFIG_IPC_NS`), so only isolate it when present.
        if Path::new("/proc/self/ns/ipc").exists() {
            flags |= libc::CLONE_NEWIPC;
        }
        if use_net_ns {
            flags |= libc::CLONE_NEWNET;
        }
        if use_user_ns {
            flags |= libc::CLONE_NEWUSER;
        }
        if unsafe { libc::unshare(flags) } != 0 {
            let err = io::Error::last_os_error();
            let _ = ready_w.write_all(b"E");
            eprintln!("jail: unshare failed: {err}");
            unsafe { libc::_exit(126) };
        }
        let _ = ready_w.write_all(b"R");
        drop(ready_w);

        let mut reply = [0u8; 1];
        if go_r.read_exact(&mut reply).is_err() || reply[0] != b'G' {
            unsafe { libc::_exit(126) };
        }
        drop(go_r);

        if use_user_ns {
            let _ = unsafe { libc::setresgid(0, 0, 0) };
            let _ = unsafe { libc::setresuid(0, 0, 0) };
        }
        if use_net_ns {
            let range = if use_user_ns { "0 0\n" } else { "0 2147483647\n" };
            let _ = fs::write("/proc/sys/net/ipv4/ping_group_range", range);
            if let Some(net) = &setup.network
                && let Err(err) = setup_container_net(net)
            {
                eprintln!("jail: container network setup failed: {err}");
                unsafe { libc::_exit(126) };
            }
        }

        // Second fork puts the app at PID 1 inside the new PID namespace.
        let pid1 = unsafe { libc::fork() };
        if pid1 < 0 {
            unsafe { libc::_exit(126) };
        }
        if pid1 == 0 {
            if let Err(err) = setup_mounts(setup, unpack_rootfs) {
                eprintln!("jail: mount setup failed: {err}");
                unsafe { libc::_exit(126) };
            }
            let err = exec_in_container(setup);
            eprintln!("jail: exec failed: {err}");
            unsafe { libc::_exit(127) };
        }
        install_term_handler();
        let code = wait_with_term(pid1);
        unsafe { libc::_exit(code) };
    }

    drop(ready_w);
    drop(go_r);
    let mut ready = [0u8; 1];
    if ready_r.read_exact(&mut ready).is_err() || ready[0] != b'R' {
        drop(go_w);
        let _ = wait_with_term(child_pid);
        return Err(io::Error::other("container failed to enter namespaces"));
    }
    drop(ready_r);

    if let Some(cg) = cgroup
        && let Err(err) = cg.add_pid(child_pid as u32)
    {
        drop(go_w);
        let _ = kill_process(Pid::from_raw(child_pid).unwrap(), Signal::KILL);
        let _ = wait_with_term(child_pid);
        return Err(err);
    }
    if use_user_ns && let Err(err) = write_uid_gid_map(child_pid, setup.uid_outside) {
        drop(go_w);
        let _ = kill_process(Pid::from_raw(child_pid).unwrap(), Signal::KILL);
        let _ = wait_with_term(child_pid);
        return Err(err);
    }
    let mut host_net = None;
    if use_net_ns && let Some(net) = &setup.network {
        if let Err(err) = setup_host_veth(net, child_pid as u32) {
            drop(go_w);
            let _ = kill_process(Pid::from_raw(child_pid).unwrap(), Signal::KILL);
            let _ = wait_with_term(child_pid);
            return Err(err);
        }
        host_net = Some(net);
    }
    let _ = go_w.write_all(b"G");
    drop(go_w);

    install_term_handler();
    let code = wait_with_term(child_pid);
    if let Some(net) = host_net {
        cleanup_host_veth(net);
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_mount_destinations() {
        assert_eq!(safe_mount_dest("/etc/foo").unwrap(), PathBuf::from("etc/foo"));
        assert!(safe_mount_dest("relative/path").is_err());
        assert!(safe_mount_dest("/etc/../shadow").is_err());
        assert!(safe_mount_dest("/").is_err());
    }
}

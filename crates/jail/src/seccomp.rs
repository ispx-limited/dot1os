//! Seccomp-BPF allowlist based on Docker's default container profile (decision 0039).
//!
//! Explicitly omits namespace creation, mounting, module loading, tracing, keyring,
//! handle-open, device-node creation and clock-setting syscalls. `clone` is inspected
//! so any `CLONE_NEW*` flag fails with `EPERM`.

use std::io;

const BPF_LD: u16 = 0x00;
const BPF_W: u16 = 0x00;
const BPF_ABS: u16 = 0x20;
const BPF_JMP: u16 = 0x05;
const BPF_JEQ: u16 = 0x10;
const BPF_JSET: u16 = 0x40;
const BPF_K: u16 = 0x00;
const BPF_RET: u16 = 0x06;

const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
const SECCOMP_RET_EPERM: u32 = SECCOMP_RET_ERRNO | (libc::EPERM as u32);
const SECCOMP_MODE_FILTER: libc::c_ulong = 2;

const OFF_NR: u32 = 0;
const OFF_ARCH: u32 = 4;
#[cfg(target_endian = "little")]
const OFF_ARG0_LOW: u32 = 16;
#[cfg(target_endian = "big")]
const OFF_ARG0_LOW: u32 = 20;

const CLONE_NEW_MASK: u32 = 0x7e02_0080;

#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xc000_00b7;
#[cfg(target_arch = "arm")]
const AUDIT_ARCH: u32 = 0x4000_0028;
#[cfg(all(target_arch = "mips", target_endian = "big"))]
const AUDIT_ARCH: u32 = 0x0000_0008;
#[cfg(all(target_arch = "mips", target_endian = "little"))]
const AUDIT_ARCH: u32 = 0x4000_0008;
#[cfg(target_arch = "mips64")]
const AUDIT_ARCH: u32 = 0x8000_0008;

#[repr(C)]
#[derive(Clone, Copy)]
struct SockFilter {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

#[repr(C)]
struct SockFprog {
    len: u16,
    filter: *const SockFilter,
}

const fn stmt(code: u16, k: u32) -> SockFilter {
    SockFilter { code, jt: 0, jf: 0, k }
}

const fn jump(code: u16, k: u32, jt: u8, jf: u8) -> SockFilter {
    SockFilter { code, jt, jf, k }
}

fn allowed_syscalls() -> Vec<u32> {
    let mut s: Vec<libc::c_long> = vec![
        // File and descriptor I/O.
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_close,
        libc::SYS_fstat,
        libc::SYS_lseek,
        libc::SYS_pread64,
        libc::SYS_pwrite64,
        libc::SYS_readv,
        libc::SYS_writev,
        libc::SYS_preadv,
        libc::SYS_pwritev,
        libc::SYS_ioctl,
        libc::SYS_fcntl,
        libc::SYS_flock,
        libc::SYS_fsync,
        libc::SYS_fdatasync,
        libc::SYS_sync,
        libc::SYS_truncate,
        libc::SYS_ftruncate,
        libc::SYS_getdents64,
        libc::SYS_getcwd,
        libc::SYS_chdir,
        libc::SYS_fchdir,
        libc::SYS_fchmod,
        libc::SYS_fchmodat,
        libc::SYS_fchown,
        libc::SYS_fchownat,
        libc::SYS_umask,
        libc::SYS_openat,
        libc::SYS_mkdirat,
        libc::SYS_unlinkat,
        libc::SYS_renameat,
        libc::SYS_renameat2,
        libc::SYS_linkat,
        libc::SYS_symlinkat,
        libc::SYS_readlinkat,
        libc::SYS_faccessat,
        libc::SYS_faccessat2,
        libc::SYS_utimensat,
        libc::SYS_statx,
        libc::SYS_statfs,
        libc::SYS_fstatfs,
        libc::SYS_sendfile,
        libc::SYS_copy_file_range,
        libc::SYS_splice,
        libc::SYS_tee,
        libc::SYS_dup,
        libc::SYS_dup3,
        libc::SYS_pipe2,
        // Memory management.
        libc::SYS_brk,
        libc::SYS_munmap,
        libc::SYS_mprotect,
        libc::SYS_mremap,
        libc::SYS_madvise,
        libc::SYS_msync,
        libc::SYS_mlock,
        libc::SYS_munlock,
        libc::SYS_membarrier,
        // Polling, epoll and timers.
        libc::SYS_ppoll,
        libc::SYS_pselect6,
        libc::SYS_epoll_create1,
        libc::SYS_epoll_ctl,
        libc::SYS_epoll_pwait,
        libc::SYS_eventfd2,
        libc::SYS_signalfd4,
        libc::SYS_timerfd_create,
        libc::SYS_timerfd_settime,
        libc::SYS_timerfd_gettime,
        libc::SYS_inotify_init1,
        libc::SYS_inotify_add_watch,
        libc::SYS_inotify_rm_watch,
        libc::SYS_clock_gettime,
        libc::SYS_clock_getres,
        libc::SYS_clock_nanosleep,
        libc::SYS_nanosleep,
        libc::SYS_gettimeofday,
        libc::SYS_getitimer,
        libc::SYS_setitimer,
        libc::SYS_times,
        // Sockets and networking.
        libc::SYS_socket,
        libc::SYS_socketpair,
        libc::SYS_bind,
        libc::SYS_listen,
        libc::SYS_accept,
        libc::SYS_accept4,
        libc::SYS_connect,
        libc::SYS_getsockname,
        libc::SYS_getpeername,
        libc::SYS_sendto,
        libc::SYS_recvfrom,
        libc::SYS_sendmsg,
        libc::SYS_recvmsg,
        libc::SYS_sendmmsg,
        libc::SYS_recvmmsg,
        libc::SYS_shutdown,
        libc::SYS_setsockopt,
        libc::SYS_getsockopt,
        // Signals, threads and processes (no unshare/setns/ptrace/clone3).
        libc::SYS_rt_sigaction,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_rt_sigpending,
        libc::SYS_rt_sigtimedwait,
        libc::SYS_rt_sigsuspend,
        libc::SYS_sigaltstack,
        libc::SYS_kill,
        libc::SYS_tkill,
        libc::SYS_tgkill,
        libc::SYS_execve,
        libc::SYS_execveat,
        libc::SYS_exit,
        libc::SYS_exit_group,
        libc::SYS_wait4,
        libc::SYS_waitid,
        libc::SYS_futex,
        libc::SYS_set_tid_address,
        libc::SYS_set_robust_list,
        libc::SYS_get_robust_list,
        libc::SYS_sched_yield,
        libc::SYS_sched_getaffinity,
        libc::SYS_sched_setaffinity,
        libc::SYS_sched_getparam,
        libc::SYS_sched_getscheduler,
        libc::SYS_getpriority,
        libc::SYS_setpriority,
        // Process identity and system info.
        libc::SYS_getpid,
        libc::SYS_getppid,
        libc::SYS_gettid,
        libc::SYS_getpgid,
        libc::SYS_setpgid,
        libc::SYS_getsid,
        libc::SYS_setsid,
        libc::SYS_getuid,
        libc::SYS_geteuid,
        libc::SYS_getgid,
        libc::SYS_getegid,
        libc::SYS_getresuid,
        libc::SYS_getresgid,
        libc::SYS_getgroups,
        libc::SYS_setuid,
        libc::SYS_setgid,
        libc::SYS_setreuid,
        libc::SYS_setregid,
        libc::SYS_setresuid,
        libc::SYS_setresgid,
        libc::SYS_setgroups,
        libc::SYS_setfsuid,
        libc::SYS_setfsgid,
        libc::SYS_capget,
        libc::SYS_capset,
        libc::SYS_prctl,
        libc::SYS_prlimit64,
        libc::SYS_setrlimit,
        libc::SYS_getrusage,
        libc::SYS_uname,
        libc::SYS_sysinfo,
        libc::SYS_getrandom,
        libc::SYS_fallocate,
        libc::SYS_syncfs,
        libc::SYS_memfd_create,
    ];

    // Arch-specific syscalls for legacy/32-bit ABIs and thread-local storage.
    #[cfg(target_arch = "x86_64")]
    s.extend([
        libc::SYS_getrlimit,
        libc::SYS_fadvise64,
        libc::SYS_rseq,
        libc::SYS_open,
        libc::SYS_stat,
        libc::SYS_lstat,
        libc::SYS_newfstatat,
        libc::SYS_access,
        libc::SYS_readlink,
        libc::SYS_chmod,
        libc::SYS_chown,
        libc::SYS_lchown,
        libc::SYS_unlink,
        libc::SYS_rename,
        libc::SYS_mkdir,
        libc::SYS_rmdir,
        libc::SYS_link,
        libc::SYS_symlink,
        libc::SYS_dup2,
        libc::SYS_pipe,
        libc::SYS_poll,
        libc::SYS_select,
        libc::SYS_epoll_create,
        libc::SYS_epoll_wait,
        libc::SYS_mmap,
        libc::SYS_fork,
        libc::SYS_vfork,
        libc::SYS_arch_prctl,
        libc::SYS_getdents,
        libc::SYS_alarm,
        libc::SYS_time,
    ]);

    #[cfg(target_arch = "aarch64")]
    s.extend([libc::SYS_newfstatat, libc::SYS_mmap]);

    #[cfg(not(target_arch = "aarch64"))]
    s.push(libc::SYS_getpgrp);

    #[cfg(target_arch = "arm")]
    s.extend([
        libc::SYS_open,
        libc::SYS_stat64,
        libc::SYS_lstat64,
        libc::SYS_fstat64,
        libc::SYS_fstatat64,
        libc::SYS_access,
        libc::SYS_readlink,
        libc::SYS_chmod,
        libc::SYS_chown32,
        libc::SYS_lchown32,
        libc::SYS_unlink,
        libc::SYS_rename,
        libc::SYS_mkdir,
        libc::SYS_rmdir,
        libc::SYS_link,
        libc::SYS_symlink,
        libc::SYS_dup2,
        libc::SYS_pipe,
        libc::SYS_poll,
        libc::SYS__newselect,
        libc::SYS_epoll_create,
        libc::SYS_epoll_wait,
        libc::SYS_mmap2,
        libc::SYS__llseek,
        libc::SYS_fcntl64,
        libc::SYS_ftruncate64,
        libc::SYS_truncate64,
        libc::SYS_sendfile64,
        libc::SYS_statfs64,
        libc::SYS_fstatfs64,
        libc::SYS_getuid32,
        libc::SYS_geteuid32,
        libc::SYS_getgid32,
        libc::SYS_getegid32,
        libc::SYS_getresuid32,
        libc::SYS_getresgid32,
        libc::SYS_getgroups32,
        libc::SYS_setuid32,
        libc::SYS_setgid32,
        libc::SYS_setresuid32,
        libc::SYS_setresgid32,
        libc::SYS_setgroups32,
        libc::SYS_ugetrlimit,
        libc::SYS_sigreturn, // musl ARM32 __restore for non-SA_SIGINFO handlers
        libc::SYS_fork,
        libc::SYS_vfork,
        403,      // clock_gettime64
        406,      // clock_getres_time64
        407,      // clock_nanosleep_time64
        410,      // timerfd_gettime64
        411,      // timerfd_settime64
        412,      // utimensat_time64
        413,      // pselect6_time64
        414,      // ppoll_time64
        421,      // rt_sigtimedwait_time64
        422,      // futex_time64
        0x0f0002, // __ARM_NR_cacheflush
        0x0f0005, // __ARM_NR_set_tls
    ]);

    #[cfg(target_arch = "mips")]
    s.extend([
        libc::SYS_open,
        libc::SYS_stat,
        libc::SYS_lstat,
        libc::SYS_stat64,
        libc::SYS_lstat64,
        libc::SYS_fstat64,
        libc::SYS_fstatat64,
        libc::SYS_access,
        libc::SYS_readlink,
        libc::SYS_chmod,
        libc::SYS_chown,
        libc::SYS_lchown,
        libc::SYS_unlink,
        libc::SYS_rename,
        libc::SYS_mkdir,
        libc::SYS_rmdir,
        libc::SYS_link,
        libc::SYS_symlink,
        libc::SYS_dup2,
        libc::SYS_pipe,
        libc::SYS_poll,
        libc::SYS__newselect,
        libc::SYS_epoll_create,
        libc::SYS_epoll_wait,
        libc::SYS_mmap,
        libc::SYS_mmap2,
        libc::SYS__llseek,
        libc::SYS_fcntl64,
        libc::SYS_ftruncate64,
        libc::SYS_truncate64,
        libc::SYS_sendfile64,
        libc::SYS_statfs64,
        libc::SYS_fstatfs64,
        libc::SYS_getrlimit,
        libc::SYS_getdents,
        libc::SYS_sigreturn,
        libc::SYS_fork,
        libc::SYS_cacheflush,
        libc::SYS_set_thread_area,
        4403, // clock_gettime64 (4000 + 403)
        4406, // clock_getres_time64
        4407, // clock_nanosleep_time64
        4410, // timerfd_gettime64
        4411, // timerfd_settime64
        4412, // utimensat_time64
        4413, // pselect6_time64
        4414, // ppoll_time64
        4421, // rt_sigtimedwait_time64
        4422, // futex_time64
    ]);

    #[cfg(target_arch = "mips64")]
    s.extend([libc::SYS_newfstatat, libc::SYS_mmap, libc::SYS_poll, libc::SYS_pipe, libc::SYS_dup2]);

    s.retain(|nr| *nr >= 0);
    s.sort_unstable();
    s.dedup();
    s.into_iter().map(|nr| nr as u32).collect()
}

fn build_program() -> Vec<SockFilter> {
    let allowed = allowed_syscalls();
    let mut prog = Vec::with_capacity(allowed.len() + 10);
    // 1. Validate architecture.
    prog.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARCH));
    prog.push(jump(BPF_JMP | BPF_JEQ | BPF_K, AUDIT_ARCH, 1, 0));
    prog.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_EPERM));
    // 2. Load syscall number.
    prog.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_NR));
    // 3. Guard clone: reject any CLONE_NEW* bit in flags (args[0]).
    // Non-clone syscalls skip 4 instructions (past load, jset, EPERM and ALLOW) to the allowlist.
    prog.push(jump(BPF_JMP | BPF_JEQ | BPF_K, libc::SYS_clone as u32, 0, 4));
    prog.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARG0_LOW));
    prog.push(jump(BPF_JMP | BPF_JSET | BPF_K, CLONE_NEW_MASK, 0, 1));
    prog.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_EPERM));
    prog.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
    // 4. Allowlisted syscalls jump to the shared ALLOW instruction right before EPERM.
    let total = allowed.len();
    for (idx, nr) in allowed.into_iter().enumerate() {
        let to_allow = (total - 1 - idx) as u8;
        prog.push(jump(BPF_JMP | BPF_JEQ | BPF_K, nr, to_allow, 0));
    }
    // Default deny, then shared allow.
    // Adjust: jump lands on index (prog.len() + 1) when jt == total - 1 - idx.
    let deny_idx = prog.len();
    prog.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_EPERM));
    prog.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
    // Fix jump offsets for the allowlist so jt jumps past the deny instruction to ALLOW.
    assert!(total <= u8::MAX as usize, "seccomp allowlist exceeds BPF u8 jump range");
    for (i, insn) in prog.iter_mut().enumerate().take(deny_idx).skip(deny_idx - total) {
        insn.jt = (deny_idx - i) as u8;
    }
    prog
}

/// Installs the seccomp-BPF filter on the calling thread. Requires `PR_SET_NO_NEW_PRIVS`.
#[allow(unsafe_code)]
pub fn install() -> io::Result<()> {
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let filter = build_program();
    let len = u16::try_from(filter.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "seccomp filter too large"))?;
    let prog = SockFprog { len, filter: filter.as_ptr() };
    if unsafe { libc::prctl(libc::PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &prog, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_omits_escape_syscalls_and_builds_valid_program() {
        let allowed = allowed_syscalls();
        assert!(allowed.len() <= u8::MAX as usize + 1, "BPF jt jump offset overflow");
        #[cfg(target_arch = "mips")]
        for required in [libc::SYS_set_thread_area, libc::SYS_mmap2, libc::SYS_fstat64, 4403, 4422] {
            assert!(allowed.contains(&(required as u32)), "missing MIPS32 syscall {required}");
        }
        for forbidden in [
            libc::SYS_unshare,
            libc::SYS_setns,
            libc::SYS_mount,
            libc::SYS_umount2,
            libc::SYS_pivot_root,
            libc::SYS_chroot,
            libc::SYS_init_module,
            libc::SYS_finit_module,
            libc::SYS_delete_module,
            libc::SYS_ptrace,
            libc::SYS_bpf,
            libc::SYS_perf_event_open,
            libc::SYS_kexec_load,
            libc::SYS_reboot,
            libc::SYS_keyctl,
            libc::SYS_add_key,
            libc::SYS_open_by_handle_at,
            libc::SYS_mknodat,
            libc::SYS_clock_settime,
            libc::SYS_adjtimex,
        ] {
            assert!(!allowed.contains(&(forbidden as u32)), "forbidden syscall {forbidden} is allowlisted");
        }
        let prog = build_program();
        assert!(prog.len() <= u16::MAX as usize);
        let allow_idx = prog.len() - 1;
        let deny_idx = prog.len() - 2;
        assert_eq!(prog[deny_idx].k, SECCOMP_RET_EPERM);
        assert_eq!(prog[allow_idx].k, SECCOMP_RET_ALLOW);
        // Spot-check first allowlist jump target lands on ALLOW.
        let first_rule = 9;
        assert_eq!(first_rule + 1 + prog[first_rule].jt as usize, allow_idx);
    }
}

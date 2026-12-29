//! Capability dropping and file descriptor cleanup for containers.

use std::fs;
use std::io;

const CAP_HEADER_V3: u32 = 0x2008_0522;
const PR_CAP_AMBIENT: i32 = 47;
const PR_CAP_AMBIENT_CLEAR_ALL: i32 = 4;
const SYS_CLOSE_RANGE: libc::c_long = 436;

#[repr(C)]
struct CapHeader {
    version: u32,
    pid: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CapData {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}

/// Drops bounding, ambient, effective, permitted and inheritable capabilities and sets
/// `PR_SET_NO_NEW_PRIVS`.
#[allow(unsafe_code)]
pub fn drop_all() -> io::Result<()> {
    for cap in 0..=40i32 {
        // EINVAL simply means this kernel has fewer capabilities than 40.
        let rc = unsafe { libc::prctl(libc::PR_CAPBSET_DROP, cap as libc::c_ulong, 0, 0, 0) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::EINVAL) && err.raw_os_error() != Some(libc::EPERM) {
                return Err(err);
            }
        }
    }
    let _ = unsafe { libc::prctl(PR_CAP_AMBIENT, PR_CAP_AMBIENT_CLEAR_ALL as libc::c_ulong, 0, 0, 0) };
    let hdr = CapHeader { version: CAP_HEADER_V3, pid: 0 };
    let data = [CapData { effective: 0, permitted: 0, inheritable: 0 }; 2];
    if unsafe { libc::syscall(libc::SYS_capset, &hdr, data.as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Closes every open file descriptor greater than or equal to `from_fd`.
#[allow(unsafe_code)]
pub fn close_extra_fds(from_fd: i32) {
    if unsafe { libc::syscall(SYS_CLOSE_RANGE, from_fd as libc::c_uint, u32::MAX, 0 as libc::c_uint) } == 0 {
        return;
    }
    let mut to_close = Vec::new();
    if let Ok(entries) = fs::read_dir("/proc/self/fd") {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && let Ok(fd) = name.parse::<i32>()
                && fd >= from_fd
            {
                to_close.push(fd);
            }
        }
    }
    for fd in to_close {
        let _ = unsafe { libc::close(fd) };
    }
}

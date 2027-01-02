//! Loads signed kernel modules from `/lib/modules/modules.order` using `finit_module`.
//!
//! No `kmod` or shell is bundled in production images (decision 0044). The kernel enforces
//! `CONFIG_MODULE_SIG_FORCE=y` so unsigned or tampered modules are rejected outright.

use std::ffi::CString;
use std::fs::{self, File};
use std::io;
use std::os::unix::io::AsRawFd;
use std::path::Path;

const ORDER_FILE: &str = "/lib/modules/modules.order";
const MOD_DIR: &str = "/lib/modules";

/// Loads every module listed in `/lib/modules/modules.order` with any matching `/proc/cmdline`
/// `<module>.<param>=<value>` arguments. Missing order files are a no-op (for module-free chips
/// and containers).
pub fn load_all() {
    let Ok(order) = fs::read_to_string(ORDER_FILE) else { return };
    let cmdline = fs::read_to_string("/proc/cmdline").unwrap_or_default();
    for line in order.lines() {
        let name = line.trim();
        if name.is_empty() || name.starts_with('#') {
            continue;
        }
        let path = Path::new(MOD_DIR).join(name);
        let mod_name = name.strip_suffix(".ko").unwrap_or(name);
        let params = module_params(&cmdline, mod_name);
        if let Err(error) = load_file(&path, &params) {
            eprintln!("init: module {name}: {error}");
        }
    }
}

/// Loads one kernel module file via `finit_module`, ignoring `EEXIST` when already loaded.
#[allow(unsafe_code)]
pub fn load_file(path: &Path, params: &str) -> io::Result<()> {
    let file = File::open(path)?;
    let c_params = CString::new(params).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in params"))?;
    // SAFETY: `file` holds a valid open fd for the duration of the syscall and `c_params` is a
    // valid NUL-terminated string. The kernel validates the ELF image and its signature.
    let rc = unsafe { libc::syscall(libc::SYS_finit_module, file.as_raw_fd(), c_params.as_ptr(), 0i32) };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EEXIST) {
        return Ok(());
    }
    Err(err)
}

/// Extracts kernel module parameters from `/proc/cmdline` matching `mod_name`, normalizing `-`
/// and `_` identically to `modprobe`.
pub fn module_params(cmdline: &str, mod_name: &str) -> String {
    let target = mod_name.replace('-', "_");
    let mut out = Vec::new();
    for token in cmdline.split_whitespace() {
        let Some((prefix, rest)) = token.split_once('.') else { continue };
        if prefix.replace('-', "_") == target && !rest.is_empty() {
            out.push(rest);
        }
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_and_normalizes_module_params() {
        let cmdline = "panic=3 mac80211_hwsim.radios=3 radio-core.skip_otp=y foo.bar=1 mac80211-hwsim.channels=2";
        assert_eq!(module_params(cmdline, "mac80211_hwsim"), "radios=3 channels=2");
        assert_eq!(module_params(cmdline, "radio_core"), "skip_otp=y");
        assert_eq!(module_params(cmdline, "cfg80211"), "");
        assert_eq!(module_params("panic=3 mt7915e.wed_enable=1", "mt7915e"), "wed_enable=1");
    }
}

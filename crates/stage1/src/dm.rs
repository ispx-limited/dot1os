//! Minimal Linux device-mapper ioctl wrapper for read-only `dm-verity` root setup (decision 0043).

use std::ffi::CStr;
use std::fs::OpenOptions;
use std::io;
use std::mem::size_of;
use std::os::unix::io::AsRawFd;
use std::path::Path;

const DM_VERSION_MAJOR: u32 = 4;
const DM_VERSION_MINOR: u32 = 0;
const DM_VERSION_PATCHLEVEL: u32 = 0;
const DM_READONLY_FLAG: u32 = 1 << 0;
const DM_NAME_LEN: usize = 128;
const DM_UUID_LEN: usize = 129;

const DM_IOCTL_TYPE: u32 = 0xfd;
const DM_DEV_CREATE_NR: u32 = 3;
const DM_DEV_SUSPEND_NR: u32 = 6;
const DM_TABLE_LOAD_NR: u32 = 9;

// Linux _IOWR(type, nr, size): dir=3 (read|write) << 30 | size << 16 | type << 8 | nr.
const fn dm_iowr(nr: u32, size: usize) -> libc::Ioctl {
    ((3u32 << 30) | ((size as u32) << 16) | (DM_IOCTL_TYPE << 8) | nr) as libc::Ioctl
}

const DM_DEV_CREATE: libc::Ioctl = dm_iowr(DM_DEV_CREATE_NR, size_of::<DmIoctl>());
const DM_DEV_SUSPEND: libc::Ioctl = dm_iowr(DM_DEV_SUSPEND_NR, size_of::<DmIoctl>());
const DM_TABLE_LOAD: libc::Ioctl = dm_iowr(DM_TABLE_LOAD_NR, size_of::<DmIoctl>());

/// `struct dm_ioctl` from `<linux/dm-ioctl.h>`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DmIoctl {
    pub version: [u32; 3],
    pub data_size: u32,
    pub data_start: u32,
    pub target_count: u32,
    pub open_count: i32,
    pub flags: u32,
    pub event_nr: u32,
    pub padding: u32,
    pub dev: u64,
    pub name: [u8; DM_NAME_LEN],
    pub uuid: [u8; DM_UUID_LEN],
    pub data: [u8; 7],
}

/// `struct dm_target_spec` from `<linux/dm-ioctl.h>`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DmTargetSpec {
    pub sector_start: u64,
    pub length: u64,
    pub status: i32,
    pub next: u32,
    pub target_type: [u8; 16],
}

/// Parameters describing one `dm-verity` image embedded inside the system slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerityParams {
    pub data_block_size: u64,
    pub hash_block_size: u64,
    pub data_blocks: u64,
    pub hash_start_block: u64,
    pub root_hash: String,
    pub salt: String,
}

impl VerityParams {
    /// Formats the kernel `dm-verity` target parameter line with `restart_on_corruption`.
    pub fn target_params(&self, dev: &Path) -> String {
        let dev_str = dev.to_string_lossy();
        format!(
            "1 {dev_str} {dev_str} {} {} {} {} sha256 {} {} 1 restart_on_corruption",
            self.data_block_size,
            self.hash_block_size,
            self.data_blocks,
            self.hash_start_block,
            self.root_hash,
            self.salt
        )
    }

    /// Number of 512-byte sectors covered by the verified SquashFS data area.
    pub fn sectors(&self) -> io::Result<u64> {
        self.data_blocks
            .checked_mul(self.data_block_size / 512)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "verity sector count overflow"))
    }
}

fn new_header(name: &str, data_size: usize) -> io::Result<DmIoctl> {
    if name.len() >= DM_NAME_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "dm device name too long"));
    }
    let mut hdr = DmIoctl {
        version: [DM_VERSION_MAJOR, DM_VERSION_MINOR, DM_VERSION_PATCHLEVEL],
        data_size: data_size as u32,
        data_start: size_of::<DmIoctl>() as u32,
        target_count: 0,
        open_count: 0,
        flags: DM_READONLY_FLAG,
        event_nr: 0,
        padding: 0,
        dev: 0,
        name: [0; DM_NAME_LEN],
        uuid: [0; DM_UUID_LEN],
        data: [0; 7],
    };
    hdr.name[..name.len()].copy_from_slice(name.as_bytes());
    Ok(hdr)
}

#[allow(unsafe_code)]
fn dm_call(fd: i32, op: libc::Ioctl, buf: &mut [u8]) -> io::Result<()> {
    // SAFETY: `buf` is aligned via callers holding `Vec<u64>` backing or `DmIoctl`
    // and its length matches `hdr.data_size`.
    let rc = unsafe { libc::ioctl(fd, op, buf.as_mut_ptr()) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Decodes Linux kernel `old_encode_dev` / `huge_encode_dev` `dev_t` into `(major, minor)`.
fn decode_dev(dev: u64) -> (u32, u32) {
    let major = ((dev & 0xfff00) >> 8) as u32;
    let minor = ((dev & 0xff) | ((dev >> 12) & 0xfff00)) as u32;
    (major, minor)
}

/// Creates, loads, and activates a read-only `dm-verity` device `/dev/<name>`, returning its path.
#[allow(unsafe_code)]
pub fn open_verity(name: &str, backing: &Path, params: &VerityParams) -> io::Result<std::path::PathBuf> {
    let ctrl = OpenOptions::new().read(true).write(true).open("/dev/mapper/control")?;
    let fd = ctrl.as_raw_fd();

    // 1. Create the mapped device.
    let mut create = new_header(name, size_of::<DmIoctl>())?;
    let mut create_buf = vec![0u64; size_of::<DmIoctl>().div_ceil(8)];
    // SAFETY: `create_buf` is valid writable memory of at least `size_of::<DmIoctl>()` bytes.
    let create_bytes =
        unsafe { std::slice::from_raw_parts_mut(create_buf.as_mut_ptr().cast::<u8>(), size_of::<DmIoctl>()) };
    // SAFETY: `DmIoctl` is `#[repr(C)]` plain integers and byte arrays with no padding traps.
    create_bytes.copy_from_slice(unsafe {
        std::slice::from_raw_parts((&create as *const DmIoctl).cast::<u8>(), size_of::<DmIoctl>())
    });
    dm_call(fd, DM_DEV_CREATE, create_bytes)?;
    // SAFETY: `create_bytes` holds `size_of::<DmIoctl>()` initialized bytes written by `DM_DEV_CREATE`.
    create = unsafe { std::ptr::read_unaligned(create_bytes.as_ptr().cast::<DmIoctl>()) };
    let (major, minor) = decode_dev(create.dev);

    // 2. Load the read-only verity target table.
    let sectors = params.sectors()?;
    let param_str = params.target_params(backing);
    let param_len = param_str.len() + 1;
    let aligned_params = param_len.next_multiple_of(8);
    let total = size_of::<DmIoctl>() + size_of::<DmTargetSpec>() + aligned_params;
    let mut load = new_header(name, total)?;
    load.target_count = 1;
    load.flags = DM_READONLY_FLAG;
    let mut spec = DmTargetSpec {
        sector_start: 0,
        length: sectors,
        status: 0,
        next: (size_of::<DmTargetSpec>() + aligned_params) as u32,
        target_type: [0; 16],
    };
    spec.target_type[..6].copy_from_slice(b"verity");

    let mut load_buf = vec![0u64; total.div_ceil(8)];
    // SAFETY: `load_buf` is allocated with at least `total` initialized zero bytes.
    let load_bytes = unsafe { std::slice::from_raw_parts_mut(load_buf.as_mut_ptr().cast::<u8>(), total) };
    let hdr_end = size_of::<DmIoctl>();
    let spec_end = hdr_end + size_of::<DmTargetSpec>();
    // SAFETY: `DmIoctl` is `#[repr(C)]` plain integers and byte arrays.
    load_bytes[..hdr_end].copy_from_slice(unsafe {
        std::slice::from_raw_parts((&load as *const DmIoctl).cast::<u8>(), size_of::<DmIoctl>())
    });
    // SAFETY: `DmTargetSpec` is `#[repr(C)]` plain integers and byte arrays.
    load_bytes[hdr_end..spec_end].copy_from_slice(unsafe {
        std::slice::from_raw_parts((&spec as *const DmTargetSpec).cast::<u8>(), size_of::<DmTargetSpec>())
    });
    load_bytes[spec_end..spec_end + param_str.len()].copy_from_slice(param_str.as_bytes());
    dm_call(fd, DM_TABLE_LOAD, load_bytes)?;

    // 3. Resume (activate) the table (DM_DEV_SUSPEND without DM_SUSPEND_FLAG activates inactive table).
    let resume = new_header(name, size_of::<DmIoctl>())?;
    let mut resume_buf = vec![0u64; size_of::<DmIoctl>().div_ceil(8)];
    // SAFETY: `resume_buf` is valid writable memory of at least `size_of::<DmIoctl>()` bytes.
    let resume_bytes =
        unsafe { std::slice::from_raw_parts_mut(resume_buf.as_mut_ptr().cast::<u8>(), size_of::<DmIoctl>()) };
    // SAFETY: `DmIoctl` is `#[repr(C)]` plain integers and byte arrays.
    resume_bytes.copy_from_slice(unsafe {
        std::slice::from_raw_parts((&resume as *const DmIoctl).cast::<u8>(), size_of::<DmIoctl>())
    });
    dm_call(fd, DM_DEV_SUSPEND, resume_bytes)?;

    // Create `/dev/<name>` directly from the returned major:minor (no udev in stage 1).
    let node = std::path::PathBuf::from(format!("/dev/{name}"));
    if !node.exists() {
        let dev_id = rustix::fs::makedev(major, minor);
        let c_node = std::ffi::CString::new(node.to_string_lossy().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad dm node name"))?;
        let mode = rustix::fs::Mode::from_raw_mode(0o600);
        rustix::fs::mknodat(
            rustix::fs::CWD,
            CStr::from_bytes_with_nul(c_node.as_bytes_with_nul()).unwrap(),
            rustix::fs::FileType::BlockDevice,
            mode,
            dev_id,
        )?;
    }
    Ok(node)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dm_uapi_struct_sizes_match_linux_headers() {
        assert_eq!(size_of::<DmIoctl>(), 312);
        assert_eq!(size_of::<DmTargetSpec>(), 40);
    }

    #[test]
    fn formats_verity_target_params_and_sectors() {
        let p = VerityParams {
            data_block_size: 4096,
            hash_block_size: 4096,
            data_blocks: 1024,
            hash_start_block: 1024,
            root_hash: "abcd".into(),
            salt: "0102".into(),
        };
        assert_eq!(p.sectors().unwrap(), 8192);
        assert_eq!(
            p.target_params(Path::new("/dev/ubiblock0_0")),
            "1 /dev/ubiblock0_0 /dev/ubiblock0_0 4096 4096 1024 1024 sha256 abcd 0102 1 restart_on_corruption"
        );
    }
}

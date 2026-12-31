//! Raw flash backend interface with Linux MTD and in-memory simulated implementations (decision 0005).

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Narrow interface for raw flash partition operations.
pub trait Hardware: Send {
    /// Returns `(page, block, size)` in bytes.
    fn shape(&self) -> (u32, u32, u32);
    fn read(&self, at: u32, into: &mut [u8]) -> io::Result<()>;
    fn write(&self, at: u32, bytes: &[u8]) -> io::Result<()>;
    fn erase(&self, at: u32, length: u32) -> io::Result<()>;
    fn is_bad(&self, at: u32) -> io::Result<bool>;
    fn bad_blocks(&self) -> io::Result<u32>;
}

/// Linux MTD character device backend (`/sys/class/mtd` and `/dev/mtdN`).
pub struct Linux {
    folder: PathBuf,
    device: File,
    pub size: u32,
    pub page: u32,
    pub block: u32,
}

impl Linux {
    pub fn open(name: &str, write: bool) -> io::Result<Linux> {
        let mut found = None;
        for entry in fs::read_dir("/sys/class/mtd")? {
            let folder = entry?.path();
            let device = folder.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_string();
            // Each has a second device that can only be read, such as `mtd0ro`.
            if device.ends_with("ro") || read_sysfs(&folder, "name")? != name {
                continue;
            }
            if found.replace((folder, device)).is_some() {
                return Err(io::Error::other(format!("two parts of the flash are called {name}")));
            }
        }
        let (folder, device) =
            found.ok_or_else(|| io::Error::other(format!("no part of the flash is called {name}")))?;
        let number = |file| read_sysfs(&folder, file)?.parse().map_err(|_| io::Error::from(io::ErrorKind::InvalidData));
        Ok(Linux {
            device: OpenOptions::new().read(true).write(write).open(Path::new("/dev").join(device))?,
            size: number("size")?,
            page: number("writesize")?,
            block: number("erasesize")?,
            folder,
        })
    }
}

fn read_sysfs(folder: &Path, file: &str) -> io::Result<String> {
    Ok(fs::read_to_string(folder.join(file))?.trim().to_string())
}

impl Hardware for Linux {
    fn shape(&self) -> (u32, u32, u32) {
        (self.page, self.block, self.size)
    }

    fn read(&self, at: u32, into: &mut [u8]) -> io::Result<()> {
        self.device.read_exact_at(into, at.into())
    }

    fn write(&self, at: u32, bytes: &[u8]) -> io::Result<()> {
        self.device.write_all_at(bytes, at.into())
    }

    #[allow(unsafe_code)]
    fn erase(&self, at: u32, length: u32) -> io::Result<()> {
        use rustix::ioctl::{Setter, ioctl, opcode};
        /// `struct erase_info_user` of `mtd/mtd-abi.h`.
        #[repr(C)]
        struct EraseInfo {
            start: u32,
            length: u32,
        }
        const MEMERASE: rustix::ioctl::Opcode = opcode::write::<EraseInfo>(b'M', 2);
        let info = EraseInfo { start: at, length };
        // SAFETY: MEMERASE reads one `erase_info_user` and writes nothing back, and
        // `EraseInfo` has its layout. The kernel checks the range against the device
        // that is open, so it cannot reach another part.
        unsafe { ioctl(&self.device, Setter::<MEMERASE, EraseInfo>::new(info))? };
        Ok(())
    }

    #[allow(unsafe_code)]
    fn is_bad(&self, at: u32) -> io::Result<bool> {
        use rustix::ioctl::{Ioctl, IoctlOutput, Opcode, ioctl, opcode};
        use std::os::raw::c_void;
        const MEMGETBADBLOCK: Opcode = opcode::write::<i64>(b'M', 11);
        struct GetBadBlock(i64);
        // SAFETY: `MEMGETBADBLOCK` matches `_IOW('M', 11, __kernel_loff_t)`, reads one `i64`
        // offset, and returns 0 (good), 1 (bad), or a negative errno without writing back.
        unsafe impl Ioctl for GetBadBlock {
            type Output = i32;
            const IS_MUTATING: bool = false;
            fn opcode(&self) -> Opcode {
                MEMGETBADBLOCK
            }
            fn as_ptr(&mut self) -> *mut c_void {
                (&mut self.0 as *mut i64).cast()
            }
            unsafe fn output_from_ptr(out: IoctlOutput, _extract_output: *mut c_void) -> rustix::io::Result<i32> {
                Ok(out)
            }
        }
        // SAFETY: `GetBadBlock` implements `Ioctl` for `MEMGETBADBLOCK` with an initialized `i64` offset.
        match unsafe { ioctl(&self.device, GetBadBlock(i64::from(at))) } {
            Ok(val) => Ok(val > 0),
            Err(err) if err == rustix::io::Errno::OPNOTSUPP || err == rustix::io::Errno::NOSYS => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    fn bad_blocks(&self) -> io::Result<u32> {
        match read_sysfs(&self.folder, "bad_blocks") {
            Ok(count) => count.parse().map_err(|_| io::ErrorKind::InvalidData.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error),
        }
    }
}

struct SimState {
    bytes: Vec<u8>,
    bad: BTreeSet<u32>,
    writes: usize,
    erases: usize,
    fail_read: Option<io::ErrorKind>,
    fail_write: Option<io::ErrorKind>,
    fail_erase: Option<io::ErrorKind>,
}

/// In-memory simulated raw flash partition enforcing NAND geometry, AND-writes, and bad blocks.
pub struct Simulated {
    page: u32,
    block: u32,
    writable: bool,
    state: Mutex<SimState>,
}

impl Simulated {
    pub fn new(page: u32, block: u32, size: u32, writable: bool) -> Simulated {
        assert!(page > 0 && block > 0 && size > 0 && block.is_multiple_of(page) && size.is_multiple_of(block));
        Simulated {
            page,
            block,
            writable,
            state: Mutex::new(SimState {
                bytes: vec![0xff; size as usize],
                bad: BTreeSet::new(),
                writes: 0,
                erases: 0,
                fail_read: None,
                fail_write: None,
                fail_erase: None,
            }),
        }
    }

    pub fn mark_bad(&self, at: u32) {
        let eb = at / self.block * self.block;
        self.state.lock().unwrap().bad.insert(eb);
    }

    pub fn fail_next_read(&self, kind: io::ErrorKind) {
        self.state.lock().unwrap().fail_read = Some(kind);
    }

    pub fn fail_next_write(&self, kind: io::ErrorKind) {
        self.state.lock().unwrap().fail_write = Some(kind);
    }

    pub fn fail_next_erase(&self, kind: io::ErrorKind) {
        self.state.lock().unwrap().fail_erase = Some(kind);
    }

    pub fn writes(&self) -> usize {
        self.state.lock().unwrap().writes
    }

    pub fn erases(&self) -> usize {
        self.state.lock().unwrap().erases
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.state.lock().unwrap().bytes.clone()
    }
}

impl Hardware for Simulated {
    fn shape(&self) -> (u32, u32, u32) {
        (self.page, self.block, self.state.lock().unwrap().bytes.len() as u32)
    }

    fn read(&self, at: u32, into: &mut [u8]) -> io::Result<()> {
        let mut s = self.state.lock().unwrap();
        if let Some(kind) = s.fail_read.take() {
            return Err(io::Error::from(kind));
        }
        let start = at as usize;
        let end = start.checked_add(into.len()).ok_or_else(|| io::Error::other("read overflows partition"))?;
        if end > s.bytes.len() {
            return Err(io::Error::other("read is outside partition"));
        }
        into.copy_from_slice(&s.bytes[start..end]);
        Ok(())
    }

    fn write(&self, at: u32, bytes: &[u8]) -> io::Result<()> {
        if !self.writable {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let mut s = self.state.lock().unwrap();
        if let Some(kind) = s.fail_write.take() {
            return Err(io::Error::from(kind));
        }
        if !at.is_multiple_of(self.page) || !(bytes.len() as u32).is_multiple_of(self.page) {
            return Err(io::Error::other("write is not page-aligned"));
        }
        let start = at as usize;
        let end = start.checked_add(bytes.len()).ok_or_else(|| io::Error::other("write overflows partition"))?;
        if end > s.bytes.len() {
            return Err(io::Error::other("write is outside partition"));
        }
        let first_eb = at / self.block * self.block;
        let last_eb = if bytes.is_empty() { first_eb } else { ((end - 1) as u32) / self.block * self.block };
        let mut eb = first_eb;
        while eb <= last_eb {
            if s.bad.contains(&eb) {
                return Err(io::Error::other("write hits a bad eraseblock"));
            }
            eb = eb.saturating_add(self.block);
        }
        for (dst, src) in s.bytes[start..end].iter_mut().zip(bytes) {
            *dst &= *src;
        }
        s.writes += 1;
        Ok(())
    }

    fn erase(&self, at: u32, length: u32) -> io::Result<()> {
        if !self.writable {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let mut s = self.state.lock().unwrap();
        if let Some(kind) = s.fail_erase.take() {
            return Err(io::Error::from(kind));
        }
        if !at.is_multiple_of(self.block) || !length.is_multiple_of(self.block) {
            return Err(io::Error::other("erase is not eraseblock-aligned"));
        }
        let end = at.checked_add(length).ok_or_else(|| io::Error::other("erase overflows partition"))?;
        if end as usize > s.bytes.len() {
            return Err(io::Error::other("erase is outside partition"));
        }
        let mut eb = at;
        while eb < end {
            if s.bad.contains(&eb) {
                return Err(io::Error::other("erase hits a bad eraseblock"));
            }
            eb += self.block;
        }
        s.bytes[at as usize..end as usize].fill(0xff);
        s.erases += 1;
        Ok(())
    }

    fn is_bad(&self, at: u32) -> io::Result<bool> {
        let s = self.state.lock().unwrap();
        if at as usize >= s.bytes.len() {
            return Err(io::Error::other("bad-block check is outside partition"));
        }
        Ok(s.bad.contains(&(at / self.block * self.block)))
    }

    fn bad_blocks(&self) -> io::Result<u32> {
        Ok(self.state.lock().unwrap().bad.len() as u32)
    }
}

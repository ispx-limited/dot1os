//! Raw flash, as the kernel shows it. A part of it is read freely, written one
//! page at a time, and written again only after it was erased.

pub mod ubi;

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

pub struct Part {
    folder: PathBuf,
    device: File,
    pub size: u32,
    /// The smallest piece that can be written.
    pub page: u32,
    /// The smallest piece that can be erased.
    pub block: u32,
}

impl Part {
    /// Opens the part with this name. It is an error if there are two.
    pub fn open(name: &str) -> io::Result<Part> {
        Part::open_for(name, true)
    }

    /// The same for a part that is never written, such as one that the kernel does not let anybody write.
    pub fn open_to_read(name: &str) -> io::Result<Part> {
        Part::open_for(name, false)
    }

    fn open_for(name: &str, write: bool) -> io::Result<Part> {
        let mut found = None;
        for entry in fs::read_dir("/sys/class/mtd")? {
            let folder = entry?.path();
            let device = folder.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_string();
            // Each has a second device that can only be read, such as `mtd0ro`.
            if device.ends_with("ro") || read(&folder, "name")? != name {
                continue;
            }
            if found.replace((folder, device)).is_some() {
                return Err(io::Error::other(format!("two parts of the flash are called {name}")));
            }
        }
        let (folder, device) =
            found.ok_or_else(|| io::Error::other(format!("no part of the flash is called {name}")))?;
        let number = |file| read(&folder, file)?.parse().map_err(|_| io::Error::from(io::ErrorKind::InvalidData));
        Ok(Part {
            device: OpenOptions::new().read(true).write(write).open(Path::new("/dev").join(device))?,
            size: number("size")?,
            page: number("writesize")?,
            block: number("erasesize")?,
            folder,
        })
    }

    /// How many blocks are worn out. Some kinds of flash cannot say, and have none.
    pub fn bad_blocks(&self) -> io::Result<u32> {
        match read(&self.folder, "bad_blocks") {
            Ok(count) => count.parse().map_err(|_| io::ErrorKind::InvalidData.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error),
        }
    }

    pub fn read(&self, at: u32, into: &mut [u8]) -> io::Result<()> {
        self.device.read_exact_at(into, at.into())
    }

    pub fn write(&self, at: u32, bytes: &[u8]) -> io::Result<()> {
        self.device.write_all_at(bytes, at.into())
    }

    /// Erases whole blocks. Everything in them becomes 0xff.
    #[allow(unsafe_code)]
    pub fn erase(&self, at: u32, length: u32) -> io::Result<()> {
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
}

/// CRC-32, as in Ethernet and zlib. Whatever is kept on flash has one.
pub fn checksum(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |sum, byte| (sum >> 8) ^ SUMS[usize::from(sum as u8 ^ byte)])
}

/// The checksum of every byte, so that half a megabyte does not take eight steps for each.
static SUMS: [u32; 256] = {
    let mut sums = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        let mut sum = byte as u32;
        let mut bit = 0;
        while bit < 8 {
            sum = (sum >> 1) ^ (0xedb8_8320 & (sum & 1).wrapping_neg());
            bit += 1;
        }
        sums[byte] = sum;
        byte += 1;
    }
    sums
};

fn read(folder: &Path, file: &str) -> io::Result<String> {
    Ok(fs::read_to_string(folder.join(file))?.trim().to_string())
}

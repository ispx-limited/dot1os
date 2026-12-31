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

    /// Returns whether the eraseblock starting at `at` is marked bad by the flash driver.
    #[allow(unsafe_code)]
    pub fn is_bad(&self, at: u32) -> io::Result<bool> {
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

    /// Erases every good eraseblock in this partition, skipping factory or worn bad blocks.
    pub fn erase_all(&self) -> io::Result<()> {
        let mut at = 0u32;
        while at < self.size {
            let len = self.block.min(self.size - at);
            if !self.is_bad(at)? {
                self.erase(at, len)?;
            }
            at = at.saturating_add(self.block);
        }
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

/// Reads the slot digit (`b'1'` or `b'2'`) from either an eraseblock boot flag (`eb<idx>:<off>:01`)
/// or a CRC-32 U-Boot environment key.
pub fn read_slot(part_name: &str, spec: &str) -> io::Result<u8> {
    if let Some((eb_idx, byte_off)) = parse_eb_spec(spec) {
        let part = Part::open_to_read(part_name)?;
        let eb_start =
            eb_idx.checked_mul(part.block).ok_or_else(|| io::Error::other("boot flag eraseblock offset overflows"))?;
        let eb_end =
            eb_start.checked_add(part.block).ok_or_else(|| io::Error::other("boot flag eraseblock end overflows"))?;
        if part.size < eb_end || byte_off >= part.block as usize {
            return Err(io::Error::other("boot flag offset is outside the partition"));
        }
        let mut flag = [0u8; 1];
        part.read(eb_start + byte_off as u32, &mut flag)?;
        return decode_eb_flag(flag[0]);
    }
    read_uboot_slot(part_name, spec)
}

/// Parses an eraseblock boot-flag specification of the form `eb<idx>:<off>:01`.
pub fn parse_eb_spec(spec: &str) -> Option<(u32, usize)> {
    let rest = spec.strip_prefix("eb")?;
    let mut parts = rest.split(':');
    let eb_idx = parts.next()?.parse::<u32>().ok()?;
    let byte_off = parts.next()?.parse::<usize>().ok()?;
    let encoding = parts.next()?;
    if parts.next().is_some() || encoding != "01" {
        return None;
    }
    Some((eb_idx, byte_off))
}

/// Decodes a single ASCII boot-flag byte (`'0'` or erased `0xff` -> slot 1, `'1'` -> slot 2).
pub fn decode_eb_flag(byte: u8) -> io::Result<u8> {
    match byte {
        b'0' | 0xff => Ok(b'1'),
        b'1' => Ok(b'2'),
        _ => Err(io::Error::other("unexpected boot flag byte")),
    }
}

/// Reads the slot digit (`b'1'` or `b'2'`) from a CRC-32 U-Boot environment partition.
pub fn read_uboot_slot(part_name: &str, key: &str) -> io::Result<u8> {
    let part = Part::open_to_read(part_name)?;
    let mut bytes = vec![0u8; 16384.min(part.size as usize)];
    part.read(0, &mut bytes)?;
    parse_uboot_slot(&bytes, key)
}

/// Parses `key=1` or `key=2` from a U-Boot environment blob whose first 4 bytes are CRC-32.
/// Does not require the full partition size so stage-1 boot stays fast.
pub fn parse_uboot_slot(bytes: &[u8], key: &str) -> io::Result<u8> {
    let texts = bytes.get(4..).ok_or_else(|| io::Error::other("bootloader settings too short"))?;
    for text in texts.split(|&b| b == 0).take_while(|t| !t.is_empty()) {
        if let Some(value) = text.strip_prefix(key.as_bytes()).and_then(|rest| rest.strip_prefix(b"=")) {
            return match value {
                b"1" => Ok(b'1'),
                b"2" => Ok(b'2'),
                _ => Err(io::Error::other("bootloader slot is neither 1 nor 2")),
            };
        }
    }
    Err(io::Error::other("bootloader has no setting for the slot"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_uboot_slot_setting() {
        let mut buf = vec![0u8; 128];
        let body = b"boot_part_ready=3\0boot_part=2\0baudrate=115200\0";
        buf[4..4 + body.len()].copy_from_slice(body);
        assert_eq!(parse_uboot_slot(&buf, "boot_part").unwrap(), b'2');
        assert!(parse_uboot_slot(&buf, "missing").is_err());
        let mut bad = vec![0u8; 64];
        bad[4..15].copy_from_slice(b"boot_part=3");
        assert!(parse_uboot_slot(&bad, "boot_part").is_err());
    }

    #[test]
    fn parses_eb_boot_flag_spec_and_byte() {
        assert_eq!(parse_eb_spec("eb5:4095:01"), Some((5, 4095)));
        assert_eq!(parse_eb_spec("eb0:0:01"), Some((0, 0)));
        assert_eq!(parse_eb_spec("boot_part"), None);
        assert_eq!(parse_eb_spec("eb5:4095:02"), None);
        assert_eq!(parse_eb_spec("eb5:4095"), None);
        assert_eq!(parse_eb_spec("eb5:4095:01:extra"), None);
        assert_eq!(decode_eb_flag(b'0').unwrap(), b'1');
        assert_eq!(decode_eb_flag(0xff).unwrap(), b'1');
        assert_eq!(decode_eb_flag(b'1').unwrap(), b'2');
        assert!(decode_eb_flag(b'2').is_err());
        assert!(decode_eb_flag(0x00).is_err());
    }
}

//! Raw flash, as the kernel shows it. A part of it is read freely, written one
//! page at a time, and written again only after it was erased.

pub mod hardware;
pub mod ubi;

use hardware::{Hardware, Linux};
use std::io;

pub struct Part {
    backend: Box<dyn Hardware>,
    pub size: u32,
    /// The smallest piece that can be written.
    pub page: u32,
    /// The smallest piece that can be erased.
    pub block: u32,
}

impl Part {
    /// Opens the part with this name. It is an error if there are two.
    pub fn open(name: &str) -> io::Result<Part> {
        Ok(Part::on(Linux::open(name, true)?))
    }

    /// The same for a part that is never written, such as one that the kernel does not let anybody write.
    pub fn open_to_read(name: &str) -> io::Result<Part> {
        Ok(Part::on(Linux::open(name, false)?))
    }

    /// Wraps any flash backend (Linux MTD or simulated).
    pub fn on(backend: impl Hardware + 'static) -> Part {
        let (page, block, size) = backend.shape();
        Part { backend: Box::new(backend), size, page, block }
    }

    /// How many blocks are worn out. Some kinds of flash cannot say, and have none.
    pub fn bad_blocks(&self) -> io::Result<u32> {
        self.backend.bad_blocks()
    }

    pub fn read(&self, at: u32, into: &mut [u8]) -> io::Result<()> {
        self.backend.read(at, into)
    }

    pub fn write(&self, at: u32, bytes: &[u8]) -> io::Result<()> {
        self.backend.write(at, bytes)
    }

    /// Erases whole blocks. Everything in them becomes 0xff.
    pub fn erase(&self, at: u32, length: u32) -> io::Result<()> {
        self.backend.erase(at, length)
    }

    /// Returns whether the eraseblock starting at `at` is marked bad by the flash driver.
    pub fn is_bad(&self, at: u32) -> io::Result<bool> {
        self.backend.is_bad(at)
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

/// Reads the slot digit (`b'1'` or `b'2'`) from either an eraseblock boot flag (`eb<idx>:<off>:01`)
/// or a CRC-32 U-Boot environment key.
pub fn read_slot(part_name: &str, spec: &str) -> io::Result<u8> {
    let part = Part::open_to_read(part_name)?;
    read_slot_from(&part, spec)
}

/// Reads the slot digit from an already-opened partition.
pub fn read_slot_from(part: &Part, spec: &str) -> io::Result<u8> {
    if let Some((eb_idx, byte_off)) = parse_eb_spec(spec) {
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
    read_uboot_slot_from(part, spec)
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
    read_uboot_slot_from(&part, key)
}

/// Reads the slot digit from an already-opened U-Boot environment partition.
pub fn read_uboot_slot_from(part: &Part, key: &str) -> io::Result<u8> {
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
    use std::sync::Arc;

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

    struct Shared(Arc<hardware::Simulated>);

    impl Hardware for Shared {
        fn shape(&self) -> (u32, u32, u32) {
            self.0.shape()
        }
        fn read(&self, at: u32, into: &mut [u8]) -> io::Result<()> {
            self.0.read(at, into)
        }
        fn write(&self, at: u32, bytes: &[u8]) -> io::Result<()> {
            self.0.write(at, bytes)
        }
        fn erase(&self, at: u32, length: u32) -> io::Result<()> {
            self.0.erase(at, length)
        }
        fn is_bad(&self, at: u32) -> io::Result<bool> {
            self.0.is_bad(at)
        }
        fn bad_blocks(&self) -> io::Result<u32> {
            self.0.bad_blocks()
        }
    }

    #[test]
    fn simulated_flash_enforces_nand_rules_bad_blocks_and_errors() {
        let sim = Arc::new(hardware::Simulated::new(16, 64, 256, true));
        let part = Part::on(Shared(Arc::clone(&sim)));

        // Page-aligned write and NAND AND-masking behavior.
        let mut p0 = [0xffu8; 16];
        p0[0] = 0b1111_0000;
        part.write(0, &p0).unwrap();
        let mut p0_more = [0xffu8; 16];
        p0_more[0] = 0b0011_1100;
        part.write(0, &p0_more).unwrap();
        let mut back = [0u8; 16];
        part.read(0, &mut back).unwrap();
        assert_eq!(back[0], 0b0011_0000);

        // Alignment and bounds refusals.
        assert!(part.write(1, &p0).is_err());
        assert!(part.write(0, &[0u8; 8]).is_err());
        assert!(part.write(256, &p0).is_err());
        assert!(part.erase(16, 64).is_err());
        assert!(part.erase(0, 32).is_err());
        assert!(part.erase(256, 64).is_err());
        assert!(part.read(250, &mut [0u8; 16]).is_err());

        // Bad block handling and erase_all skips bad blocks.
        sim.mark_bad(64);
        assert_eq!(part.bad_blocks().unwrap(), 1);
        assert!(part.is_bad(64).unwrap());
        assert!(!part.is_bad(0).unwrap());
        assert!(part.write(64, &p0).is_err());
        assert!(part.erase(64, 64).is_err());
        part.erase_all().unwrap();
        part.read(0, &mut back).unwrap();
        assert_eq!(back, [0xffu8; 16]);
        assert_eq!(sim.erases(), 3);

        // Injected read/write/erase errors propagate without corrupting stored bytes.
        part.write(0, &[0x55u8; 16]).unwrap();
        sim.fail_next_read(io::ErrorKind::UnexpectedEof);
        assert_eq!(part.read(0, &mut back).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        sim.fail_next_write(io::ErrorKind::WriteZero);
        assert_eq!(part.write(0, &[0x00u8; 16]).unwrap_err().kind(), io::ErrorKind::WriteZero);
        sim.fail_next_erase(io::ErrorKind::Other);
        assert_eq!(part.erase(0, 64).unwrap_err().kind(), io::ErrorKind::Other);
        part.read(0, &mut back).unwrap();
        assert_eq!(back, [0x55u8; 16]);

        // Read-only partition refuses writes and erases.
        let ro = Part::on(hardware::Simulated::new(16, 64, 128, false));
        assert_eq!(ro.write(0, &[0u8; 16]).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(ro.erase(0, 64).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn read_slot_from_works_for_eb_flag_and_uboot_env() {
        let sim = Arc::new(hardware::Simulated::new(16, 64, 512, true));
        let part = Part::on(Shared(Arc::clone(&sim)));
        assert_eq!(read_slot_from(&part, "eb5:15:01").unwrap(), b'1');
        let mut page = [0xffu8; 16];
        page[15] = b'0';
        part.write(5 * 64, &page).unwrap();
        assert_eq!(read_slot_from(&part, "eb5:15:01").unwrap(), b'1');
        part.erase(5 * 64, 64).unwrap();
        page[15] = b'1';
        part.write(5 * 64, &page).unwrap();
        assert_eq!(read_slot_from(&part, "eb5:15:01").unwrap(), b'2');
        part.erase(5 * 64, 64).unwrap();
        page[15] = b'X';
        part.write(5 * 64, &page).unwrap();
        assert!(read_slot_from(&part, "eb5:15:01").is_err());
        assert!(read_slot_from(&part, "eb9:0:01").is_err());

        // U-Boot CRC-32 env format.
        let mut env = [0u8; 64];
        let body = b"boot_part=2\0baudrate=115200\0";
        env[4..4 + body.len()].copy_from_slice(body);
        let sum = checksum(&env[4..]);
        env[..4].copy_from_slice(&sum.to_le_bytes());
        part.erase(0, 64).unwrap();
        part.write(0, &env).unwrap();
        assert_eq!(read_slot_from(&part, "boot_part").unwrap(), b'2');
        assert!(read_slot_from(&part, "missing").is_err());
    }
}

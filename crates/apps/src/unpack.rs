//! Safe OCI layer unpacker: RFC 1952 gzip / RFC 1951 DEFLATE and POSIX/PAX tar.
//!
//! Enforces decision 0039 invariants: refuses path traversal (`..`), absolute paths,
//! writes through symlinks, char/block devices and FIFOs; strips setuid/setgid bits;
//! enforces a decompression byte cap; handles OCI whiteouts.

#[cfg(test)]
use std::fs::File;
use std::fs::{self, OpenOptions};
#[cfg(test)]
use std::io::Read;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

const MAX_BITS: usize = 15;
const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

const LEN_BASE: [usize; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [usize; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] =
    [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    bits: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> BitReader<'a> {
        BitReader { data, pos: 0, buf: 0, bits: 0 }
    }

    fn ensure(&mut self, n: u32) -> Result<(), String> {
        while self.bits < n && self.pos < self.data.len() {
            self.buf |= (self.data[self.pos] as u64) << self.bits;
            self.pos += 1;
            self.bits += 8;
        }
        if self.bits < n {
            return Err("unexpected end of compressed layer".into());
        }
        Ok(())
    }

    fn read_bits(&mut self, n: u32) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        self.ensure(n)?;
        let val = (self.buf & ((1u64 << n) - 1)) as u32;
        self.buf >>= n;
        self.bits -= n;
        Ok(val)
    }

    fn align_byte(&mut self) {
        let drop_bits = self.bits & 7;
        self.buf >>= drop_bits;
        self.bits -= drop_bits;
    }

    fn read_bytes(&mut self, count: usize) -> Result<&'a [u8], String> {
        // Put back any whole buffered bytes before slicing directly from `data`.
        let buffered_bytes = (self.bits / 8) as usize;
        self.pos = self.pos.saturating_sub(buffered_bytes);
        self.buf = 0;
        self.bits = 0;
        let end = self.pos.checked_add(count).ok_or_else(|| "compressed length overflow".to_string())?;
        let slice = self.data.get(self.pos..end).ok_or_else(|| "unexpected end of compressed layer".to_string())?;
        self.pos = end;
        Ok(slice)
    }

    fn consumed(&self) -> usize {
        self.pos.saturating_sub((self.bits / 8) as usize)
    }
}

struct Huffman {
    counts: [u16; MAX_BITS + 1],
    symbols: Vec<u16>,
}

impl Huffman {
    fn build(lengths: &[u8]) -> Result<Huffman, String> {
        let mut counts = [0u16; MAX_BITS + 1];
        for &len in lengths {
            if len as usize > MAX_BITS {
                return Err("invalid Huffman code length".into());
            }
            if len > 0 {
                counts[len as usize] += 1;
            }
        }
        let mut offsets = [0usize; MAX_BITS + 1];
        let mut left = 1i32;
        for len in 1..=MAX_BITS {
            left <<= 1;
            left -= counts[len] as i32;
            if left < 0 {
                return Err("oversubscribed Huffman table".into());
            }
            offsets[len] = if len == 1 { 0 } else { offsets[len - 1] + counts[len - 1] as usize };
        }
        let total: usize = counts[1..].iter().map(|&c| c as usize).sum();
        let mut symbols = vec![0u16; total];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let idx = offsets[len as usize];
                symbols[idx] = sym as u16;
                offsets[len as usize] += 1;
            }
        }
        Ok(Huffman { counts, symbols })
    }

    fn decode(&self, br: &mut BitReader<'_>) -> Result<u16, String> {
        let mut code = 0u32;
        let mut first = 0u32;
        let mut index = 0usize;
        for len in 1..=MAX_BITS {
            code |= br.read_bits(1)?;
            let count = self.counts[len] as u32;
            if code < first + count {
                return Ok(self.symbols[index + (code - first) as usize]);
            }
            index += count as usize;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("invalid Huffman symbol".into())
    }
}

fn fixed_tables() -> Result<(Huffman, Huffman), String> {
    let mut litlen = [0u8; 288];
    litlen[..144].fill(8);
    litlen[144..256].fill(9);
    litlen[256..280].fill(7);
    litlen[280..288].fill(8);
    let dist = [5u8; 32];
    Ok((Huffman::build(&litlen)?, Huffman::build(&dist)?))
}

fn dynamic_tables(br: &mut BitReader<'_>) -> Result<(Huffman, Huffman), String> {
    let hlit = br.read_bits(5)? as usize + 257;
    let hdist = br.read_bits(5)? as usize + 1;
    let hclen = br.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err("invalid dynamic Huffman counts".into());
    }
    let mut cl_lens = [0u8; 19];
    for i in 0..hclen {
        cl_lens[CL_ORDER[i]] = br.read_bits(3)? as u8;
    }
    let cl_huff = Huffman::build(&cl_lens)?;
    let total = hlit + hdist;
    let mut lens = vec![0u8; total];
    let mut i = 0;
    while i < total {
        let sym = cl_huff.decode(br)?;
        match sym {
            0..=15 => {
                lens[i] = sym as u8;
                i += 1;
            }
            16 => {
                if i == 0 {
                    return Err("invalid repeat code".into());
                }
                let repeat = br.read_bits(2)? as usize + 3;
                let prev = lens[i - 1];
                if i + repeat > total {
                    return Err("Huffman repeat overflows table".into());
                }
                lens[i..i + repeat].fill(prev);
                i += repeat;
            }
            17 => {
                let repeat = br.read_bits(3)? as usize + 3;
                if i + repeat > total {
                    return Err("Huffman zero repeat overflows table".into());
                }
                i += repeat;
            }
            18 => {
                let repeat = br.read_bits(7)? as usize + 11;
                if i + repeat > total {
                    return Err("Huffman zero repeat overflows table".into());
                }
                i += repeat;
            }
            _ => return Err("invalid code-length symbol".into()),
        }
    }
    Ok((Huffman::build(&lens[..hlit])?, Huffman::build(&lens[hlit..])?))
}

fn inflate(data: &[u8], max_bytes: usize) -> Result<(Vec<u8>, usize), String> {
    let mut br = BitReader::new(data);
    let mut out = Vec::new();
    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;
        match btype {
            0 => {
                br.align_byte();
                let hdr = br.read_bytes(4)?;
                let len = u16::from_le_bytes([hdr[0], hdr[1]]) as usize;
                let nlen = u16::from_le_bytes([hdr[2], hdr[3]]);
                if len as u16 != !nlen {
                    return Err("corrupt stored DEFLATE block".into());
                }
                if out.len().saturating_add(len) > max_bytes {
                    return Err("decompressed layer exceeds memory cap".into());
                }
                out.extend_from_slice(br.read_bytes(len)?);
            }
            1 | 2 => {
                let (litlen, dist) = if btype == 1 { fixed_tables()? } else { dynamic_tables(&mut br)? };
                loop {
                    let sym = litlen.decode(&mut br)? as usize;
                    if sym < 256 {
                        if out.len() >= max_bytes {
                            return Err("decompressed layer exceeds memory cap".into());
                        }
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else if sym <= 285 {
                        let li = sym - 257;
                        let length = LEN_BASE[li] + br.read_bits(LEN_EXTRA[li] as u32)? as usize;
                        let di = dist.decode(&mut br)? as usize;
                        if di >= DIST_BASE.len() {
                            return Err("invalid distance code".into());
                        }
                        let distance = DIST_BASE[di] + br.read_bits(DIST_EXTRA[di] as u32)? as usize;
                        if distance == 0 || distance > out.len() {
                            return Err("invalid back-reference distance".into());
                        }
                        if out.len().saturating_add(length) > max_bytes {
                            return Err("decompressed layer exceeds memory cap".into());
                        }
                        let start = out.len() - distance;
                        for k in 0..length {
                            let b = out[start + k];
                            out.push(b);
                        }
                    } else {
                        return Err("invalid literal/length symbol".into());
                    }
                }
            }
            _ => return Err("invalid DEFLATE block type".into()),
        }
        if bfinal == 1 {
            break;
        }
    }
    br.align_byte();
    Ok((out, br.consumed()))
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// Decompresses RFC 1952 gzip (possibly multi-member) enforcing `max_bytes`.
pub fn gunzip(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < input.len() {
        if input.len() - pos < 18 || input[pos] != GZIP_MAGIC[0] || input[pos + 1] != GZIP_MAGIC[1] {
            return Err("invalid gzip header".into());
        }
        if input[pos + 2] != 8 {
            return Err("unsupported gzip compression method".into());
        }
        let flags = input[pos + 3];
        pos += 10;
        if flags & 0x04 != 0 {
            if pos + 2 > input.len() {
                return Err("truncated gzip extra field".into());
            }
            let xlen = u16::from_le_bytes([input[pos], input[pos + 1]]) as usize;
            pos += 2 + xlen;
        }
        if flags & 0x08 != 0 {
            while pos < input.len() && input[pos] != 0 {
                pos += 1;
            }
            pos += 1;
        }
        if flags & 0x10 != 0 {
            while pos < input.len() && input[pos] != 0 {
                pos += 1;
            }
            pos += 1;
        }
        if flags & 0x02 != 0 {
            pos += 2;
        }
        if pos >= input.len() {
            return Err("truncated gzip stream".into());
        }
        let remaining_cap = max_bytes.saturating_sub(out.len());
        let (member, used) = inflate(&input[pos..], remaining_cap)?;
        pos += used;
        if pos + 8 > input.len() {
            return Err("truncated gzip trailer".into());
        }
        let want_crc = u32::from_le_bytes([input[pos], input[pos + 1], input[pos + 2], input[pos + 3]]);
        let want_size = u32::from_le_bytes([input[pos + 4], input[pos + 5], input[pos + 6], input[pos + 7]]);
        pos += 8;
        if crc32(&member) != want_crc {
            return Err("gzip CRC-32 mismatch".into());
        }
        if (member.len() as u32) != want_size {
            return Err("gzip size mismatch".into());
        }
        out.extend_from_slice(&member);
    }
    Ok(out)
}

fn cstr_field(bytes: &[u8]) -> &str {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).unwrap_or("").trim()
}

fn parse_octal(bytes: &[u8]) -> Result<u64, String> {
    let s = cstr_field(bytes);
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8).map_err(|_| format!("invalid tar octal field: {s}"))
}

fn safe_rel_path(raw: &str) -> Result<Option<PathBuf>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "./" {
        return Ok(None);
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(format!("tar entry uses absolute path: {trimmed}"));
    }
    let mut rel = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => rel.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("tar entry escapes root: {trimmed}"));
            }
        }
    }
    if rel.as_os_str().is_empty() { Ok(None) } else { Ok(Some(rel)) }
}

fn check_no_symlinks(root: &Path, rel: &Path, check_leaf: bool) -> Result<PathBuf, String> {
    let comps: Vec<_> = rel.components().collect();
    let mut cur = root.to_path_buf();
    for (idx, comp) in comps.iter().enumerate() {
        let Component::Normal(part) = comp else { continue };
        cur.push(part);
        let is_leaf = idx + 1 == comps.len();
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
            && (!is_leaf || check_leaf)
        {
            return Err(format!("refusing to write through symlink: {}", rel.display()));
        }
    }
    Ok(cur)
}

fn parse_pax(data: &[u8]) -> (Option<String>, Option<String>, Option<u64>) {
    let mut path = None;
    let mut link = None;
    let mut size = None;
    let mut pos = 0;
    while pos < data.len() {
        let Some(sp) = data[pos..].iter().position(|&b| b == b' ') else { break };
        let Ok(len_str) = std::str::from_utf8(&data[pos..pos + sp]) else { break };
        let Ok(rec_len) = len_str.parse::<usize>() else { break };
        if rec_len == 0 || pos + rec_len > data.len() {
            break;
        }
        let record = &data[pos + sp + 1..pos + rec_len];
        let trimmed = record.strip_suffix(b"\n").unwrap_or(record);
        if let Ok(s) = std::str::from_utf8(trimmed)
            && let Some((k, v)) = s.split_once('=')
        {
            match k {
                "path" => path = Some(v.to_string()),
                "linkpath" => link = Some(v.to_string()),
                "size" => size = v.parse::<u64>().ok(),
                _ => {}
            }
        }
        pos += rec_len;
    }
    (path, link, size)
}

/// Safely extracts a raw POSIX/PAX/GNU tar archive into `root`.
pub fn extract_tar(tar: &[u8], root: &Path) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|err| format!("cannot create rootfs: {err}"))?;
    let mut pos = 0usize;
    let mut next_path: Option<String> = None;
    let mut next_link: Option<String> = None;
    let mut next_size: Option<u64> = None;

    while pos + 512 <= tar.len() {
        let hdr = &tar[pos..pos + 512];
        pos += 512;
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let typeflag = hdr[156];
        let mode = (parse_octal(&hdr[100..108])? as u32) & !0o6000;
        let size = next_size.take().unwrap_or(parse_octal(&hdr[124..136])?);
        let data_len = size as usize;
        let padded = data_len.div_ceil(512) * 512;
        let data_end = pos.checked_add(data_len).ok_or_else(|| "tar size overflow".to_string())?;
        let next_pos = pos.checked_add(padded).ok_or_else(|| "tar padding overflow".to_string())?;
        if next_pos > tar.len() {
            return Err("truncated tar entry".into());
        }
        let body = &tar[pos..data_end];
        pos = next_pos;

        match typeflag {
            b'x' => {
                let (p, l, s) = parse_pax(body);
                if p.is_some() {
                    next_path = p;
                }
                if l.is_some() {
                    next_link = l;
                }
                if s.is_some() {
                    next_size = s;
                }
                continue;
            }
            b'g' => continue,
            b'L' => {
                next_path = Some(cstr_field(body).to_string());
                continue;
            }
            b'K' => {
                next_link = Some(cstr_field(body).to_string());
                continue;
            }
            _ => {}
        }

        let raw_name = next_path.take().unwrap_or_else(|| {
            let name = cstr_field(&hdr[0..100]);
            let prefix = cstr_field(&hdr[345..500]);
            if prefix.is_empty() { name.to_string() } else { format!("{prefix}/{name}") }
        });
        let raw_link = next_link.take().unwrap_or_else(|| cstr_field(&hdr[157..257]).to_string());

        let Some(rel) = safe_rel_path(&raw_name)? else { continue };
        // OCI whiteouts.
        if let Some(fname) = rel.file_name().and_then(|n| n.to_str()) {
            let parent_rel = rel.parent().unwrap_or(Path::new(""));
            if fname == ".wh..wh..opq" {
                let parent = check_no_symlinks(root, parent_rel, true)?;
                if let Ok(entries) = fs::read_dir(&parent) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        let _ = fs::remove_dir_all(&p).or_else(|_| fs::remove_file(&p));
                    }
                }
                continue;
            }
            if let Some(target_name) = fname.strip_prefix(".wh.") {
                let target_rel = parent_rel.join(target_name);
                let target = check_no_symlinks(root, &target_rel, false)?;
                let _ = fs::remove_dir_all(&target).or_else(|_| fs::remove_file(&target));
                continue;
            }
        }

        match typeflag {
            b'3' | b'4' | b'6' => {
                return Err(format!("tar contains forbidden special file: {raw_name}"));
            }
            b'5' => {
                let dest = check_no_symlinks(root, &rel, true)?;
                fs::create_dir_all(&dest).map_err(|err| format!("mkdir {}: {err}", rel.display()))?;
                let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(mode | 0o700));
            }
            b'0' | 0 => {
                if let Some(parent_rel) = rel.parent() {
                    let parent = check_no_symlinks(root, parent_rel, true)?;
                    fs::create_dir_all(&parent).map_err(|err| format!("mkdir parent: {err}"))?;
                }
                let dest = check_no_symlinks(root, &rel, true)?;
                let mut file = OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&dest)
                    .map_err(|err| format!("create {}: {err}", rel.display()))?;
                file.write_all(body).map_err(|err| format!("write {}: {err}", rel.display()))?;
                let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(mode));
            }
            b'2' => {
                if let Some(parent_rel) = rel.parent() {
                    let parent = check_no_symlinks(root, parent_rel, true)?;
                    fs::create_dir_all(&parent).map_err(|err| format!("mkdir parent: {err}"))?;
                }
                let dest = check_no_symlinks(root, &rel, false)?;
                if fs::symlink_metadata(&dest).is_ok() {
                    let _ = fs::remove_file(&dest);
                }
                symlink(&raw_link, &dest).map_err(|err| format!("symlink {}: {err}", rel.display()))?;
            }
            b'1' => {
                let Some(link_rel) = safe_rel_path(&raw_link)? else {
                    return Err(format!("invalid hardlink target: {raw_link}"));
                };
                let src = check_no_symlinks(root, &link_rel, true)?;
                if let Some(parent_rel) = rel.parent() {
                    let parent = check_no_symlinks(root, parent_rel, true)?;
                    fs::create_dir_all(&parent).map_err(|err| format!("mkdir parent: {err}"))?;
                }
                let dest = check_no_symlinks(root, &rel, false)?;
                let _ = fs::remove_file(&dest);
                fs::hard_link(&src, &dest).map_err(|err| format!("hardlink {}: {err}", rel.display()))?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Extracts an OCI layer payload (gzip-compressed or raw tar) safely into `root`.
pub fn unpack_layer_bytes(raw: &[u8], root: &Path, max_bytes: usize) -> Result<(), String> {
    if raw.len() > max_bytes {
        return Err("layer file exceeds memory cap".into());
    }
    if raw.len() >= 2 && raw[0] == GZIP_MAGIC[0] && raw[1] == GZIP_MAGIC[1] {
        let tar = gunzip(raw, max_bytes)?;
        extract_tar(&tar, root)
    } else {
        extract_tar(raw, root)
    }
}

/// Reads an OCI layer file (gzip-compressed or raw tar) and extracts it safely into `root`.
#[cfg(test)]
pub fn unpack_layer_file(path: &Path, root: &Path, max_bytes: usize) -> Result<(), String> {
    let file = File::open(path).map_err(|err| format!("cannot open layer {}: {err}", path.display()))?;
    let mut raw = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|err| format!("cannot read layer {}: {err}", path.display()))?;
    unpack_layer_bytes(&raw, root, max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tar_header(name: &str, typeflag: u8, mode: u32, size: usize, linkname: &str) -> [u8; 512] {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(format!("{mode:07o}").as_bytes());
        h[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
        h[156] = typeflag;
        h[157..157 + linkname.len()].copy_from_slice(linkname.as_bytes());
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].fill(b' ');
        let sum: u32 = h.iter().map(|&b| b as u32).sum();
        h[148..154].copy_from_slice(format!("{sum:06o}").as_bytes());
        h[154] = 0;
        h[155] = b' ';
        h
    }

    fn append_entry(tar: &mut Vec<u8>, name: &str, typeflag: u8, mode: u32, data: &[u8], linkname: &str) {
        tar.extend_from_slice(&tar_header(name, typeflag, mode, data.len(), linkname));
        tar.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            tar.resize(tar.len() + (512 - rem), 0);
        }
    }

    fn finish_tar(tar: &mut Vec<u8>) {
        tar.resize(tar.len() + 1024, 0);
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dot1os-unpack-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn extracts_regular_files_strips_setuid_and_handles_whiteouts() {
        let root = tmp_dir("ok");
        let mut tar = Vec::new();
        append_entry(&mut tar, "bin/", b'5', 0o755, &[], "");
        append_entry(&mut tar, "bin/app", b'0', 0o4755, b"hello", "");
        append_entry(&mut tar, "bin/old", b'0', 0o644, b"bye", "");
        append_entry(&mut tar, "bin/.wh.old", b'0', 0o644, &[], "");
        finish_tar(&mut tar);

        extract_tar(&tar, &root).unwrap();
        assert_eq!(fs::read(root.join("bin/app")).unwrap(), b"hello");
        assert!(!root.join("bin/old").exists());
        let mode = fs::metadata(root.join("bin/app")).unwrap().permissions().mode();
        assert_eq!(mode & 0o6000, 0, "setuid/setgid must be stripped");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_traversal_symlink_write_and_devices() {
        let root = tmp_dir("bad");
        // ../ escape
        let mut trav = Vec::new();
        append_entry(&mut trav, "../evil", b'0', 0o644, b"x", "");
        finish_tar(&mut trav);
        assert!(extract_tar(&trav, &root).unwrap_err().contains("escapes root"));

        // Write through symlink.
        let mut sym = Vec::new();
        append_entry(&mut sym, "dir", b'2', 0o777, &[], "/etc");
        append_entry(&mut sym, "dir/passwd", b'0', 0o644, b"pwn", "");
        finish_tar(&mut sym);
        assert!(extract_tar(&sym, &root).unwrap_err().contains("symlink"));

        // Char device refused.
        let mut dev = Vec::new();
        append_entry(&mut dev, "dev/null", b'3', 0o666, &[], "");
        finish_tar(&mut dev);
        assert!(extract_tar(&dev, &root).unwrap_err().contains("forbidden special file"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gunzip_handles_real_gzip_and_enforces_cap() {
        let root = tmp_dir("gz");
        let mut tar = Vec::new();
        append_entry(&mut tar, "hello.txt", b'0', 0o644, b"compressed-world-123456", "");
        finish_tar(&mut tar);

        // Compress using system gzip to validate against a real RFC 1952 dynamic-Huffman stream.
        let output = std::process::Command::new("gzip")
            .arg("-c")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut c| {
                c.stdin.take().unwrap().write_all(&tar)?;
                c.wait_with_output()
            })
            .unwrap();
        assert!(output.status.success());

        let decompressed = gunzip(&output.stdout, 1024 * 1024).unwrap();
        assert_eq!(decompressed, tar);
        assert!(gunzip(&output.stdout, 100).unwrap_err().contains("memory cap"));

        let gz_file = root.join("layer.tar.gz");
        fs::write(&gz_file, &output.stdout).unwrap();
        let out_dir = root.join("out");
        unpack_layer_file(&gz_file, &out_dir, 1024 * 1024).unwrap();
        assert_eq!(fs::read(out_dir.join("hello.txt")).unwrap(), b"compressed-world-123456");
        let _ = fs::remove_dir_all(&root);
    }
}

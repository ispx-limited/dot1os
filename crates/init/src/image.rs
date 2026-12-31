//! Whether a file is an image that this router can start. An image is a tree of names
//! and values (FIT, in the shape of a device tree), with the kernel, the description of
//! the hardware, and a checksum for each.

use dot1os_flash::checksum;
use std::collections::BTreeMap;

const MARK: u32 = 0xd00d_feed;
const TRX_BE: &[u8; 4] = b"2RDH";
const TRX_LE: &[u8; 4] = b"HDR2";
const TRX_HDR: usize = 256;
const BEGIN: u32 = 1;
const END: u32 = 2;
const VALUE: u32 = 3;
const NOTHING: u32 = 4;

/// Says what is wrong with it, or nothing. `router` is what the running kernel calls
/// this hardware, such as `vendor,model`.
pub fn check(image: &[u8], router: &str) -> Result<(), &'static str> {
    if image.starts_with(TRX_BE) || image.starts_with(TRX_LE) {
        return check_trx(image, router);
    }
    if word(image, 4) != u32::try_from(image.len()).ok() {
        return Err("this is not a whole image");
    }
    let tree = tree(image).ok_or("this is not an image")?;
    let mut parts = 0;
    for (path, data) in tree.iter().filter(|(path, _)| path.starts_with("/images/") && path.ends_with("/data")) {
        let part = path.trim_end_matches("data");
        // Each part has several checksums. This is the one that is quick to work out.
        let sums = tree.iter().filter(|(path, value)| {
            path.starts_with(part) && path.ends_with("/algo") && value.strip_suffix(b"\0") == Some(b"crc32")
        });
        let values = sums.map(|(path, _)| tree.get(&path.replace("/algo", "/value"))).collect::<Vec<_>>();
        if values.is_empty() || values.iter().any(|value| value.is_none_or(|sum| *sum != checksum(data).to_be_bytes()))
        {
            return Err("a part of the image is damaged");
        }
        parts += 1;
    }
    if parts < 2 {
        return Err("the image lacks a kernel or a description of the hardware");
    }
    let made_for = tree.iter().filter(|(path, _)| path.contains("/fdt") && path.ends_with("/data"));
    let fits = made_for
        .filter_map(|(_, data)| self::tree(data)?.get("/compatible").copied())
        .any(|names| names.split(|byte| *byte == 0).any(|name| !name.is_empty() && name == router.as_bytes()));
    if fits { Ok(()) } else { Err("the image is for another router") }
}

/// How long an image is, by what it says itself (needs up to 12 bytes).
pub fn length(start: &[u8]) -> Option<usize> {
    if start.starts_with(TRX_BE) {
        let len = word(start, 8)? as usize;
        return (len >= TRX_HDR).then_some(len);
    }
    if start.starts_with(TRX_LE) {
        let len = word_le(start, 8)? as usize;
        return (len >= TRX_HDR).then_some(len);
    }
    (word(start, 0)? == MARK).then(|| word(start, 4)).flatten().map(|length| length as usize)
}

fn check_trx(image: &[u8], router: &str) -> Result<(), &'static str> {
    if image.len() < TRX_HDR {
        return Err("this is not a whole image");
    }
    let read_u32 = if image.starts_with(TRX_BE) { word } else { word_le };
    let hdr_len = read_u32(image, 4).ok_or("this is not an image")? as usize;
    let total_len = read_u32(image, 8).ok_or("this is not an image")? as usize;
    let header_crc = read_u32(image, 12).ok_or("this is not an image")?;
    let kernel_len = read_u32(image, 80).ok_or("this is not an image")? as usize;
    let rootfs_len = read_u32(image, 84).ok_or("this is not an image")? as usize;
    if hdr_len != TRX_HDR || total_len != image.len() {
        return Err("this is not a whole image");
    }
    if kernel_len == 0 || rootfs_len == 0 || TRX_HDR.saturating_add(kernel_len).saturating_add(rootfs_len) != total_len
    {
        return Err("the image lacks a kernel or a root filesystem");
    }
    let actual_crc = !checksum(&image[TRX_HDR..]);
    if actual_crc != header_crc {
        return Err("a part of the image is damaged");
    }
    let model_raw = &image[92..124];
    let model_end = model_raw.iter().position(|&b| b == 0).unwrap_or(model_raw.len());
    let model = std::str::from_utf8(&model_raw[..model_end]).map_err(|_| "the image is for another router")?;
    let expected = router.replace(',', "-");
    if !expected.is_empty() && model == expected { Ok(()) } else { Err("the image is for another router") }
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn word_le(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Every value in a tree, by its path. `None` if any of it makes no sense.
fn tree(bytes: &[u8]) -> Option<BTreeMap<String, &[u8]>> {
    if word(bytes, 0)? != MARK {
        return None;
    }
    let (start, names) = (word(bytes, 8)? as usize, bytes.get(word(bytes, 12)? as usize..)?);
    let text = |bytes: &[u8]| {
        let end = bytes.iter().position(|byte| *byte == 0)?;
        std::str::from_utf8(&bytes[..end]).ok().map(String::from)
    };
    let mut found = BTreeMap::new();
    let mut path = Vec::new();
    let mut at = start;
    loop {
        let kind = word(bytes, at)?;
        at += 4;
        match kind {
            BEGIN => {
                let name = text(bytes.get(at..)?)?;
                at += (name.len() + 1).next_multiple_of(4);
                path.push(name);
                // Nothing real is this deep.
                if path.len() > 32 {
                    return None;
                }
            }
            END => {
                path.pop()?;
                if path.is_empty() {
                    return Some(found);
                }
            }
            VALUE => {
                let length = word(bytes, at)? as usize;
                let name = text(names.get(word(bytes, at + 4)? as usize..)?)?;
                at += 8;
                let value = bytes.get(at..at.checked_add(length)?)?;
                at += length.next_multiple_of(4);
                // The first name is that of the tree itself, which is empty.
                found.insert(format!("{}/{name}", path.join("/")), value);
            }
            NOTHING => {}
            _ => return None,
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Writes a tree. A name with a value, or a name with more of the same.
    enum Node {
        Value(&'static str, Vec<u8>),
        Of(&'static str, Vec<Node>),
    }
    use Node::{Of, Value};

    fn write(root: Node) -> Vec<u8> {
        fn put(node: &Node, out: &mut Vec<u8>, names: &mut Vec<u8>) {
            let fill = |out: &mut Vec<u8>| out.resize(out.len().next_multiple_of(4), 0);
            match node {
                Value(name, value) => {
                    out.extend(VALUE.to_be_bytes());
                    out.extend((value.len() as u32).to_be_bytes());
                    out.extend((names.len() as u32).to_be_bytes());
                    names.extend(name.bytes().chain([0]));
                    out.extend(value);
                    fill(out);
                }
                Of(name, nodes) => {
                    out.extend(BEGIN.to_be_bytes());
                    out.extend(name.bytes().chain([0]));
                    fill(out);
                    nodes.iter().for_each(|node| put(node, out, names));
                    out.extend(END.to_be_bytes());
                }
            }
        }
        let (mut body, mut names) = (Vec::new(), Vec::new());
        put(&root, &mut body, &mut names);
        let head = [MARK, (40 + body.len() + names.len()) as u32, 40, (40 + body.len()) as u32, 0, 17, 16, 0, 0, 0];
        [head.iter().flat_map(|word| word.to_be_bytes()).collect(), body, names].concat()
    }

    fn part(name: &'static str, data: Vec<u8>) -> Node {
        let sum = checksum(&data).to_be_bytes().to_vec();
        let hash = Of("hash-1", vec![Value("value", sum), Value("algo", b"crc32\0".to_vec())]);
        Of(name, vec![Value("data", data), hash])
    }

    pub fn image(router: &str) -> Vec<u8> {
        let hardware = write(Of("", vec![Value("compatible", format!("{router}\0chip,one\0").into_bytes())]));
        write(Of("", vec![Of("images", vec![part("kernel-1", vec![7; 5000]), part("fdt-1", hardware)])]))
    }

    #[test]
    fn an_image_for_this_router_is_taken() {
        assert_eq!(check(&image("maker,one"), "maker,one"), Ok(()));
        assert_eq!(check(&image("maker,one"), "maker,two"), Err("the image is for another router"));
        assert_eq!(check(&image("maker,one"), ""), Err("the image is for another router"));
    }

    #[test]
    fn one_wrong_bit_anywhere_that_matters_is_found() {
        let good = image("maker,one");
        assert!(check(&good[..good.len() - 1], "maker,one").is_err());
        let kernel = good.windows(5000).position(|part| part == [7; 5000]).unwrap();
        for at in [kernel, kernel + 2500, kernel + 4999] {
            let mut bad = good.clone();
            bad[at] ^= 1;
            assert_eq!(check(&bad, "maker,one"), Err("a part of the image is damaged"));
        }
    }

    #[test]
    fn any_bytes_are_safe_to_read() {
        let good = image("maker,one");
        let mut state = 1u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as usize
        };
        for _ in 0..20_000 {
            let mut bytes = good.clone();
            for _ in 0..4 {
                let at = if next() % 2 == 0 { next() % 200 } else { next() % bytes.len() };
                bytes[at] = next() as u8;
            }
            let _ = tree(&bytes);
            let _ = check(&bytes, "maker,one");
        }
        assert_eq!(tree(&[]), None);
    }

    fn make_trx(be: bool, model: &str, kernel: &[u8], rootfs: &[u8]) -> Vec<u8> {
        let mut payload = Vec::with_capacity(kernel.len() + rootfs.len());
        payload.extend_from_slice(kernel);
        payload.extend_from_slice(rootfs);
        let crc = !checksum(&payload);
        let total = (TRX_HDR + payload.len()) as u32;
        let put = |buf: &mut [u8], val: u32| {
            let b = if be { val.to_be_bytes() } else { val.to_le_bytes() };
            buf.copy_from_slice(&b);
        };
        let mut hdr = vec![0u8; TRX_HDR];
        hdr[0..4].copy_from_slice(if be { TRX_BE } else { TRX_LE });
        put(&mut hdr[4..8], TRX_HDR as u32);
        put(&mut hdr[8..12], total);
        put(&mut hdr[12..16], crc);
        hdr[16..21].copy_from_slice(b"1.0.0");
        put(&mut hdr[80..84], kernel.len() as u32);
        put(&mut hdr[84..88], rootfs.len() as u32);
        hdr[92..92 + model.len()].copy_from_slice(model.as_bytes());
        hdr.extend_from_slice(&payload);
        hdr
    }

    #[test]
    fn trx_validates_be_le_crc_and_model() {
        for be in [true, false] {
            let good = make_trx(be, "maker-one", b"kernel-bytes", b"rootfs-bytes");
            assert_eq!(length(&good[..12]), Some(good.len()));
            assert_eq!(check(&good, "maker,one"), Ok(()));
            assert_eq!(check(&good, "maker,two"), Err("the image is for another router"));
            assert_eq!(check(&good, ""), Err("the image is for another router"));
            let mut bad = good.clone();
            bad[TRX_HDR + 1] ^= 1;
            assert_eq!(check(&bad, "maker,one"), Err("a part of the image is damaged"));
            assert_eq!(check(&good[..good.len() - 1], "maker,one"), Err("this is not a whole image"));
            assert_eq!(check(&good[..16], "maker,one"), Err("this is not a whole image"));
        }
        assert_eq!(length(&[0; 12]), None);
    }
}

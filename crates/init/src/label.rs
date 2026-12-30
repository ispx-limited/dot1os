//! What is behind an image: a few lines about it, and who signed them (decision 0038).
//!
//! ```text
//! dot1os image
//! size 6090624
//! sha256 6f1c...
//! made 1767016800
//! version 1.2.0
//! provider isp-a
//! signature MEUCIQ...
//! ```
//!
//! A signature is over all lines before the first one, with ECDSA on the curve P-256 and SHA-256. There can be several.

use openssl::base64::decode_block;
use openssl::hash::{MessageDigest, hash};
use openssl::nid::Nid;
use openssl::pkey::{PKey, Public};
use openssl::sign::Verifier;

const MARK: &str = "dot1os image\n";
const SIGNATURE: &str = "signature ";
pub const NO_KEY: &str = "this router has no key for images, so no controller can upgrade it";
/// Nobody needs more.
pub const LONGEST: usize = 4096;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Label {
    /// In seconds since 1970.
    pub made: u64,
    pub version: String,
    /// Whose routers it is for. Nothing is for anybody's.
    pub provider: String,
    pub size: usize,
    pub sha256: String,
    /// Trailing SquashFS + dm-verity payload size for split images (decision 0043). Zero for single images.
    pub system_size: usize,
    /// SHA-256 hex digest of the trailing system payload for split images.
    pub system_sha256: String,
}

/// The lines, without what is behind them in the flash.
fn text(bytes: &[u8]) -> Option<&str> {
    let bytes = &bytes[..bytes.len().min(LONGEST)];
    let end = bytes.iter().position(|byte| !byte.is_ascii_graphic() && !b" \n".contains(byte)).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).ok().filter(|text| text.starts_with(MARK))
}

pub fn read(bytes: &[u8]) -> Option<Label> {
    let text = text(bytes)?;
    let line = |name: &str| text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(' '));
    Some(Label {
        made: line("made")?.parse().ok()?,
        version: line("version")?.into(),
        provider: line("provider").unwrap_or_default().into(),
        size: line("size")?.parse().ok()?,
        sha256: line("sha256")?.into(),
        system_size: line("system_size").and_then(|s| s.parse().ok()).unwrap_or(0),
        system_sha256: line("system_sha256").unwrap_or_default().into(),
    })
}

fn public(key: &str) -> Option<PKey<Public>> {
    let key = PKey::public_key_from_der(&decode_block(key).ok()?).ok()?;
    let is_ours = key.ec_key().is_ok_and(|key| key.group().curve_name() == Some(Nid::X9_62_PRIME256V1));
    is_ours.then_some(key)
}

pub fn is_key(text: &str) -> bool {
    public(text).is_some()
}

/// The label, if one of these keys signed it and it covers `image` and (for split images) `system`.
/// A key is as in a PEM file, without its first and last line.
pub fn check<'a>(
    image: &[u8],
    label: &[u8],
    system: &[u8],
    keys: impl Iterator<Item = &'a str>,
) -> Result<Label, &'static str> {
    let text = text(label).ok_or("nobody signed the image")?;
    let start = text.find(&format!("\n{SIGNATURE}")).ok_or("nobody signed the image")? + 1;
    let (signed, signatures) = text.split_at(start);
    let signatures = signatures.lines().filter_map(|line| decode_block(line.strip_prefix(SIGNATURE)?).ok());
    let signatures = signatures.take(8).collect::<Vec<_>>();
    let keys = keys.filter_map(public).collect::<Vec<_>>();
    if keys.is_empty() {
        return Err(NO_KEY);
    }
    let is_good = |key: &PKey<_>, signature: &[u8]| {
        Verifier::new(MessageDigest::sha256(), key).and_then(|mut one| one.verify_oneshot(signature, signed.as_bytes()))
    };
    if !keys.iter().any(|key| signatures.iter().any(|one| is_good(key, one).unwrap_or(false))) {
        return Err("the image is signed by nobody whom this router knows");
    }
    let label = read(signed.as_bytes()).ok_or("the label of the image makes no sense")?;
    if !is_about(&label, image) {
        return Err("the image is not the one that was signed");
    }
    if label.system_size > 0 || !system.is_empty() {
        let sum = hash(MessageDigest::sha256(), system)
            .map(|sum| sum.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        if label.system_size != system.len() || !sum.is_ok_and(|s| s == label.system_sha256) {
            return Err("the system image is not the one that was signed");
        }
    }
    Ok(label)
}

/// Whether a label is that of this image, by its size and its SHA-256.
pub fn is_about(label: &Label, image: &[u8]) -> bool {
    let sum = hash(MessageDigest::sha256(), image)
        .map(|sum| sum.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
    label.size == image.len() && sum.is_ok_and(|sum| label.sha256 == sum)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openssl::base64::encode_block;
    use openssl::ec::{EcGroup, EcKey};
    use openssl::pkey::Private;
    use openssl::sign::Signer;

    const IMAGE: &[u8] = b"an image";

    fn signer() -> (PKey<Private>, String) {
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        let key = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
        let public = encode_block(&key.public_key_to_der().unwrap());
        (key, public)
    }

    fn lines(image: &[u8]) -> String {
        let sum = hash(MessageDigest::sha256(), image).unwrap();
        let sum = sum.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        format!("{MARK}size {}\nsha256 {sum}\nmade 1767016800\nversion 1.2.0\nprovider isp-a\n", image.len())
    }

    fn sign(lines: &str, keys: &[&PKey<Private>]) -> Vec<u8> {
        let one = |key: &&PKey<Private>| {
            let signature =
                Signer::new(MessageDigest::sha256(), key).unwrap().sign_oneshot_to_vec(lines.as_bytes()).unwrap();
            format!("{SIGNATURE}{}\n", encode_block(&signature))
        };
        let mut label = format!("{lines}{}", keys.iter().map(one).collect::<String>()).into_bytes();
        label.extend([0xff; 100]);
        label
    }

    #[test]
    fn whoever_is_known_may_sign_and_nobody_else() {
        let ((ours, our_key), (other, other_key)) = (signer(), signer());
        let lines = lines(IMAGE);
        let known = [our_key.as_str()];
        let label = check(IMAGE, &sign(&lines, &[&ours]), b"", known.into_iter()).unwrap();
        assert_eq!((label.made, label.version.as_str(), label.provider.as_str()), (1767016800, "1.2.0", "isp-a"));
        assert!(check(IMAGE, &sign(&lines, &[&other, &ours]), b"", known.into_iter()).is_ok(), "one of them will do");
        assert!(
            check(IMAGE, &sign(&lines, &[&other]), b"", [&our_key, &other_key].map(|key| key.as_str()).into_iter())
                .is_ok()
        );
        for (label, keys, why) in [
            (sign(&lines, &[&other]), &known[..], "nobody whom"),
            (lines.clone().into_bytes(), &known, "nobody signed"),
            (Vec::new(), &known, "nobody signed"),
            (format!("{lines}{SIGNATURE}AAAA\n").into_bytes(), &known, "nobody whom"),
            (sign(&lines, &[&ours]), &[], "no key"),
            (sign(&lines, &[&ours]), &["nonsense"], "no key"),
        ] {
            assert!(check(IMAGE, &label, b"", keys.iter().copied()).unwrap_err().contains(why), "{why}");
        }
    }

    #[test]
    fn nothing_can_be_changed_afterwards() {
        let (ours, key) = signer();
        let label = sign(&lines(IMAGE), &[&ours]);
        let known = || [key.as_str()].into_iter();
        assert!(check(b"an imagE", &label, b"", known()).unwrap_err().contains("not the one"));
        assert!(check(b"an image and more", &label, b"", known()).unwrap_err().contains("not the one"));
        // Every byte of what is signed counts.
        let signed = lines(IMAGE).len();
        for at in 0..signed {
            let mut other = label.clone();
            other[at] ^= 1;
            assert!(check(IMAGE, &other, b"", known()).is_err(), "byte {at}");
        }
        // What somebody writes behind it is not read as a part of it.
        let mut more = label[..label.len() - 100].to_vec();
        more.extend(b"provider isp-b\n");
        assert_eq!(check(IMAGE, &more, b"", known()).unwrap().provider, "isp-a");
    }

    #[test]
    fn split_image_verifies_kernel_and_system_payload() {
        let (ours, key) = signer();
        let system = b"squashfs-and-verity-tree";
        let ksum = hash(MessageDigest::sha256(), IMAGE).unwrap().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let ssum =
            hash(MessageDigest::sha256(), system).unwrap().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let body = format!(
            "{MARK}size {}\nsha256 {ksum}\nsystem_size {}\nsystem_sha256 {ssum}\nmade 1767016800\nversion 1.3.0\nprovider isp-a\n",
            IMAGE.len(),
            system.len()
        );
        let signed = sign(&body, &[&ours]);
        let known = || [key.as_str()].into_iter();
        let parsed = check(IMAGE, &signed, system, known()).unwrap();
        assert_eq!(parsed.system_size, system.len());
        assert_eq!(parsed.system_sha256, ssum);
        assert!(check(IMAGE, &signed, b"tampered-system-payload!", known()).unwrap_err().contains("system image"));
        assert!(check(IMAGE, &signed, b"", known()).unwrap_err().contains("system image"));
    }

    #[test]
    fn another_kind_of_key_is_none() {
        assert!(is_key(&signer().1));
        let other = PKey::generate_x25519().unwrap();
        assert!(!is_key(&encode_block(&other.public_key_to_der().unwrap())) && !is_key("") && !is_key("AAAA"));
    }

    #[test]
    fn nonsense_is_no_label() {
        let endless = [MARK.as_bytes(), &[b'a'; 2 * LONGEST]].concat();
        for bytes in [&b""[..], b"dot1os", b"\xff\xff", MARK.as_bytes(), b"dot1os image\nsize -1\n", &endless] {
            assert_eq!(read(bytes), None);
        }
    }
}

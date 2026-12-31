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
//! A signature is over all lines before the first one, with FIPS 204 ML-DSA-65 or ECDSA P-384 (SHA-384).
//! There can be several (decision 0047).

use ml_dsa::{EncodedSignature, EncodedVerifyingKey, MlDsa65, Signature, VerifyingKey};
use openssl::base64::decode_block;
use openssl::hash::{MessageDigest, hash};
use openssl::nid::Nid;
use openssl::pkey::{PKey, Public};
use openssl::sign::Verifier;

const MARK: &str = "dot1os image\n";
const SIGNATURE: &str = "signature ";
pub const NO_KEY: &str = "this router has no key for images, so no controller can upgrade it";
/// Holds up to three base64 ML-DSA-65 signatures plus the label header.
pub const LONGEST: usize = 16384;
const ML_DSA_65_PK_LEN: usize = 1952;
const ML_DSA_65_SIG_LEN: usize = 3309;
// RFC 9881 SubjectPublicKeyInfo prefix for id-ml-dsa-65 (OID 2.16.840.1.101.3.4.3.18).
const ML_DSA_65_SPKI_PREFIX: [u8; 22] = [
    0x30, 0x82, 0x07, 0xb2, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x12, 0x03, 0x82,
    0x07, 0xa1, 0x00,
];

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

enum KeyKind {
    MlDsa65(Box<VerifyingKey<MlDsa65>>),
    EcP384(PKey<Public>),
}

fn parse_key(text: &str) -> Option<KeyKind> {
    let der = decode_block(text).ok()?;
    if der.len() == ML_DSA_65_SPKI_PREFIX.len() + ML_DSA_65_PK_LEN && der.starts_with(&ML_DSA_65_SPKI_PREFIX) {
        let enc = EncodedVerifyingKey::<MlDsa65>::try_from(&der[ML_DSA_65_SPKI_PREFIX.len()..]).ok()?;
        let vk = VerifyingKey::<MlDsa65>::decode(&enc);
        return Some(KeyKind::MlDsa65(Box::new(vk)));
    }
    let key = PKey::public_key_from_der(&der).ok()?;
    let is_p384 = key.ec_key().is_ok_and(|key| key.group().curve_name() == Some(Nid::SECP384R1));
    is_p384.then_some(KeyKind::EcP384(key))
}

pub fn is_key(text: &str) -> bool {
    parse_key(text).is_some()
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
    let keys = keys.filter_map(parse_key).collect::<Vec<_>>();
    if keys.is_empty() {
        return Err(NO_KEY);
    }
    let is_good = |key: &KeyKind, signature: &[u8]| match key {
        KeyKind::MlDsa65(vk) => {
            if signature.len() != ML_DSA_65_SIG_LEN {
                return false;
            }
            let Ok(enc) = EncodedSignature::<MlDsa65>::try_from(signature) else {
                return false;
            };
            let Some(sig) = Signature::<MlDsa65>::decode(&enc) else {
                return false;
            };
            vk.verify_with_context(signed.as_bytes(), b"", &sig)
        }
        KeyKind::EcP384(pkey) => Verifier::new(MessageDigest::sha384(), pkey)
            .and_then(|mut one| one.verify_oneshot(signature, signed.as_bytes()))
            .unwrap_or(false),
    };
    if !keys.iter().any(|key| signatures.iter().any(|one| is_good(key, one))) {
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
    use ml_dsa::{Keypair, SigningKey};
    use openssl::base64::encode_block;
    use openssl::ec::{EcGroup, EcKey};
    use openssl::pkey::Private;
    use openssl::sign::Signer;

    const IMAGE: &[u8] = b"an image";

    enum TestKey {
        MlDsa65(Box<SigningKey<MlDsa65>>),
        EcP384(PKey<Private>),
    }

    fn mldsa_signer(seed_byte: u8) -> (TestKey, String) {
        let sk = SigningKey::<MlDsa65>::from_seed(&[seed_byte; 32].into());
        let pk_bytes = sk.verifying_key().encode();
        let mut der = Vec::with_capacity(ML_DSA_65_SPKI_PREFIX.len() + ML_DSA_65_PK_LEN);
        der.extend_from_slice(&ML_DSA_65_SPKI_PREFIX);
        der.extend_from_slice(pk_bytes.as_slice());
        (TestKey::MlDsa65(Box::new(sk)), encode_block(&der))
    }

    fn p384_signer() -> (TestKey, String) {
        let group = EcGroup::from_curve_name(Nid::SECP384R1).unwrap();
        let key = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
        let public = encode_block(&key.public_key_to_der().unwrap());
        (TestKey::EcP384(key), public)
    }

    fn lines(image: &[u8]) -> String {
        let sum = hash(MessageDigest::sha256(), image).unwrap();
        let sum = sum.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        format!("{MARK}size {}\nsha256 {sum}\nmade 1767016800\nversion 1.2.0\nprovider isp-a\n", image.len())
    }

    fn sign(lines: &str, keys: &[&TestKey]) -> Vec<u8> {
        let one = |key: &&TestKey| {
            let signature = match key {
                TestKey::MlDsa65(sk) => {
                    sk.expanded_key().sign_deterministic(lines.as_bytes(), b"").unwrap().encode().to_vec()
                }
                TestKey::EcP384(pkey) => {
                    Signer::new(MessageDigest::sha384(), pkey).unwrap().sign_oneshot_to_vec(lines.as_bytes()).unwrap()
                }
            };
            format!("{SIGNATURE}{}\n", encode_block(&signature))
        };
        let mut label = format!("{lines}{}", keys.iter().map(one).collect::<String>()).into_bytes();
        label.extend([0xff; 100]);
        label
    }

    #[test]
    fn whoever_is_known_may_sign_and_nobody_else() {
        let ((ours, our_key), (other, other_key)) = (mldsa_signer(1), mldsa_signer(2));
        let (p384, p384_key) = p384_signer();
        let lines = lines(IMAGE);
        let known = [our_key.as_str()];
        let label = check(IMAGE, &sign(&lines, &[&ours]), b"", known.into_iter()).unwrap();
        assert_eq!((label.made, label.version.as_str(), label.provider.as_str()), (1767016800, "1.2.0", "isp-a"));
        assert!(check(IMAGE, &sign(&lines, &[&other, &ours]), b"", known.into_iter()).is_ok(), "one of them will do");
        assert!(check(IMAGE, &sign(&lines, &[&p384]), b"", [p384_key.as_str()].into_iter()).is_ok(), "P-384 works");
        assert!(check(IMAGE, &sign(&lines, &[&p384, &ours]), b"", known.into_iter()).is_ok(), "dual-signed works");
        assert!(
            check(IMAGE, &sign(&lines, &[&other]), b"", [&our_key, &other_key].map(|key| key.as_str()).into_iter())
                .is_ok()
        );
        for (label, keys, why) in [
            (sign(&lines, &[&other]), &known[..], "nobody whom"),
            (sign(&lines, &[&p384]), &known[..], "nobody whom"),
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
        let (ours, key) = mldsa_signer(3);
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
        let (ours, key) = mldsa_signer(4);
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
        assert!(is_key(&mldsa_signer(5).1));
        assert!(is_key(&p384_signer().1));
        let p256 = EcKey::generate(&EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap()).unwrap();
        let p256 = PKey::from_ec_key(p256).unwrap();
        assert!(!is_key(&encode_block(&p256.public_key_to_der().unwrap())));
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

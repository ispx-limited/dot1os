//! Provider registry allowlist and post-quantum OCI image signature checks.
//!
//! Signature verification reuses the exact same `Device.DeviceInfo.X_ISPX-CO_ImageKey.`
//! key format as firmware upgrades: FIPS 204 `ML-DSA-65` (RFC 9881 SPKI) and interim
//! `ECDSA P-384 (SHA-384)`. No P-256 or Ed25519 keys are accepted.

use crate::objects::{ImageKey, TextList};
use crate::store::{ImageRef, Source};
use dot1os_sdk::{Object, Values};
use ml_dsa::{EncodedSignature, EncodedVerifyingKey, MlDsa65, Signature, VerifyingKey};
use openssl::base64::decode_block;
use openssl::hash::MessageDigest;
use openssl::nid::Nid;
use openssl::pkey::{PKey, Public};
use openssl::sign::Verifier;

const SIGN_DOMAIN: &str = "dot1os-app-v1";
const ML_DSA_65_PK_LEN: usize = 1952;
const ML_DSA_65_SIG_LEN: usize = 3309;
// RFC 9881 SubjectPublicKeyInfo prefix for id-ml-dsa-65 (OID 2.16.840.1.101.3.4.3.18).
const ML_DSA_65_SPKI_PREFIX: [u8; 22] = [
    0x30, 0x82, 0x07, 0xb2, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x12, 0x03, 0x82,
    0x07, 0xa1, 0x00,
];

fn normalize_rule(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("registry allowlist entry must not be empty".into());
    }
    if trimmed.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err(format!("registry allowlist entry '{trimmed}' contains whitespace or control characters"));
    }
    let rest = if let Some((scheme, after)) = trimmed.split_once("://") {
        if !matches!(scheme.to_ascii_lowercase().as_str(), "https" | "docker" | "oci") {
            return Err(format!("registry allowlist entry '{trimmed}' must use HTTPS"));
        }
        after
    } else {
        trimmed
    };
    let clean = rest.trim_end_matches('/');
    if clean.is_empty() {
        return Err(format!("registry allowlist entry '{trimmed}' has an empty host"));
    }
    if clean.eq_ignore_ascii_case("local") {
        return Ok("local".into());
    }
    if clean.contains('?') || clean.contains('#') || clean.contains('@') {
        return Err(format!("registry allowlist entry '{trimmed}' must be a host or host/path prefix"));
    }
    match clean.split_once('/') {
        Some((host, path)) => {
            if host.is_empty() || path.contains("..") {
                return Err(format!("invalid registry allowlist entry '{trimmed}'"));
            }
            Ok(format!("{}/{path}", host.to_ascii_lowercase()))
        }
        None => Ok(clean.to_ascii_lowercase()),
    }
}

/// Validates all entries of `ExecEnv.{i}.X_ISPX-CO_AllowedRegistries`.
pub fn validate_allowed_registries(list: &TextList) -> Result<(), String> {
    for entry in &list.0 {
        if !entry.0.trim().is_empty() {
            normalize_rule(&entry.0)?;
        }
    }
    Ok(())
}

/// Checks whether `image` is permitted by `allowed`.
/// An empty allowlist allows any HTTPS registry for backward compatibility.
pub fn registry_allowed(image: &ImageRef, allowed: &TextList) -> Result<(), String> {
    let rules: Vec<String> =
        allowed.0.iter().filter(|e| !e.0.trim().is_empty()).map(|e| normalize_rule(&e.0)).collect::<Result<_, _>>()?;
    if rules.is_empty() {
        return Ok(());
    }
    match &image.source {
        Source::Local => {
            if rules.iter().any(|r| r == "local") {
                Ok(())
            } else {
                Err("local image source is not permitted by X_ISPX-CO_AllowedRegistries".into())
            }
        }
        Source::Registry { host, port, repo } => {
            let host_low = host.to_ascii_lowercase();
            let target_no_port = format!("{host_low}/{repo}");
            let target_with_port = format!("{host_low}:{port}/{repo}");
            let matched = rules.iter().any(|rule| {
                let candidate = if rule.split('/').next().is_some_and(|h| h.contains(':')) {
                    &target_with_port
                } else {
                    &target_no_port
                };
                if rule.contains('/') {
                    candidate == rule || candidate.strip_prefix(rule.as_str()).is_some_and(|rest| rest.starts_with('/'))
                } else {
                    let host_part = if rule.contains(':') { format!("{host_low}:{port}") } else { host_low.clone() };
                    host_part == *rule
                }
            });
            if matched {
                Ok(())
            } else {
                Err(format!("registry '{target_no_port}' is not permitted by X_ISPX-CO_AllowedRegistries"))
            }
        }
    }
}

/// Canonical message signed for an app OCI manifest digest.
pub fn signed_payload(digest_hex: &str) -> Vec<u8> {
    format!("{SIGN_DOMAIN}\nsha256:{}\n", digest_hex.to_ascii_lowercase()).into_bytes()
}

/// Collects enabled public signing keys from `Device.DeviceInfo.X_ISPX-CO_ImageKey.`.
pub fn enabled_image_keys(values: &Values) -> Vec<String> {
    ImageKey::all(values)
        .into_iter()
        .filter(|(_, k)| k.Enable && !k.Key.0.trim().is_empty())
        .map(|(_, k)| k.Key.0.trim().to_string())
        .collect()
}

enum KeyKind {
    MlDsa65(Box<VerifyingKey<MlDsa65>>),
    EcP384(PKey<Public>),
}

fn parse_key(text: &str) -> Option<KeyKind> {
    let clean: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let der = decode_block(&clean).ok()?;
    if der.len() == ML_DSA_65_SPKI_PREFIX.len() + ML_DSA_65_PK_LEN && der.starts_with(&ML_DSA_65_SPKI_PREFIX) {
        let enc = EncodedVerifyingKey::<MlDsa65>::try_from(&der[ML_DSA_65_SPKI_PREFIX.len()..]).ok()?;
        let vk = VerifyingKey::<MlDsa65>::decode(&enc);
        return Some(KeyKind::MlDsa65(Box::new(vk)));
    }
    let key = PKey::public_key_from_der(&der).ok()?;
    let is_p384 = key.ec_key().is_ok_and(|k| k.group().curve_name() == Some(Nid::SECP384R1));
    is_p384.then_some(KeyKind::EcP384(key))
}

/// Verifies a base64 `ML-DSA-65` (or interim `ECDSA P-384`) signature over the canonical
/// digest payload against enabled `X_ISPX-CO_ImageKey.` entries.
pub fn verify_digest_signature(digest_hex: &str, signature_b64: &str, keys: &[String]) -> Result<(), String> {
    let clean_sig: String = signature_b64.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if clean_sig.is_empty() {
        return Err("missing app image signature".into());
    }
    let sig_bytes = decode_block(&clean_sig).map_err(|_| "app image signature is not valid base64".to_string())?;
    let parsed_keys: Vec<KeyKind> = keys.iter().filter_map(|k| parse_key(k)).collect();
    if parsed_keys.is_empty() {
        return Err(
            "no enabled ML-DSA-65 or P-384 signing keys configured in Device.DeviceInfo.X_ISPX-CO_ImageKey.".into()
        );
    }
    let payload = signed_payload(digest_hex);
    let valid = parsed_keys.iter().any(|key| match key {
        KeyKind::MlDsa65(vk) => {
            if sig_bytes.len() != ML_DSA_65_SIG_LEN {
                return false;
            }
            let Ok(enc) = EncodedSignature::<MlDsa65>::try_from(sig_bytes.as_slice()) else {
                return false;
            };
            let Some(sig) = Signature::<MlDsa65>::decode(&enc) else {
                return false;
            };
            vk.verify_with_context(&payload, b"", &sig)
        }
        KeyKind::EcP384(pkey) => Verifier::new(MessageDigest::sha384(), pkey)
            .and_then(|mut v| v.verify_oneshot(&sig_bytes, &payload))
            .unwrap_or(false),
    });
    if valid { Ok(()) } else { Err("app image signature verification failed".into()) }
}

/// Checks signature policy: mandatory when `require_signature` is true, and always
/// verified when a non-empty signature is supplied.
pub fn check_signature_policy(
    digest_hex: &str,
    signature_b64: &str,
    require_signature: bool,
    values: &Values,
) -> Result<(), String> {
    if signature_b64.trim().is_empty() {
        if require_signature {
            return Err("app image signature is required by X_ISPX-CO_RequireSignature".into());
        }
        return Ok(());
    }
    let keys = enabled_image_keys(values);
    verify_digest_signature(digest_hex, signature_b64, &keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot1os_sdk::Text;
    use ml_dsa::{Keypair, SigningKey as MlSigningKey};
    use openssl::base64::encode_block;
    use openssl::ec::{EcGroup, EcKey};
    use openssl::sign::Signer;

    fn list(items: &[&str]) -> TextList {
        let mut out = TextList::default();
        for item in items {
            out.0.push(Text::from(*item));
        }
        out
    }

    fn mldsa_keypair(seed_byte: u8) -> (MlSigningKey<MlDsa65>, String) {
        let sk = MlSigningKey::<MlDsa65>::from_seed(&[seed_byte; 32].into());
        let mut der = ML_DSA_65_SPKI_PREFIX.to_vec();
        der.extend_from_slice(&sk.verifying_key().encode());
        (sk, encode_block(&der))
    }

    fn p384_keypair() -> (PKey<openssl::pkey::Private>, String) {
        let group = EcGroup::from_curve_name(Nid::SECP384R1).unwrap();
        let ec = EcKey::generate(&group).unwrap();
        let pkey = PKey::from_ec_key(ec).unwrap();
        let pub_der = pkey.public_key_to_der().unwrap();
        (pkey, encode_block(&pub_der))
    }

    #[test]
    fn allowlist_enforces_exact_host_and_path_boundaries() {
        let digest = "a".repeat(64);
        let good = ImageRef::parse(&format!("ghcr.io/ispx-limited/dot1os-ui@sha256:{digest}")).unwrap();
        let evil_prefix = ImageRef::parse(&format!("ghcr.io/ispx-limited-evil/dot1os-ui@sha256:{digest}")).unwrap();
        let other_host = ImageRef::parse(&format!("docker.io/library/alpine@sha256:{digest}")).unwrap();
        let local = ImageRef::parse(&format!("file://app@sha256:{digest}")).unwrap();

        // Empty allowlist allows any HTTPS registry.
        assert!(registry_allowed(&other_host, &list(&[])).is_ok());

        // Strict path boundary match.
        let allowed = list(&["ghcr.io/ispx-limited"]);
        assert!(registry_allowed(&good, &allowed).is_ok());
        assert!(registry_allowed(&evil_prefix, &allowed).is_err());
        assert!(registry_allowed(&other_host, &allowed).is_err());
        assert!(registry_allowed(&local, &allowed).is_err());

        // Host-only rule and explicit local entry.
        let host_only = list(&["https://ghcr.io/", "local"]);
        assert!(registry_allowed(&good, &host_only).is_ok());
        assert!(registry_allowed(&local, &host_only).is_ok());

        // Validation rejects http:// and whitespace.
        assert!(validate_allowed_registries(&list(&["http://evil.example"])).is_err());
        assert!(validate_allowed_registries(&list(&["ghcr.io/a b"])).is_err());
    }

    #[test]
    fn mldsa65_and_p384_signature_verification() {
        let digest = "b".repeat(64);
        let other_digest = "c".repeat(64);
        let payload = signed_payload(&digest);

        let (ml_sk, ml_pk) = mldsa_keypair(7);
        let (_, wrong_pk) = mldsa_keypair(9);
        let ml_sig = encode_block(&ml_sk.expanded_key().sign_deterministic(&payload, b"").unwrap().encode());

        assert!(verify_digest_signature(&digest, &ml_sig, std::slice::from_ref(&ml_pk)).is_ok());
        assert!(verify_digest_signature(&other_digest, &ml_sig, std::slice::from_ref(&ml_pk)).is_err());
        assert!(verify_digest_signature(&digest, &ml_sig, &[wrong_pk]).is_err());

        let (p_sk, p_pk) = p384_keypair();
        let mut signer = Signer::new(MessageDigest::sha384(), &p_sk).unwrap();
        let p_sig = encode_block(&signer.sign_oneshot_to_vec(&payload).unwrap());
        assert!(verify_digest_signature(&digest, &p_sig, &[p_pk]).is_ok());

        // Disabled key must be ignored.
        let mut values = Values::new();
        values.insert("Device.DeviceInfo.X_ISPX-CO_ImageKey.1.Enable".into(), "false".into());
        values.insert("Device.DeviceInfo.X_ISPX-CO_ImageKey.1.Key".into(), ml_pk.clone());
        assert!(check_signature_policy(&digest, "", true, &values).is_err());
        assert!(check_signature_policy(&digest, "", false, &values).is_ok());
        assert!(check_signature_policy(&digest, &ml_sig, true, &values).is_err());

        values.insert("Device.DeviceInfo.X_ISPX-CO_ImageKey.1.Enable".into(), "true".into());
        assert!(check_signature_policy(&digest, &ml_sig, true, &values).is_ok());
    }
}

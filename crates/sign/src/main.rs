//! Host-only CLI for generating FIPS 204 ML-DSA-65 signing keys, extracting
//! public keys, signing firmware image labels, and verifying signatures.
//!
//! Uses RFC 9881 DER/PEM encodings (OID 2.16.840.1.101.3.4.3.18) with the
//! 32-byte seed-only private key form so keys interoperate with OpenSSL 3.5+.

use ml_dsa::{EncodedSignature, EncodedVerifyingKey, Keypair, MlDsa65, Signature, SigningKey, VerifyingKey};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::ExitCode;

// RFC 9881 id-ml-dsa-65 (OID 2.16.840.1.101.3.4.3.18).
// SubjectPublicKeyInfo: SEQUENCE(1970) { AlgorithmIdentifier(11), BIT STRING(1953, 0 unused) }.
const SPKI_PREFIX: [u8; 22] = [
    0x30, 0x82, 0x07, 0xb2, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x12, 0x03, 0x82,
    0x07, 0xa1, 0x00,
];
// OneAsymmetricKey (seed form): SEQUENCE(52) { v0, AlgorithmIdentifier(11), OCTET STRING(34) { [0] 32-byte seed } }.
const PKCS8_SEED_PREFIX: [u8; 22] = [
    0x30, 0x34, 0x02, 0x01, 0x00, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x12, 0x04,
    0x22, 0x80, 0x20,
];
const PK_LEN: usize = 1952;
const SIG_LEN: usize = 3309;
const SEED_LEN: usize = 32;
const PRIV_LABEL: &str = "PRIVATE KEY";
const PUB_LABEL: &str = "PUBLIC KEY";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["keygen", out] => keygen(Path::new(out)),
        ["pub", key] => print_pub(Path::new(key)),
        ["sign", key, msg] => sign(Path::new(key), Path::new(msg)),
        ["verify", pub_key, msg, sig] => verify(Path::new(pub_key), Path::new(msg), Path::new(sig)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: dot1os-sign keygen <out> | pub <key> | sign <key> <msg> | verify <pub> <msg> <sig>",
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("dot1os-sign: {err}");
            ExitCode::FAILURE
        }
    }
}

fn keygen(out: &Path) -> io::Result<()> {
    if out.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} already exists", out.display())));
    }
    let pub_path = format!("{}.pub", out.display());
    if Path::new(&pub_path).exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{pub_path} already exists")));
    }

    let mut seed = [0u8; SEED_LEN];
    fill_os_random(&mut seed)?;
    let sk = SigningKey::<MlDsa65>::from_seed(&seed.into());
    let pk_bytes = sk.verifying_key().encode();

    let priv_der = encode_pkcs8_seed(&seed);
    let pub_der = encode_spki(pk_bytes.as_slice())?;

    let mut priv_file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(out)?;
    priv_file.write_all(encode_pem(PRIV_LABEL, &priv_der).as_bytes())?;
    let mut pub_file = OpenOptions::new().write(true).create_new(true).mode(0o644).open(&pub_path)?;
    pub_file.write_all(encode_pem(PUB_LABEL, &pub_der).as_bytes())?;
    Ok(())
}

fn print_pub(path: &Path) -> io::Result<()> {
    let pem = fs::read_to_string(path)?;
    let spki = if let Some(der) = decode_pem(&pem, PUB_LABEL) {
        parse_spki(&der)?;
        der
    } else if let Some(der) = decode_pem(&pem, PRIV_LABEL) {
        let seed = parse_pkcs8_seed(&der)?;
        let sk = SigningKey::<MlDsa65>::from_seed(&seed.into());
        encode_spki(sk.verifying_key().encode().as_slice())?
    } else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not an ML-DSA-65 PEM key"));
    };
    println!("{}", b64_encode(&spki));
    Ok(())
}

fn sign(key_path: &Path, msg_path: &Path) -> io::Result<()> {
    let pem = fs::read_to_string(key_path)?;
    let der = decode_pem(&pem, PRIV_LABEL)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not a PKCS#8 private key PEM"))?;
    let seed = parse_pkcs8_seed(&der)?;
    let sk = SigningKey::<MlDsa65>::from_seed(&seed.into());
    let message = fs::read(msg_path)?;
    let sig = sk
        .expanded_key()
        .sign_deterministic(&message, b"")
        .map_err(|_| io::Error::other("ML-DSA-65 signing failed"))?;
    io::stdout().write_all(sig.encode().as_slice())
}

fn verify(pub_path: &Path, msg_path: &Path, sig_path: &Path) -> io::Result<()> {
    let pem = fs::read_to_string(pub_path)?;
    let der = decode_pem(&pem, PUB_LABEL)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not a SPKI public key PEM"))?;
    let pk_bytes = parse_spki(&der)?;
    let enc_vk = EncodedVerifyingKey::<MlDsa65>::try_from(pk_bytes.as_slice())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid key length"))?;
    let vk = VerifyingKey::<MlDsa65>::decode(&enc_vk);
    let message = fs::read(msg_path)?;
    let sig_bytes = fs::read(sig_path)?;
    if sig_bytes.len() != SIG_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("expected {SIG_LEN}-byte signature")));
    }
    let enc_sig = EncodedSignature::<MlDsa65>::try_from(sig_bytes.as_slice())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid signature length"))?;
    let sig = Signature::<MlDsa65>::decode(&enc_sig)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed signature"))?;
    if vk.verify_with_context(&message, b"", &sig) {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidData, "invalid signature"))
    }
}

fn fill_os_random(out: &mut [u8]) -> io::Result<()> {
    // Use the OS CSPRNG directly via /dev/urandom, avoiding an extra crate.
    let mut f = fs::File::open("/dev/urandom")?;
    let mut filled = 0;
    while filled < out.len() {
        let n = io::Read::read(&mut f, &mut out[filled..])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short read from /dev/urandom"));
        }
        filled += n;
    }
    Ok(())
}

fn encode_spki(pk: &[u8]) -> io::Result<Vec<u8>> {
    if pk.len() != PK_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected public key length"));
    }
    let mut out = Vec::with_capacity(SPKI_PREFIX.len() + PK_LEN);
    out.extend_from_slice(&SPKI_PREFIX);
    out.extend_from_slice(pk);
    Ok(out)
}

fn parse_spki(der: &[u8]) -> io::Result<[u8; PK_LEN]> {
    if der.len() != SPKI_PREFIX.len() + PK_LEN || !der.starts_with(&SPKI_PREFIX) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not an RFC 9881 ML-DSA-65 SPKI public key"));
    }
    der[SPKI_PREFIX.len()..].try_into().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid key length"))
}

fn encode_pkcs8_seed(seed: &[u8; SEED_LEN]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PKCS8_SEED_PREFIX.len() + SEED_LEN);
    out.extend_from_slice(&PKCS8_SEED_PREFIX);
    out.extend_from_slice(seed);
    out
}

fn parse_pkcs8_seed(der: &[u8]) -> io::Result<[u8; SEED_LEN]> {
    if der.len() != PKCS8_SEED_PREFIX.len() + SEED_LEN || !der.starts_with(&PKCS8_SEED_PREFIX) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not an RFC 9881 ML-DSA-65 seed PKCS#8 private key"));
    }
    der[PKCS8_SEED_PREFIX.len()..]
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid seed length"))
}

fn encode_pem(label: &str, der: &[u8]) -> String {
    let b64 = b64_encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

fn decode_pem(text: &str, label: &str) -> Option<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.len() < 3 || lines[0] != begin || lines[lines.len() - 1] != end {
        return None;
    }
    b64_decode(&lines[1..lines.len() - 1].concat())
}

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { B64_TABLE[((n >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64_TABLE[(n & 0x3f) as usize] as char } else { '=' });
    }
    out
}

fn b64_val(b: u8) -> Option<u32> {
    match b {
        b'A'..=b'Z' => Some(u32::from(b - b'A')),
        b'a'..=b'z' => Some(u32::from(b - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(b - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn b64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let c0 = b64_val(chunk[0])?;
        let c1 = b64_val(chunk[1])?;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        if pad2 && !pad3 {
            return None;
        }
        let c2 = if pad2 { 0 } else { b64_val(chunk[2])? };
        let c3 = if pad3 { 0 } else { b64_val(chunk[3])? };
        let n = (c0 << 18) | (c1 << 12) | (c2 << 6) | c3;
        out.push((n >> 16) as u8);
        if !pad2 {
            out.push((n >> 8) as u8);
        }
        if !pad3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_base64() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar"] {
            let enc = b64_encode(data);
            if data.is_empty() {
                assert_eq!(enc, "");
            } else {
                assert_eq!(b64_decode(&enc).as_deref(), Some(data));
            }
        }
    }

    #[test]
    fn der_encodings_match_rfc9881() {
        let seed = [0x42u8; SEED_LEN];
        let sk = SigningKey::<MlDsa65>::from_seed(&seed.into());
        let pk_bytes = sk.verifying_key().encode();
        let priv_der = encode_pkcs8_seed(&seed);
        let pub_der = encode_spki(pk_bytes.as_slice()).unwrap();
        assert_eq!(priv_der.len(), 54);
        assert_eq!(pub_der.len(), 1974);
        assert_eq!(parse_pkcs8_seed(&priv_der).unwrap(), seed);
        assert_eq!(parse_spki(&pub_der).unwrap().as_slice(), pk_bytes.as_slice());

        let msg = b"dot1os image\nversion 1.0.0\n";
        let sig = sk.expanded_key().sign_deterministic(msg, b"").unwrap();
        let vk2 = VerifyingKey::<MlDsa65>::decode(&pk_bytes);
        assert!(vk2.verify_with_context(msg, b"", &sig));
        assert!(!vk2.verify_with_context(b"dot1os image\nversion 1.0.1\n", b"", &sig));
    }

    #[test]
    fn keygen_pub_sign_verify_cli() {
        let dir = std::env::temp_dir().join(format!("dot1os-sign-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let key = dir.join("test.pem");
        let pub_key = dir.join("test.pem.pub");
        let msg = dir.join("msg");
        let sig_file = dir.join("sig");
        fs::write(&msg, b"signed payload").unwrap();

        keygen(&key).unwrap();
        assert!(keygen(&key).is_err(), "refuses to overwrite existing key");
        print_pub(&key).unwrap();
        print_pub(&pub_key).unwrap();

        let seed = parse_pkcs8_seed(&decode_pem(&fs::read_to_string(&key).unwrap(), PRIV_LABEL).unwrap()).unwrap();
        let sk = SigningKey::<MlDsa65>::from_seed(&seed.into());
        let sig = sk.expanded_key().sign_deterministic(&fs::read(&msg).unwrap(), b"").unwrap();
        let mut raw = sig.encode().to_vec();
        fs::write(&sig_file, &raw).unwrap();
        verify(&pub_key, &msg, &sig_file).unwrap();

        raw[0] ^= 1;
        fs::write(&sig_file, &raw).unwrap();
        assert!(verify(&pub_key, &msg, &sig_file).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}

//! WSC 2.0 M1/M2 encoder, decoder, and key derivation for EasyMesh AP-Autoconfiguration.
//!
//! Uses OpenSSL (`0025`) with DH Group 5 (1536-bit RFC 3526 MODP), `kdf_256` with label
//! `"Wi-Fi Easy and Secure Key Derivation"`, AES-128-CBC PKCS7 encrypted settings, HMAC-SHA256
//! authenticators truncated to 8 bytes, and tolerant WFA Vendor Extension (`0x1049`, OUI
//! `00:37:2a`, Multi-AP Extension subelement `0x06`) parsing.

use openssl::bn::{BigNum, BigNumContext};
use openssl::hash::MessageDigest;
use openssl::pkey::PKey;
use openssl::rand::rand_bytes;
use openssl::sign::Signer;
use openssl::symm::{Cipher, decrypt, encrypt};

// WSC attribute IDs.
const ATTR_AUTH_TYPE: u16 = 0x1003;
const ATTR_AUTH_TYPE_FLAGS: u16 = 0x1004;
const ATTR_AUTHENTICATOR: u16 = 0x1005;
const ATTR_CONFIG_METHODS: u16 = 0x1008;
const ATTR_CONN_TYPE_FLAGS: u16 = 0x100d;
const ATTR_CREDENTIAL: u16 = 0x100e;
const ATTR_ENCR_TYPE: u16 = 0x100f;
const ATTR_ENCR_TYPE_FLAGS: u16 = 0x1010;
const ATTR_ENCR_SETTINGS: u16 = 0x1018;
const ATTR_ENROLLEE_NONCE: u16 = 0x101a;
const ATTR_KEY_WRAP_AUTH: u16 = 0x101e;
const ATTR_MAC_ADDR: u16 = 0x1020;
const ATTR_MANUFACTURER: u16 = 0x1021;
const ATTR_MSG_TYPE: u16 = 0x1022;
const ATTR_MODEL_NAME: u16 = 0x1023;
const ATTR_MODEL_NUMBER: u16 = 0x1024;
const ATTR_NETWORK_INDEX: u16 = 0x1026;
const ATTR_NETWORK_KEY: u16 = 0x1027;
const ATTR_PRIMARY_DEV_TYPE: u16 = 0x1054;
const ATTR_PUBLIC_KEY: u16 = 0x1032;
const ATTR_REGISTRAR_NONCE: u16 = 0x1039;
const ATTR_RF_BANDS: u16 = 0x103c;
const ATTR_SERIAL_NUMBER: u16 = 0x1042;
const ATTR_SSID: u16 = 0x1045;
const ATTR_UUID_E: u16 = 0x1047;
const ATTR_UUID_R: u16 = 0x1048;
const ATTR_VENDOR_EXT: u16 = 0x1049;
const ATTR_VERSION: u16 = 0x104a;
const ATTR_ASSOC_STATE: u16 = 0x1002;
const ATTR_CONFIG_ERROR: u16 = 0x1009;
const ATTR_DEV_PASS_ID: u16 = 0x1012;
const ATTR_OS_VERSION: u16 = 0x102d;
const ATTR_DEVICE_NAME: u16 = 0x1011;

const MSG_M1: u8 = 0x04;
const MSG_M2: u8 = 0x05;

const WFA_OUI: [u8; 3] = [0x00, 0x37, 0x2a];
const WFA_SUB_VERSION2: u8 = 0x00;
const WFA_SUB_MULTIAP_EXT: u8 = 0x06;
const KDF_LABEL: &[u8] = b"Wi-Fi Easy and Secure Key Derivation";
const DH_KEY_LEN: usize = 192;

pub const AUTH_OPEN: u16 = 0x0001;
pub const AUTH_WPA2_PSK: u16 = 0x0020;
pub const AUTH_SAE: u16 = 0x0040;
pub const AUTH_WPA2_SAE: u16 = AUTH_WPA2_PSK | AUTH_SAE;

pub const ENCR_NONE: u16 = 0x0001;
pub const ENCR_AES: u16 = 0x0008;

pub const MAP_EXT_BSTA: u8 = 0x80;
pub const MAP_EXT_BACKHAUL_BSS: u8 = 0x40;
pub const MAP_EXT_FRONTHAUL_BSS: u8 = 0x20;
pub const MAP_EXT_TEARDOWN: u8 = 0x10;

// RFC 3526 Group 5 (1536-bit MODP prime).
const DH_GROUP5_PRIME_HEX: &str = "\
FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD1\
29024E088A67CC74020BBEA63B139B22514A08798E3404DD\
EF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245\
E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED\
EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3D\
C2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F\
83655D23DCA3AD961C62F356208552BB9ED529077096966D\
670C354E4ABC9804F1746C08CA237327FFFFFFFFFFFFFFFF";

/// Decoded credential carried inside WSC M2 Encrypted Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WscCredential {
    pub ssid: String,
    pub auth_type: u16,
    pub encr_type: u16,
    pub network_key: String,
    pub mac: [u8; 6],
    /// Multi-AP Extension flags byte (`MAP_EXT_*`).
    pub map_ext: u8,
}

/// Decoded WSC M1 message sent by an EasyMesh Agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WscM1 {
    pub mac: [u8; 6],
    pub enrollee_nonce: [u8; 16],
    pub pub_key: Vec<u8>,
    pub rf_bands: u8,
    pub auth_type_flags: u16,
    pub raw: Vec<u8>,
}

/// Built WSC M2 message ready to carry inside TLV `0x11`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WscM2 {
    pub raw: Vec<u8>,
}

/// Agent-side ephemeral state kept between sending M1 and decrypting M2.
pub struct M1Context {
    priv_key: BigNum,
    pub_key: Vec<u8>,
    enrollee_nonce: [u8; 16],
    m1_raw: Vec<u8>,
}

impl M1Context {
    /// Generates a fresh DH Group 5 keypair and builds an encoded WSC M1 payload.
    pub fn build(mac: [u8; 6], rf_bands: u8, manufacturer: &str, model: &str, serial: &str) -> Result<Self, String> {
        let (priv_key, pub_key) = generate_dh_keypair()?;
        let mut enrollee_nonce = [0u8; 16];
        rand_bytes(&mut enrollee_nonce).map_err(|e| e.to_string())?;
        let mut uuid = [0u8; 16];
        rand_bytes(&mut uuid).map_err(|e| e.to_string())?;

        let mut raw = Vec::new();
        put_attr(&mut raw, ATTR_VERSION, &[0x10]);
        put_attr(&mut raw, ATTR_MSG_TYPE, &[MSG_M1]);
        put_attr(&mut raw, ATTR_UUID_E, &uuid);
        put_attr(&mut raw, ATTR_MAC_ADDR, &mac);
        put_attr(&mut raw, ATTR_ENROLLEE_NONCE, &enrollee_nonce);
        put_attr(&mut raw, ATTR_PUBLIC_KEY, &pub_key);
        put_attr(&mut raw, ATTR_AUTH_TYPE_FLAGS, &AUTH_WPA2_SAE.to_be_bytes());
        put_attr(&mut raw, ATTR_ENCR_TYPE_FLAGS, &(ENCR_AES | ENCR_NONE).to_be_bytes());
        put_attr(&mut raw, ATTR_CONN_TYPE_FLAGS, &[0x01]);
        put_attr(&mut raw, ATTR_CONFIG_METHODS, &0x0080u16.to_be_bytes());
        put_attr(&mut raw, ATTR_MANUFACTURER, manufacturer.as_bytes());
        put_attr(&mut raw, ATTR_MODEL_NAME, model.as_bytes());
        put_attr(&mut raw, ATTR_MODEL_NUMBER, model.as_bytes());
        put_attr(&mut raw, ATTR_SERIAL_NUMBER, serial.as_bytes());
        put_attr(&mut raw, ATTR_PRIMARY_DEV_TYPE, &[0x00, 0x06, 0x00, 0x50, 0xf2, 0x04, 0x00, 0x01]);
        put_attr(&mut raw, ATTR_DEVICE_NAME, model.as_bytes());
        put_attr(&mut raw, ATTR_RF_BANDS, &[rf_bands]);
        put_attr(&mut raw, ATTR_ASSOC_STATE, &0x0000u16.to_be_bytes());
        put_attr(&mut raw, ATTR_DEV_PASS_ID, &0x0000u16.to_be_bytes());
        put_attr(&mut raw, ATTR_CONFIG_ERROR, &0x0000u16.to_be_bytes());
        put_attr(&mut raw, ATTR_OS_VERSION, &0x8000_0000u32.to_be_bytes());
        put_attr(&mut raw, ATTR_VENDOR_EXT, &wfa_version2_ext());
        Ok(Self { priv_key, pub_key, enrollee_nonce, m1_raw: raw })
    }

    pub fn m1_bytes(&self) -> &[u8] {
        &self.m1_raw
    }

    /// Verifies authenticators on an incoming WSC M2 and decrypts its credential.
    pub fn decrypt_m2(&self, m2_raw: &[u8]) -> Result<WscCredential, String> {
        let attrs = parse_attrs(m2_raw).ok_or("malformed WSC M2 attributes")?;
        if find_attr(&attrs, ATTR_MSG_TYPE) != Some(&[MSG_M2][..]) {
            return Err("not a WSC M2 message".into());
        }
        let n1 = find_attr(&attrs, ATTR_ENROLLEE_NONCE).ok_or("missing enrollee nonce")?;
        if n1 != self.enrollee_nonce {
            return Err("M2 enrollee nonce mismatch".into());
        }
        let n2 = find_attr(&attrs, ATTR_REGISTRAR_NONCE).ok_or("missing registrar nonce")?;
        let r_pub = find_attr(&attrs, ATTR_PUBLIC_KEY).ok_or("missing registrar public key")?;
        let encr = find_attr(&attrs, ATTR_ENCR_SETTINGS).ok_or("missing encrypted settings")?;
        let m2_auth = find_attr(&attrs, ATTR_AUTHENTICATOR).ok_or("missing M2 authenticator")?;
        if encr.len() < 32 {
            return Err("encrypted settings too short".into());
        }

        let shared = dh_compute_shared(&self.priv_key, r_pub)?;
        let m1_attrs = parse_attrs(&self.m1_raw).unwrap_or_default();
        let mac = find_attr(&attrs, ATTR_MAC_ADDR)
            .filter(|m| m.len() == 6)
            .or_else(|| find_attr(&m1_attrs, ATTR_MAC_ADDR))
            .ok_or("missing MAC in M1/M2")?;
        let (auth_key, key_wrap_key) = derive_keys(&shared, n1, mac, n2)?;

        // M2 Authenticator covers M1 || M2_without_authenticator_attr.
        let auth_pos = find_attr_offset(m2_raw, ATTR_AUTHENTICATOR).ok_or("missing authenticator offset")?;
        let mut signed = Vec::with_capacity(self.m1_raw.len() + auth_pos);
        signed.extend_from_slice(&self.m1_raw);
        signed.extend_from_slice(&m2_raw[..auth_pos]);
        let expected_auth = hmac_sha256_8(&auth_key, &signed)?;
        if m2_auth != expected_auth {
            return Err("M2 authenticator mismatch".into());
        }

        let iv = &encr[..16];
        let ct = &encr[16..];
        let pt = decrypt(Cipher::aes_128_cbc(), &key_wrap_key, Some(iv), ct)
            .map_err(|e| format!("decrypt settings failed: {e}"))?;
        let inner = parse_attrs(&pt).ok_or("malformed decrypted settings")?;
        let kwa_pos = find_attr_offset(&pt, ATTR_KEY_WRAP_AUTH).ok_or("missing key wrap auth")?;
        let kwa = find_attr(&inner, ATTR_KEY_WRAP_AUTH).ok_or("missing key wrap auth value")?;
        if kwa != hmac_sha256_8(&auth_key, &pt[..kwa_pos])? {
            return Err("M2 key wrap authenticator mismatch".into());
        }

        let cred_raw = find_attr(&inner, ATTR_CREDENTIAL).ok_or("missing credential attribute")?;
        let cred = parse_attrs(cred_raw).ok_or("malformed credential attributes")?;
        let ssid = String::from_utf8_lossy(find_attr(&cred, ATTR_SSID).unwrap_or_default()).into_owned();
        let auth_type = find_attr(&cred, ATTR_AUTH_TYPE)
            .and_then(|b| Some(u16::from_be_bytes(b.try_into().ok()?)))
            .unwrap_or(AUTH_OPEN);
        let encr_type = find_attr(&cred, ATTR_ENCR_TYPE)
            .and_then(|b| Some(u16::from_be_bytes(b.try_into().ok()?)))
            .unwrap_or(ENCR_NONE);
        let network_key = String::from_utf8_lossy(find_attr(&cred, ATTR_NETWORK_KEY).unwrap_or_default()).into_owned();
        let cred_mac = find_attr(&cred, ATTR_MAC_ADDR).and_then(|b| b.try_into().ok()).unwrap_or([0; 6]);
        let map_ext = parse_map_ext(&cred).unwrap_or(0);
        Ok(WscCredential { ssid, auth_type, encr_type, network_key, mac: cred_mac, map_ext })
    }

    pub fn public_key(&self) -> &[u8] {
        &self.pub_key
    }
}

/// Parses an incoming WSC M1 payload.
pub fn parse_m1(raw: &[u8]) -> Result<WscM1, String> {
    let attrs = parse_attrs(raw).ok_or("malformed WSC M1 attributes")?;
    if find_attr(&attrs, ATTR_MSG_TYPE) != Some(&[MSG_M1][..]) {
        return Err("not a WSC M1 message".into());
    }
    let mac = find_attr(&attrs, ATTR_MAC_ADDR).and_then(|b| b.try_into().ok()).ok_or("missing M1 MAC address")?;
    let enrollee_nonce =
        find_attr(&attrs, ATTR_ENROLLEE_NONCE).and_then(|b| b.try_into().ok()).ok_or("missing M1 enrollee nonce")?;
    let pub_key = find_attr(&attrs, ATTR_PUBLIC_KEY).ok_or("missing M1 public key")?.to_vec();
    let rf_bands = find_attr(&attrs, ATTR_RF_BANDS).and_then(|b| b.first().copied()).unwrap_or(0);
    let auth_type_flags = find_attr(&attrs, ATTR_AUTH_TYPE_FLAGS)
        .and_then(|b| Some(u16::from_be_bytes(b.try_into().ok()?)))
        .unwrap_or(AUTH_WPA2_PSK);
    Ok(WscM1 { mac, enrollee_nonce, pub_key, rf_bands, auth_type_flags, raw: raw.to_vec() })
}

/// Builds a WSC M2 message encrypted for the agent that sent `m1`.
pub fn build_m2(
    m1: &WscM1,
    cred: &WscCredential,
    rf_bands: u8,
    manufacturer: &str,
    model: &str,
    serial: &str,
) -> Result<WscM2, String> {
    let (priv_key, pub_key) = generate_dh_keypair()?;
    let mut registrar_nonce = [0u8; 16];
    rand_bytes(&mut registrar_nonce).map_err(|e| e.to_string())?;
    let mut uuid = [0u8; 16];
    rand_bytes(&mut uuid).map_err(|e| e.to_string())?;
    let mut iv = [0u8; 16];
    rand_bytes(&mut iv).map_err(|e| e.to_string())?;

    let shared = dh_compute_shared(&priv_key, &m1.pub_key)?;
    let (auth_key, key_wrap_key) = derive_keys(&shared, &m1.enrollee_nonce, &m1.mac, &registrar_nonce)?;

    let mut cred_buf = Vec::new();
    put_attr(&mut cred_buf, ATTR_NETWORK_INDEX, &[0x01]);
    put_attr(&mut cred_buf, ATTR_SSID, cred.ssid.as_bytes());
    put_attr(&mut cred_buf, ATTR_AUTH_TYPE, &cred.auth_type.to_be_bytes());
    put_attr(&mut cred_buf, ATTR_ENCR_TYPE, &cred.encr_type.to_be_bytes());
    put_attr(&mut cred_buf, ATTR_NETWORK_KEY, cred.network_key.as_bytes());
    put_attr(&mut cred_buf, ATTR_MAC_ADDR, &cred.mac);
    put_attr(&mut cred_buf, ATTR_VENDOR_EXT, &wfa_map_ext(cred.map_ext));

    let mut plain = Vec::new();
    put_attr(&mut plain, ATTR_CREDENTIAL, &cred_buf);
    let kwa = hmac_sha256_8(&auth_key, &plain)?;
    put_attr(&mut plain, ATTR_KEY_WRAP_AUTH, &kwa);

    let ct = encrypt(Cipher::aes_128_cbc(), &key_wrap_key, Some(&iv), &plain)
        .map_err(|e| format!("encrypt settings failed: {e}"))?;
    let mut encr_settings = Vec::with_capacity(16 + ct.len());
    encr_settings.extend_from_slice(&iv);
    encr_settings.extend_from_slice(&ct);

    let mut raw = Vec::new();
    put_attr(&mut raw, ATTR_VERSION, &[0x10]);
    put_attr(&mut raw, ATTR_MSG_TYPE, &[MSG_M2]);
    put_attr(&mut raw, ATTR_ENROLLEE_NONCE, &m1.enrollee_nonce);
    put_attr(&mut raw, ATTR_REGISTRAR_NONCE, &registrar_nonce);
    put_attr(&mut raw, ATTR_UUID_R, &uuid);
    put_attr(&mut raw, ATTR_PUBLIC_KEY, &pub_key);
    put_attr(&mut raw, ATTR_AUTH_TYPE_FLAGS, &AUTH_WPA2_SAE.to_be_bytes());
    put_attr(&mut raw, ATTR_ENCR_TYPE_FLAGS, &(ENCR_AES | ENCR_NONE).to_be_bytes());
    put_attr(&mut raw, ATTR_CONN_TYPE_FLAGS, &[0x01]);
    put_attr(&mut raw, ATTR_CONFIG_METHODS, &0x0080u16.to_be_bytes());
    put_attr(&mut raw, ATTR_MANUFACTURER, manufacturer.as_bytes());
    put_attr(&mut raw, ATTR_MODEL_NAME, model.as_bytes());
    put_attr(&mut raw, ATTR_MODEL_NUMBER, model.as_bytes());
    put_attr(&mut raw, ATTR_SERIAL_NUMBER, serial.as_bytes());
    put_attr(&mut raw, ATTR_PRIMARY_DEV_TYPE, &[0x00, 0x06, 0x00, 0x50, 0xf2, 0x04, 0x00, 0x01]);
    put_attr(&mut raw, ATTR_DEVICE_NAME, model.as_bytes());
    put_attr(&mut raw, ATTR_RF_BANDS, &[rf_bands]);
    put_attr(&mut raw, ATTR_ASSOC_STATE, &0x0000u16.to_be_bytes());
    put_attr(&mut raw, ATTR_CONFIG_ERROR, &0x0000u16.to_be_bytes());
    put_attr(&mut raw, ATTR_DEV_PASS_ID, &0x0000u16.to_be_bytes());
    put_attr(&mut raw, ATTR_OS_VERSION, &0x8000_0000u32.to_be_bytes());
    put_attr(&mut raw, ATTR_ENCR_SETTINGS, &encr_settings);
    put_attr(&mut raw, ATTR_VENDOR_EXT, &wfa_version2_ext());

    let mut signed = Vec::with_capacity(m1.raw.len() + raw.len());
    signed.extend_from_slice(&m1.raw);
    signed.extend_from_slice(&raw);
    let auth = hmac_sha256_8(&auth_key, &signed)?;
    put_attr(&mut raw, ATTR_AUTHENTICATOR, &auth);
    Ok(WscM2 { raw })
}

fn wfa_version2_ext() -> Vec<u8> {
    vec![WFA_OUI[0], WFA_OUI[1], WFA_OUI[2], WFA_SUB_VERSION2, 0x01, 0x20]
}

fn wfa_map_ext(flags: u8) -> Vec<u8> {
    vec![WFA_OUI[0], WFA_OUI[1], WFA_OUI[2], WFA_SUB_MULTIAP_EXT, 0x01, flags]
}

fn parse_map_ext(attrs: &[(u16, &[u8])]) -> Option<u8> {
    for &(kind, val) in attrs {
        if kind != ATTR_VENDOR_EXT || val.len() < 3 || val[..3] != WFA_OUI {
            continue;
        }
        // Tolerate unknown or trailing subelements per prplMesh/IOPSYS interop fixes.
        let mut off = 3;
        while off + 2 <= val.len() {
            let sub_id = val[off];
            let sub_len = val[off + 1] as usize;
            off += 2;
            if off + sub_len > val.len() {
                break;
            }
            if sub_id == WFA_SUB_MULTIAP_EXT && sub_len >= 1 {
                return Some(val[off]);
            }
            off += sub_len;
        }
    }
    None
}

fn put_attr(out: &mut Vec<u8>, kind: u16, val: &[u8]) {
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&(val.len() as u16).to_be_bytes());
    out.extend_from_slice(val);
}

fn parse_attrs(data: &[u8]) -> Option<Vec<(u16, &[u8])>> {
    let mut out = Vec::new();
    let mut off = 0;
    while off + 4 <= data.len() {
        let kind = u16::from_be_bytes([data[off], data[off + 1]]);
        let len = u16::from_be_bytes([data[off + 2], data[off + 3]]) as usize;
        off += 4;
        if off + len > data.len() {
            return None;
        }
        out.push((kind, &data[off..off + len]));
        off += len;
    }
    if off != data.len() {
        return None;
    }
    Some(out)
}

fn find_attr<'a>(attrs: &'a [(u16, &'a [u8])], kind: u16) -> Option<&'a [u8]> {
    attrs.iter().find(|(k, _)| *k == kind).map(|(_, v)| *v)
}

fn find_attr_offset(data: &[u8], target: u16) -> Option<usize> {
    let mut off = 0;
    while off + 4 <= data.len() {
        let kind = u16::from_be_bytes([data[off], data[off + 1]]);
        let len = u16::from_be_bytes([data[off + 2], data[off + 3]]) as usize;
        if kind == target {
            return Some(off);
        }
        off += 4 + len;
    }
    None
}

fn dh_group5_prime() -> Result<BigNum, String> {
    BigNum::from_hex_str(DH_GROUP5_PRIME_HEX).map_err(|e| e.to_string())
}

fn generate_dh_keypair() -> Result<(BigNum, Vec<u8>), String> {
    let p = dh_group5_prime()?;
    let g = BigNum::from_u32(2).map_err(|e| e.to_string())?;
    let mut ctx = BigNumContext::new().map_err(|e| e.to_string())?;
    // Random 1536-bit exponent clamped to [2, p - 2] without requiring OpenSSL's `dh` module (`no-dh`).
    let mut raw = [0u8; DH_KEY_LEN];
    rand_bytes(&mut raw).map_err(|e| e.to_string())?;
    let mut priv_key = BigNum::from_slice(&raw).map_err(|e| e.to_string())?;
    let two = BigNum::from_u32(2).map_err(|e| e.to_string())?;
    if priv_key < two || priv_key >= p {
        raw[0] &= 0x7f;
        raw[DH_KEY_LEN - 1] |= 0x03;
        priv_key = BigNum::from_slice(&raw).map_err(|e| e.to_string())?;
    }
    let mut pub_bn = BigNum::new().map_err(|e| e.to_string())?;
    pub_bn.mod_exp(&g, &priv_key, &p, &mut ctx).map_err(|e| e.to_string())?;
    // Zero-pad left to 192 bytes for strict third-party EasyMesh interoperability.
    let pub_key = pub_bn.to_vec_padded(DH_KEY_LEN as i32).map_err(|e| e.to_string())?;
    Ok((priv_key, pub_key))
}

fn dh_compute_shared(priv_key: &BigNum, peer_pub: &[u8]) -> Result<Vec<u8>, String> {
    let p = dh_group5_prime()?;
    let two = BigNum::from_u32(2).map_err(|e| e.to_string())?;
    let mut p_minus_two = BigNum::new().map_err(|e| e.to_string())?;
    p_minus_two.checked_sub(&p, &two).map_err(|e| e.to_string())?;
    let peer = BigNum::from_slice(peer_pub).map_err(|e| e.to_string())?;
    if peer < two || peer > p_minus_two {
        return Err("peer DH public key out of range".into());
    }
    let mut ctx = BigNumContext::new().map_err(|e| e.to_string())?;
    let mut secret = BigNum::new().map_err(|e| e.to_string())?;
    secret.mod_exp(&peer, priv_key, &p, &mut ctx).map_err(|e| e.to_string())?;
    secret.to_vec_padded(DH_KEY_LEN as i32).map_err(|e| e.to_string())
}

fn derive_keys(dh_secret: &[u8], n1: &[u8], mac: &[u8], n2: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let dh_key = openssl::sha::sha256(dh_secret);
    let mut kdk_input = Vec::with_capacity(n1.len() + mac.len() + n2.len());
    kdk_input.extend_from_slice(n1);
    kdk_input.extend_from_slice(mac);
    kdk_input.extend_from_slice(n2);
    let kdk = hmac_sha256(&dh_key, &kdk_input)?;

    // kdf_256 produces 80 bytes: auth_key (32) || key_wrap_key (16) || emsk (32).
    let mut derived = Vec::with_capacity(96);
    for iter in 1u32..=3 {
        let mut msg = Vec::with_capacity(4 + KDF_LABEL.len() + 4);
        msg.extend_from_slice(&iter.to_be_bytes());
        msg.extend_from_slice(KDF_LABEL);
        msg.extend_from_slice(&640u32.to_be_bytes());
        derived.extend_from_slice(&hmac_sha256(&kdk, &msg)?);
    }
    Ok((derived[..32].to_vec(), derived[32..48].to_vec()))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let pkey = PKey::hmac(key).map_err(|e| e.to_string())?;
    let mut signer = Signer::new(MessageDigest::sha256(), &pkey).map_err(|e| e.to_string())?;
    signer.update(data).map_err(|e| e.to_string())?;
    signer.sign_to_vec().map_err(|e| e.to_string())
}

fn hmac_sha256_8(key: &[u8], data: &[u8]) -> Result<[u8; 8], String> {
    let mac = hmac_sha256(key, data)?;
    mac[..8].try_into().map_err(|_| "hmac truncated".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsc_m1_m2_roundtrip_across_auth_modes_and_teardown() {
        let agent_mac = [0x02, 0xd1, 0x05, 0xaa, 0xbb, 0xcc];
        for (auth_type, key, map_ext) in [
            (AUTH_WPA2_PSK, "wpa2-secret-key", MAP_EXT_FRONTHAUL_BSS),
            (AUTH_SAE, "wpa3-sae-secret", MAP_EXT_FRONTHAUL_BSS | MAP_EXT_BACKHAUL_BSS),
            (AUTH_WPA2_SAE, "transition-pass", MAP_EXT_FRONTHAUL_BSS),
            (AUTH_OPEN, "", MAP_EXT_TEARDOWN),
        ] {
            let ctx = M1Context::build(agent_mac, 0x02, "ispx", "dot1os", "SN1").unwrap();
            assert_eq!(ctx.public_key().len(), DH_KEY_LEN);
            let m1 = parse_m1(ctx.m1_bytes()).unwrap();
            let cred = WscCredential {
                ssid: "HomeNet".into(),
                auth_type,
                encr_type: if auth_type == AUTH_OPEN { ENCR_NONE } else { ENCR_AES },
                network_key: key.into(),
                mac: agent_mac,
                map_ext,
            };
            let m2 = build_m2(&m1, &cred, 0x02, "ispx", "dot1os", "GW1").unwrap();
            let got = ctx.decrypt_m2(&m2.raw).unwrap();
            assert_eq!(got, cred);
        }
    }

    #[test]
    fn wfa_vendor_ext_ignores_unknown_and_trailing_subelements() {
        let mut ext = vec![WFA_OUI[0], WFA_OUI[1], WFA_OUI[2]];
        // Unknown subelement 0x09 (length 2) before Multi-AP Extension 0x06.
        ext.extend_from_slice(&[0x09, 0x02, 0xaa, 0xbb]);
        ext.extend_from_slice(&[WFA_SUB_MULTIAP_EXT, 0x01, MAP_EXT_FRONTHAUL_BSS | MAP_EXT_BACKHAUL_BSS]);
        // Trailing proprietary subelement 0x7f.
        ext.extend_from_slice(&[0x7f, 0x01, 0x42]);
        let attrs = [(ATTR_VENDOR_EXT, ext.as_slice())];
        assert_eq!(parse_map_ext(&attrs), Some(MAP_EXT_FRONTHAUL_BSS | MAP_EXT_BACKHAUL_BSS));
    }

    #[test]
    fn m2_rejects_tampered_authenticator() {
        let agent_mac = [0x02, 0, 0, 0, 0, 9];
        let ctx = M1Context::build(agent_mac, 0x01, "ispx", "dot1os", "SN2").unwrap();
        let m1 = parse_m1(ctx.m1_bytes()).unwrap();
        let cred = WscCredential {
            ssid: "HomeNet".into(),
            auth_type: AUTH_SAE,
            encr_type: ENCR_AES,
            network_key: "secret-pass".into(),
            mac: agent_mac,
            map_ext: MAP_EXT_FRONTHAUL_BSS,
        };
        let mut m2 = build_m2(&m1, &cred, 0x01, "ispx", "dot1os", "GW1").unwrap();
        let last = m2.raw.len() - 1;
        m2.raw[last] ^= 0xff;
        assert!(ctx.decrypt_m2(&m2.raw).is_err());
    }
}

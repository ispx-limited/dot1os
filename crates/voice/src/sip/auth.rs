//! RFC 2617 / RFC 7616 HTTP Digest authentication for SIP (MD5 and SHA-256).

use crate::sip::message::has_crlf;
use openssl::hash::{MessageDigest, hash};
use openssl::rand::rand_bytes;

/// Parsed Digest challenge from `WWW-Authenticate` or `Proxy-Authenticate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    pub algorithm: String,
    pub qop: Option<String>,
    pub stale: bool,
}

/// Parses a `Digest ...` challenge header value.
pub fn parse_challenge(header: &str) -> Option<Challenge> {
    let rest = header.trim();
    let (scheme, params) = rest.split_once(|c: char| c.is_ascii_whitespace())?;
    if !scheme.eq_ignore_ascii_case("digest") {
        return None;
    }

    let mut realm = None;
    let mut nonce = None;
    let mut opaque = None;
    let mut algorithm = "MD5".to_string();
    let mut qop_list = None;
    let mut stale = false;

    for (k, v) in parse_params(params) {
        if has_crlf(&v) {
            return None;
        }
        match k.to_ascii_lowercase().as_str() {
            "realm" => realm = Some(v),
            "nonce" => nonce = Some(v),
            "opaque" => opaque = Some(v),
            "algorithm" => algorithm = v,
            "qop" => qop_list = Some(v),
            "stale" => stale = v.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    let qop = qop_list.and_then(|list| {
        if list.split(',').any(|item| item.trim().eq_ignore_ascii_case("auth")) {
            Some("auth".to_string())
        } else {
            None
        }
    });

    Some(Challenge { realm: realm?, nonce: nonce?, opaque, algorithm, qop, stale })
}

/// Generates a random 16-hex-character `cnonce`.
pub fn make_cnonce() -> String {
    let mut buf = [0u8; 8];
    let _ = rand_bytes(&mut buf);
    hex_lower(&buf)
}

/// Builds a Digest `Authorization` or `Proxy-Authorization` header value.
#[allow(clippy::too_many_arguments)]
pub fn digest_authorization(
    challenge: &Challenge,
    username: &str,
    password: &str,
    method: &str,
    uri: &str,
    nc: u32,
    cnonce: &str,
) -> Result<String, &'static str> {
    if has_crlf(username) || has_crlf(password) || has_crlf(method) || has_crlf(uri) || has_crlf(cnonce) {
        return Err("control characters in digest auth input");
    }
    let algo_upper = challenge.algorithm.to_ascii_uppercase();
    let (md, is_sess) = match algo_upper.as_str() {
        "MD5" => (MessageDigest::md5(), false),
        "MD5-SESS" => (MessageDigest::md5(), true),
        "SHA-256" => (MessageDigest::sha256(), false),
        "SHA-256-SESS" => (MessageDigest::sha256(), true),
        _ => return Err("unsupported digest algorithm"),
    };

    let ha1_base = digest_hex(md, &format!("{username}:{}:{password}", challenge.realm))?;
    let ha1 = if is_sess { digest_hex(md, &format!("{ha1_base}:{}:{cnonce}", challenge.nonce))? } else { ha1_base };
    let ha2 = digest_hex(md, &format!("{method}:{uri}"))?;
    let nc_hex = format!("{nc:08x}");

    let response = if let Some(qop) = challenge.qop.as_deref() {
        digest_hex(md, &format!("{ha1}:{}:{nc_hex}:{cnonce}:{qop}:{ha2}", challenge.nonce))?
    } else {
        digest_hex(md, &format!("{ha1}:{}:{ha2}", challenge.nonce))?
    };

    let mut out = format!(
        "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", response=\"{}\", algorithm={}",
        escape_quoted(username),
        escape_quoted(&challenge.realm),
        escape_quoted(&challenge.nonce),
        escape_quoted(uri),
        response,
        challenge.algorithm,
    );
    if let Some(qop) = challenge.qop.as_deref() {
        out.push_str(&format!(", qop={qop}, nc={nc_hex}, cnonce=\"{}\"", escape_quoted(cnonce)));
    }
    if let Some(opaque) = challenge.opaque.as_deref() {
        out.push_str(&format!(", opaque=\"{}\"", escape_quoted(opaque)));
    }
    Ok(out)
}

fn digest_hex(md: MessageDigest, data: &str) -> Result<String, &'static str> {
    let bytes = hash(md, data.as_bytes()).map_err(|_| "digest hash failed")?;
    Ok(hex_lower(&bytes))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn escape_quoted(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn parse_params(input: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t' || bytes[i] == b',') {
            i += 1;
        }
        let k_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        let key = input[k_start..i].trim();
        if key.is_empty() || i >= bytes.len() || bytes[i] != b'=' {
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            continue;
        }
        i += 1; // skip '='
        while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let mut s = String::new();
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                }
                s.push(bytes[i] as char);
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'"' {
                i += 1;
            }
            s
        } else {
            let v_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            input[v_start..i].trim().to_string()
        };
        out.push((key.to_string(), val));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_md5_and_sha256_digest_responses() {
        let md5_ch = parse_challenge(
            "Digest realm=\"asterisk\", nonce=\"123456\", algorithm=MD5, qop=\"auth,auth-int\", opaque=\"op1\", stale=true",
        )
        .unwrap();
        assert_eq!(md5_ch.realm, "asterisk");
        assert_eq!(md5_ch.qop.as_deref(), Some("auth"));
        assert!(md5_ch.stale);
        let hdr =
            digest_authorization(&md5_ch, "1001", "secret", "REGISTER", "sip:example.net", 1, "abcdef01").unwrap();
        assert!(hdr.starts_with("Digest username=\"1001\", realm=\"asterisk\""));
        assert!(hdr.contains("qop=auth, nc=00000001, cnonce=\"abcdef01\""));
        assert!(hdr.contains("opaque=\"op1\""));

        let sha_ch =
            parse_challenge("Digest realm=\"example.net\", nonce=\"n1\", algorithm=SHA-256, qop=\"auth\"").unwrap();
        let sha_hdr =
            digest_authorization(&sha_ch, "1001", "secret", "REGISTER", "sip:example.net", 2, "01020304").unwrap();
        assert!(sha_hdr.contains("algorithm=SHA-256"));
        assert!(sha_hdr.contains("nc=00000002"));

        assert!(parse_challenge("Basic realm=\"x\"").is_none());
        assert!(parse_challenge("Digest realm=\"only-realm\"").is_none());
    }
}

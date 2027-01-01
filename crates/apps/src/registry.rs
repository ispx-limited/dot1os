//! Minimal OCI Distribution v2 client over HTTPS using `dot1os_tls` (decision 0039).

use crate::store::{BlobStore, ImageRef, Source, is_sha256_hex};
use dot1os_tls::{Authorities, Caller, Link, Papers};
use openssl::base64::encode_block;
use serde::Deserialize;
use std::io::{self, BufRead, BufReader, Cursor, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub const MAX_BLOB_BYTES: u64 = 64 * 1024 * 1024;
const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_REDIRECTS: usize = 5;
const ACCEPT_MANIFEST: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";

/// Target OCI platform (`os`, `architecture`, optional `variant`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    pub os: &'static str,
    pub arch: &'static str,
    pub variant: Option<&'static str>,
}

impl Platform {
    pub fn current() -> Platform {
        #[cfg(target_arch = "x86_64")]
        return Platform { os: "linux", arch: "amd64", variant: None };
        #[cfg(target_arch = "aarch64")]
        return Platform { os: "linux", arch: "arm64", variant: Some("v8") };
        #[cfg(target_arch = "arm")]
        return Platform { os: "linux", arch: "arm", variant: Some("v7") };
        #[cfg(target_arch = "mips64")]
        return Platform { os: "linux", arch: "mips64", variant: None };
        #[cfg(all(target_arch = "mips", target_endian = "big"))]
        return Platform { os: "linux", arch: "mips", variant: None };
        #[cfg(all(target_arch = "mips", target_endian = "little"))]
        return Platform { os: "linux", arch: "mipsle", variant: None };
        #[cfg(not(any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "mips64",
            target_arch = "mips"
        )))]
        return Platform { os: "linux", arch: "unknown", variant: None };
    }
}

pub fn matches_platform(entry_os: &str, entry_arch: &str, entry_variant: Option<&str>, want: Platform) -> bool {
    if entry_os != want.os || entry_arch != want.arch {
        return false;
    }
    match (want.variant, entry_variant) {
        (Some(w), Some(e)) => e.is_empty() || e == w,
        (Some(_), None) => true,
        (None, Some(e)) => e.is_empty(),
        (None, None) => true,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HttpsUrl {
    host: String,
    port: u16,
    path: String,
}

impl HttpsUrl {
    fn parse(raw: &str) -> Result<HttpsUrl, String> {
        let trimmed = raw.trim();
        let Some(rest) = trimmed.strip_prefix("https://") else {
            return Err("registry redirect and token endpoints must use HTTPS".into());
        };
        let rest = rest.split('#').next().unwrap_or(rest);
        let at = rest.find(['/', '?']).unwrap_or(rest.len());
        let (place, tail) = rest.split_at(at);
        let (host, port) = if let Some(after_bracket) = place.strip_prefix('[') {
            let (h, p) = after_bracket.split_once(']').ok_or_else(|| "invalid IPv6 host".to_string())?;
            let port = match p {
                "" => 443,
                s => s.strip_prefix(':').and_then(|v| v.parse().ok()).ok_or_else(|| "invalid port".to_string())?,
            };
            (h.to_string(), port)
        } else {
            match place.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), p.parse().map_err(|_| "invalid port".to_string())?),
                None => (place.to_string(), 443),
            }
        };
        if host.is_empty() || host.contains('@') {
            return Err("invalid host".into());
        }
        let path = if tail.starts_with('/') { tail.to_string() } else { format!("/{tail}") };
        Ok(HttpsUrl { host, port, path })
    }

    fn host_header(&self) -> String {
        let h = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.port == 443 { h } else { format!("{h}:{}", self.port) }
    }
}

struct Head {
    status: u16,
    length: Option<u64>,
    chunked: bool,
    location: Option<String>,
    www_auth: Option<String>,
}

fn parse_head(raw: &str) -> Result<Head, String> {
    let mut lines = raw.split("\r\n");
    let status_line = lines.next().ok_or_else(|| "empty HTTP response".to_string())?;
    let mut parts = status_line.split_whitespace();
    let proto = parts.next().unwrap_or("");
    if !proto.starts_with("HTTP/1.") {
        return Err(format!("unexpected HTTP version: {proto}"));
    }
    let status = parts.next().and_then(|s| s.parse::<u16>().ok()).ok_or_else(|| "invalid HTTP status".to_string())?;
    let mut head = Head { status, length: None, chunked: false, location: None, www_auth: None };
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((k, v)) = line.split_once(':') else { continue };
        let val = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "content-length" => {
                head.length = Some(val.parse::<u64>().map_err(|_| "invalid content-length".to_string())?)
            }
            "transfer-encoding" => head.chunked = val.to_ascii_lowercase().contains("chunked"),
            "location" => head.location = Some(val.to_string()),
            "www-authenticate" => head.www_auth = Some(val.to_string()),
            _ => {}
        }
    }
    Ok(head)
}

struct ChunkedReader<R> {
    inner: BufReader<R>,
    remaining: u64,
    done: bool,
}

impl<R: Read> Read for ChunkedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut line = String::new();
            let n = self.inner.read_line(&mut line)?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "chunked response cut short"));
            }
            let size_hex = line.trim().split(';').next().unwrap_or("").trim();
            let size = u64::from_str_radix(size_hex, 16)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "malformed chunk size"))?;
            if size == 0 {
                self.done = true;
                return Ok(0);
            }
            self.remaining = size;
        }
        let to_read = (buf.len() as u64).min(self.remaining) as usize;
        let got = self.inner.read(&mut buf[..to_read])?;
        if got == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "chunked response cut short"));
        }
        self.remaining -= got as u64;
        if self.remaining == 0 {
            let mut crlf = [0u8; 2];
            self.inner.read_exact(&mut crlf)?;
            if crlf != *b"\r\n" {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "missing chunk terminator"));
            }
        }
        Ok(got)
    }
}

struct ExactReader<R> {
    inner: R,
    remaining: u64,
}

impl<R: Read> Read for ExactReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let to_read = (buf.len() as u64).min(self.remaining) as usize;
        let got = self.inner.read(&mut buf[..to_read])?;
        if got == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "download cut short"));
        }
        self.remaining -= got as u64;
        Ok(got)
    }
}

enum Body<R> {
    Exact(ExactReader<R>),
    Chunked(ChunkedReader<R>),
    UntilEof(R),
}

impl<R: Read> Read for Body<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Body::Exact(r) => r.read(buf),
            Body::Chunked(r) => r.read(buf),
            Body::UntilEof(r) => r.read(buf),
        }
    }
}

fn open_tls(host: &str, port: u16, caller: &Caller, timeout: Duration) -> Result<Link, String> {
    let connect_to = timeout.min(Duration::from_secs(10));
    let mut addrs = (host, port).to_socket_addrs().map_err(|err| format!("cannot resolve {host}:{port}: {err}"))?;
    let mut last = format!("cannot connect to {host}:{port}");
    for addr in &mut addrs {
        let socket = match TcpStream::connect_timeout(&addr, connect_to) {
            Ok(s) => s,
            Err(err) => {
                last = format!("cannot connect to {host}:{port}: {err}");
                continue;
            }
        };
        let mut link = Link::open(socket, host, caller).map_err(|err| format!("TLS failed for {host}: {err}"))?;
        link.read_within = timeout;
        link.write_within = timeout;
        return Ok(link);
    }
    Err(last)
}

type WireStream = std::io::Chain<Cursor<Vec<u8>>, Link>;

fn read_head(mut wire: Link) -> Result<(Head, WireStream), String> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    let split = loop {
        let n = wire.read(&mut buf).map_err(|err| format!("registry read failed: {err}"))?;
        if n == 0 {
            return Err("registry closed connection before headers".into());
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if raw.len() > MAX_HEAD_BYTES {
            return Err("registry response headers too large".into());
        }
    };
    let head_str = std::str::from_utf8(&raw[..split]).map_err(|_| "registry headers are not UTF-8".to_string())?;
    let head = parse_head(head_str)?;
    let leftover = raw[split + 4..].to_vec();
    Ok((head, Cursor::new(leftover).chain(wire)))
}

fn make_body(head: &Head, reader: WireStream) -> Body<WireStream> {
    if head.chunked {
        Body::Chunked(ChunkedReader { inner: BufReader::new(reader), remaining: 0, done: false })
    } else if let Some(len) = head.length {
        Body::Exact(ExactReader { inner: reader, remaining: len })
    } else {
        Body::UntilEof(reader)
    }
}

fn send_get(
    url: &HttpsUrl,
    accept: Option<&str>,
    auth: Option<&str>,
    caller: &Caller,
    timeout: Duration,
) -> Result<(Head, WireStream), String> {
    let mut wire = open_tls(&url.host, url.port, caller, timeout)?;
    let mut req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: dot1os\r\nConnection: close\r\n",
        url.path,
        url.host_header()
    );
    if let Some(a) = accept {
        req.push_str(&format!("Accept: {a}\r\n"));
    }
    if let Some(h) = auth {
        req.push_str(&format!("Authorization: {h}\r\n"));
    }
    req.push_str("\r\n");
    wire.write_all(req.as_bytes()).map_err(|err| format!("registry write failed: {err}"))?;
    read_head(wire)
}

fn parse_bearer_challenge(header: &str) -> Option<(String, Option<String>, Option<String>)> {
    let rest = header.trim().strip_prefix("Bearer ").or_else(|| header.trim().strip_prefix("bearer "))?;
    let mut realm = None;
    let mut service = None;
    let mut scope = None;
    let mut s = rest;
    while !s.is_empty() {
        s = s.trim_start_matches([' ', ',']);
        let Some((k, after_eq)) = s.split_once('=') else { break };
        let key = k.trim().to_ascii_lowercase();
        let (val, next) = if let Some(quoted) = after_eq.strip_prefix('"') {
            let Some(end) = quoted.find('"') else { break };
            (&quoted[..end], &quoted[end + 1..])
        } else {
            let end = after_eq.find(',').unwrap_or(after_eq.len());
            (after_eq[..end].trim(), &after_eq[end..])
        };
        match key.as_str() {
            "realm" => realm = Some(val.to_string()),
            "service" => service = Some(val.to_string()),
            "scope" => scope = Some(val.to_string()),
            _ => {}
        }
        s = next;
    }
    realm.map(|r| (r, service, scope))
}

fn basic_header(user: &str, pass: &str) -> String {
    format!("Basic {}", encode_block(format!("{user}:{pass}").as_bytes()))
}

fn encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Deserialize)]
struct TokenBody {
    token: Option<String>,
    access_token: Option<String>,
}

#[derive(Deserialize)]
struct ManifestDoc {
    manifests: Option<Vec<IndexEntry>>,
    config: Option<Descriptor>,
    layers: Option<Vec<Descriptor>>,
}

#[derive(Deserialize)]
struct IndexEntry {
    digest: String,
    platform: Option<PlatformEntry>,
    annotations: Option<Annotations>,
}

#[derive(Deserialize)]
struct PlatformEntry {
    os: Option<String>,
    architecture: Option<String>,
    arch: Option<String>,
    variant: Option<String>,
}

#[derive(Deserialize)]
struct Annotations {
    #[serde(rename = "vnd.docker.reference.type")]
    ref_type: Option<String>,
}

#[derive(Deserialize)]
struct Descriptor {
    digest: String,
}

fn fetch_token(
    challenge: &str,
    creds: Option<(&str, &str)>,
    caller: &Caller,
    timeout: Duration,
) -> Result<String, String> {
    let Some((realm, service, scope)) = parse_bearer_challenge(challenge) else {
        return Err("unsupported registry authentication challenge".into());
    };
    let mut query = Vec::new();
    if let Some(svc) = service {
        query.push(format!("service={}", encode_query(&svc)));
    }
    if let Some(sc) = scope {
        query.push(format!("scope={}", encode_query(&sc)));
    }
    let full = if query.is_empty() {
        realm
    } else {
        let sep = if realm.contains('?') { '&' } else { '?' };
        format!("{realm}{sep}{}", query.join("&"))
    };
    let url = HttpsUrl::parse(&full)?;
    let auth = creds.map(|(u, p)| basic_header(u, p));
    let (head, reader) = send_get(&url, Some("application/json"), auth.as_deref(), caller, timeout)?;
    if head.status != 200 {
        return Err(format!("token endpoint returned HTTP {}", head.status));
    }
    let mut body = Vec::new();
    make_body(&head, reader)
        .take(64 * 1024)
        .read_to_end(&mut body)
        .map_err(|err| format!("token read failed: {err}"))?;
    let parsed: TokenBody = serde_json::from_slice(&body).map_err(|err| format!("invalid token JSON: {err}"))?;
    parsed.token.or(parsed.access_token).ok_or_else(|| "token response missing token".into())
}

fn fetch_with_auth(
    start: &HttpsUrl,
    accept: Option<&str>,
    creds: Option<(&str, &str)>,
    token: &mut Option<String>,
    caller: &Caller,
    timeout: Duration,
) -> Result<Body<WireStream>, String> {
    let mut url = start.clone();
    let mut auth = token.as_ref().map(|t| format!("Bearer {t}"));
    let mut auth_host = (start.host.clone(), start.port);
    let mut tried_auth = false;

    for _ in 0..=MAX_REDIRECTS {
        let send_auth =
            if (url.host.as_str(), url.port) == (auth_host.0.as_str(), auth_host.1) { auth.as_deref() } else { None };
        let (head, reader) = send_get(&url, accept, send_auth, caller, timeout)?;
        if matches!(head.status, 301 | 302 | 303 | 307 | 308) {
            let loc = head.location.ok_or_else(|| "redirect missing Location".to_string())?;
            url = if loc.starts_with('/') {
                HttpsUrl { host: url.host.clone(), port: url.port, path: loc }
            } else {
                HttpsUrl::parse(&loc)?
            };
            continue;
        }
        if head.status == 401 && !tried_auth {
            tried_auth = true;
            let challenge = head.www_auth.as_deref().unwrap_or("");
            if challenge.to_ascii_lowercase().starts_with("bearer ") {
                let got = fetch_token(challenge, creds, caller, timeout)?;
                auth = Some(format!("Bearer {got}"));
                *token = Some(got);
                auth_host = (url.host.clone(), url.port);
                continue;
            }
            if challenge.to_ascii_lowercase().starts_with("basic ")
                && let Some((u, p)) = creds
            {
                auth = Some(basic_header(u, p));
                auth_host = (url.host.clone(), url.port);
                continue;
            }
            return Err("registry denied access (HTTP 401)".into());
        }
        if head.status != 200 {
            return Err(format!("registry returned HTTP {}", head.status));
        }
        return Ok(make_body(&head, reader));
    }
    Err("too many registry redirects".into())
}

fn sha256_part(digest: &str) -> Result<String, String> {
    let hex = digest
        .strip_prefix("sha256:")
        .ok_or_else(|| format!("unsupported digest algorithm in {digest}"))?
        .to_ascii_lowercase();
    if !is_sha256_hex(&hex) {
        return Err(format!("invalid digest {digest}"));
    }
    Ok(hex)
}

fn select_manifest_digest(entries: &[IndexEntry], platform: Platform) -> Result<String, String> {
    for entry in entries {
        if entry.annotations.as_ref().and_then(|a| a.ref_type.as_deref()) == Some("attestation-manifest") {
            continue;
        }
        let Some(plat) = &entry.platform else { continue };
        let os = plat.os.as_deref().unwrap_or("");
        let arch = plat.arch.as_deref().or(plat.architecture.as_deref()).unwrap_or("");
        let variant = plat.variant.as_deref();
        if matches_platform(os, arch, variant, platform) {
            return sha256_part(&entry.digest);
        }
    }
    Err(format!("no image manifest for {}/{}", platform.os, platform.arch))
}

fn manifest_blobs(manifest: &ManifestDoc) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let cfg = manifest.config.as_ref().ok_or_else(|| "manifest missing config.digest".to_string())?;
    out.push(sha256_part(&cfg.digest)?);
    let layers = manifest.layers.as_ref().ok_or_else(|| "manifest missing layers".to_string())?;
    for layer in layers {
        out.push(sha256_part(&layer.digest)?);
    }
    Ok(out)
}

/// Returns `(config_digest, ordered_layer_digests)` for a verified stored image.
pub fn stored_image_parts(
    store: &dyn BlobStore,
    image: &ImageRef,
    platform: Platform,
) -> Result<(String, Vec<String>), String> {
    let root_bytes = store.read_blob(&image.digest, MAX_MANIFEST_BYTES)?;
    let root: ManifestDoc =
        serde_json::from_slice(&root_bytes).map_err(|err| format!("invalid manifest JSON: {err}"))?;
    let manifest = if let Some(entries) = &root.manifests {
        let child = select_manifest_digest(entries, platform)?;
        let child_bytes = store.read_blob(&child, MAX_MANIFEST_BYTES)?;
        serde_json::from_slice(&child_bytes).map_err(|err| format!("invalid child manifest JSON: {err}"))?
    } else {
        root
    };
    let blobs = manifest_blobs(&manifest)?;
    let (cfg, layers) = blobs.split_first().ok_or_else(|| "manifest missing config".to_string())?;
    for d in &blobs {
        store.verify_blob(d)?;
    }
    Ok((cfg.clone(), layers.to_vec()))
}

/// Checks that an image's root manifest (or index + child manifest), config, and all layers
/// exist in `store` and match their SHA-256 digests. Returns all live hex digests.
pub fn inspect_stored(store: &dyn BlobStore, image: &ImageRef, platform: Platform) -> Result<Vec<String>, String> {
    let root_bytes = store.read_blob(&image.digest, MAX_MANIFEST_BYTES)?;
    let root: ManifestDoc =
        serde_json::from_slice(&root_bytes).map_err(|err| format!("invalid manifest JSON: {err}"))?;
    let mut live = vec![image.digest.clone()];
    let manifest = if let Some(entries) = &root.manifests {
        let child = select_manifest_digest(entries, platform)?;
        let child_bytes = store.read_blob(&child, MAX_MANIFEST_BYTES)?;
        live.push(child);
        serde_json::from_slice(&child_bytes).map_err(|err| format!("invalid child manifest JSON: {err}"))?
    } else {
        root
    };
    for digest in manifest_blobs(&manifest)? {
        store.verify_blob(&digest)?;
        live.push(digest);
    }
    Ok(live)
}

/// Ensures an OCI image and all of its blobs for `platform` are verified in `store`.
pub fn fetch_image(
    store: &dyn BlobStore,
    authorities: &Authorities,
    image: &ImageRef,
    creds: Option<(&str, &str)>,
    platform: Platform,
    timeout: Duration,
) -> Result<Vec<String>, String> {
    if let Ok(live) = inspect_stored(store, image, platform) {
        return Ok(live);
    }
    let Source::Registry { host, port, repo } = &image.source else {
        store.verify_local(image)?;
        return Ok(vec![image.digest.clone()]);
    };
    let caller = Caller::new_public_registry(&Papers { authorities: authorities.clone(), own: None })
        .map_err(|err| format!("TLS setup failed: {err}"))?;
    let mut token = None;

    let ensure_manifest = |digest: &str, token: &mut Option<String>| -> Result<ManifestDoc, String> {
        if store.verify_blob(digest).is_err() {
            let url =
                HttpsUrl { host: host.clone(), port: *port, path: format!("/v2/{repo}/manifests/sha256:{digest}") };
            let mut body = fetch_with_auth(&url, Some(ACCEPT_MANIFEST), creds, token, &caller, timeout)?;
            store.put_blob(digest, &mut body, MAX_MANIFEST_BYTES as u64)?;
        }
        let bytes = store.read_blob(digest, MAX_MANIFEST_BYTES)?;
        serde_json::from_slice(&bytes).map_err(|err| format!("invalid manifest JSON: {err}"))
    };

    let root = ensure_manifest(&image.digest, &mut token)?;
    let mut live = vec![image.digest.clone()];
    let manifest = if let Some(entries) = &root.manifests {
        let child = select_manifest_digest(entries, platform)?;
        let child_json = ensure_manifest(&child, &mut token)?;
        live.push(child);
        child_json
    } else {
        root
    };

    for digest in manifest_blobs(&manifest)? {
        if store.verify_blob(&digest).is_err() {
            let url = HttpsUrl { host: host.clone(), port: *port, path: format!("/v2/{repo}/blobs/sha256:{digest}") };
            let mut body = fetch_with_auth(&url, None, creds, &mut token, &caller, timeout)?;
            store.put_blob(&digest, &mut body, MAX_BLOB_BYTES)?;
        }
        live.push(digest);
    }
    Ok(live)
}

#[cfg(test)]
pub(crate) mod test_server {
    use dot1os_tls::testing::Authority;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    pub type Handler = Arc<dyn Fn(&str, &str) -> Vec<u8> + Send + Sync>;

    pub fn spawn_https(authority: &Authority, handler: Handler) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_bg = Arc::clone(&seen);
        let paper = authority.paper(&["127.0.0.1"]);

        thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let paper = paper.clone();
                let h = Arc::clone(&handler);
                let seen_c = Arc::clone(&seen_bg);
                thread::spawn(move || {
                    let Ok(mut link) = paper.accept(conn) else { return };
                    let mut buf = [0u8; 4096];
                    let Ok(n) = link.read(&mut buf) else { return };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/").to_string();
                    seen_c.lock().unwrap().push(req.clone());
                    let resp = h(&path, &req);
                    let _ = link.write_all(&resp);
                    let _ = link.flush();
                });
            }
        });
        (port, seen)
    }

    pub fn http_resp(status: &str, ctype: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    pub fn chunked_resp(ctype: &str, chunks: &[&[u8]]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        )
        .into_bytes();
        for c in chunks {
            out.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
            out.extend_from_slice(c);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"0\r\n\r\n");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::{chunked_resp, http_resp, spawn_https};
    use super::*;
    use crate::store::{FolderStore, sha256_hex};
    use dot1os_tls::testing::Authority;
    use std::fs;
    use std::sync::Arc;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dot1os-reg-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_ca(dir: &std::path::Path, authority: &Authority) -> Authorities {
        let ca = dir.join("ca.pem");
        fs::write(&ca, authority.pem()).unwrap();
        Authorities::File(ca)
    }

    #[test]
    fn fetches_two_arch_index_with_bearer_auth_and_chunked_body() {
        let dir = tmp_dir("ok");
        let ca = Authority::new("test-ca");
        let auth = write_ca(&dir, &ca);
        let cfg = br#"{"architecture":"amd64","os":"linux"}"#.to_vec();
        let cfg_d = sha256_hex(&cfg);
        let l64 = b"hello-amd64-layer".to_vec();
        let l64_d = sha256_hex(&l64);
        let larm = b"hello-arm-layer".to_vec();
        let larm_d = sha256_hex(&larm);
        let m64 = format!(
            r#"{{"schemaVersion":2,"config":{{"digest":"sha256:{cfg_d}"}},"layers":[{{"digest":"sha256:{l64_d}"}}]}}"#
        )
        .into_bytes();
        let m64_d = sha256_hex(&m64);
        let marm = format!(
            r#"{{"schemaVersion":2,"config":{{"digest":"sha256:{cfg_d}"}},"layers":[{{"digest":"sha256:{larm_d}"}}]}}"#
        )
        .into_bytes();
        let marm_d = sha256_hex(&marm);
        let idx_bytes = format!(
            r#"{{"schemaVersion":2,"manifests":[{{"digest":"sha256:{m64_d}","platform":{{"os":"linux","architecture":"amd64"}}}},{{"digest":"sha256:{marm_d}","platform":{{"os":"linux","architecture":"arm","variant":"v7"}}}}]}}"#
        )
        .into_bytes();
        let idx_d = sha256_hex(&idx_bytes);

        // Second server acting as blob CDN to verify Authorization is stripped on cross-host redirect.
        let l64_cdn = l64.clone();
        let (cdn_port, cdn_seen) =
            spawn_https(&ca, Arc::new(move |_, _| http_resp("200 OK", "application/octet-stream", &l64_cdn)));

        let idx_b = idx_bytes.clone();
        let m64_b = m64.clone();
        let cfg_b = cfg.clone();
        let m64_d_c = m64_d.clone();
        let cfg_d_c = cfg_d.clone();
        let l64_d_c = l64_d.clone();
        let port_cell = Arc::new(std::sync::Mutex::new(0u16));
        let port_r = Arc::clone(&port_cell);
        let idx_d_c = idx_d.clone();
        let (port, _) = spawn_https(
            &ca,
            Arc::new(move |path, req| {
                if path.starts_with("/token") {
                    return http_resp("200 OK", "application/json", br#"{"token":"secret-tok"}"#);
                }
                if !req.contains("Authorization: Bearer secret-tok") {
                    let p = *port_r.lock().unwrap();
                    return format!(
                        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer realm=\"https://127.0.0.1:{p}/token\",service=\"reg\",scope=\"repository:org/app:pull\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ).into_bytes();
                }
                if path.ends_with(&idx_d_c) {
                    return chunked_resp("application/vnd.oci.image.index.v1+json", &[&idx_b[..20], &idx_b[20..]]);
                }
                if path.ends_with(&m64_d_c) {
                    return http_resp("200 OK", "application/vnd.oci.image.manifest.v1+json", &m64_b);
                }
                if path.ends_with(&cfg_d_c) {
                    return http_resp("200 OK", "application/octet-stream", &cfg_b);
                }
                if path.ends_with(&l64_d_c) {
                    return format!(
                        "HTTP/1.1 302 Found\r\nLocation: https://127.0.0.1:{cdn_port}/blob\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ).into_bytes();
                }
                http_resp("404 Not Found", "text/plain", b"not found")
            }),
        );
        *port_cell.lock().unwrap() = port;

        let store = FolderStore::new(dir.join("blobs"));
        let image = ImageRef::parse(&format!("docker://127.0.0.1:{port}/org/app:1.0@sha256:{idx_d}")).unwrap();
        let live = fetch_image(
            &store,
            &auth,
            &image,
            None,
            Platform { os: "linux", arch: "amd64", variant: None },
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(live.len(), 4);
        assert!(store.verify_blob(&l64_d).is_ok());
        assert!(!cdn_seen.lock().unwrap()[0].contains("Authorization"));

        // Verify arm/v7 selection from the same index.
        let store_arm = FolderStore::new(dir.join("blobs-arm"));
        let m_arm_d_c = marm_d.clone();
        let m_arm_b = marm.clone();
        let l_arm_d_c = larm_d.clone();
        let l_arm_b = larm.clone();
        let idx_b2 = idx_bytes;
        let idx_d2 = idx_d;
        let cfg_b2 = cfg;
        let cfg_d2 = cfg_d;
        let (p_arm, _) = spawn_https(
            &ca,
            Arc::new(move |path, _| {
                if path.ends_with(&idx_d2) {
                    http_resp("200 OK", "application/vnd.oci.image.index.v1+json", &idx_b2)
                } else if path.ends_with(&m_arm_d_c) {
                    http_resp("200 OK", "application/vnd.oci.image.manifest.v1+json", &m_arm_b)
                } else if path.ends_with(&cfg_d2) {
                    http_resp("200 OK", "application/octet-stream", &cfg_b2)
                } else if path.ends_with(&l_arm_d_c) {
                    http_resp("200 OK", "application/octet-stream", &l_arm_b)
                } else {
                    http_resp("404 Not Found", "text/plain", b"not found")
                }
            }),
        );
        let img_arm = ImageRef::parse(&format!(
            "docker://127.0.0.1:{p_arm}/org/app:1.0@sha256:{}",
            sha256_hex(&idx_bytes_for_arm(&m64_d, &marm_d))
        ))
        .unwrap();
        let live_arm = fetch_image(
            &store_arm,
            &auth,
            &img_arm,
            None,
            Platform { os: "linux", arch: "arm", variant: Some("v7") },
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(live_arm.contains(&marm_d) && live_arm.contains(&larm_d));
        let _ = fs::remove_dir_all(&dir);
    }

    fn idx_bytes_for_arm(m64_d: &str, marm_d: &str) -> Vec<u8> {
        format!(
            r#"{{"schemaVersion":2,"manifests":[{{"digest":"sha256:{m64_d}","platform":{{"os":"linux","architecture":"amd64"}}}},{{"digest":"sha256:{marm_d}","platform":{{"os":"linux","architecture":"arm","variant":"v7"}}}}]}}"#
        )
        .into_bytes()
    }

    #[test]
    fn refuses_bad_digest_cutoff_and_stall() {
        let dir = tmp_dir("faults");
        let ca = Authority::new("test-ca");
        let auth = write_ca(&dir, &ca);
        let cfg = b"{}".to_vec();
        let cfg_d = sha256_hex(&cfg);
        let good_layer = b"expected".to_vec();
        let good_layer_d = sha256_hex(&good_layer);
        let manifest = format!(
            r#"{{"schemaVersion":2,"config":{{"digest":"sha256:{cfg_d}"}},"layers":[{{"digest":"sha256:{good_layer_d}"}}]}}"#
        )
        .into_bytes();
        let manifest_d = sha256_hex(&manifest);

        // Bad digest layer.
        let m1 = manifest.clone();
        let c1 = cfg.clone();
        let l1_d = good_layer_d.clone();
        let (p_bad, _) = spawn_https(
            &ca,
            Arc::new(move |path, _| {
                if path.ends_with(&l1_d) {
                    http_resp("200 OK", "application/octet-stream", b"tampered")
                } else if path.contains("/blobs/") {
                    http_resp("200 OK", "application/octet-stream", &c1)
                } else {
                    http_resp("200 OK", "application/vnd.oci.image.manifest.v1+json", &m1)
                }
            }),
        );
        let store = FolderStore::new(dir.join("bad"));
        let img = ImageRef::parse(&format!("docker://127.0.0.1:{p_bad}/org/app@sha256:{manifest_d}")).unwrap();
        assert!(
            fetch_image(&store, &auth, &img, None, Platform::current(), Duration::from_secs(3))
                .unwrap_err()
                .contains("digest mismatch")
        );
        assert!(!dir.join("bad").join(&good_layer_d).exists());

        // Cut short mid-stream.
        let m2 = manifest.clone();
        let c2 = cfg.clone();
        let l2_d = good_layer_d.clone();
        let (p_cut, _) = spawn_https(
            &ca,
            Arc::new(move |path, _| {
                if path.ends_with(&l2_d) {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\nConnection: close\r\n\r\nshort".to_vec()
                } else if path.contains("/blobs/") {
                    http_resp("200 OK", "application/octet-stream", &c2)
                } else {
                    http_resp("200 OK", "application/vnd.oci.image.manifest.v1+json", &m2)
                }
            }),
        );
        let store2 = FolderStore::new(dir.join("cut"));
        let img2 = ImageRef::parse(&format!("docker://127.0.0.1:{p_cut}/org/app@sha256:{manifest_d}")).unwrap();
        let cut_err =
            fetch_image(&store2, &auth, &img2, None, Platform::current(), Duration::from_secs(3)).unwrap_err();
        assert!(
            cut_err.contains("cut short") || cut_err.contains("unexpected EOF"),
            "unexpected cut error: {cut_err:?}"
        );
        assert!(!dir.join("cut").join(&good_layer_d).exists());

        // Stalled server hits timeout.
        let (p_stall, _) = spawn_https(
            &ca,
            Arc::new(|_, _| {
                std::thread::sleep(Duration::from_secs(2));
                http_resp("200 OK", "application/json", b"{}")
            }),
        );
        let store3 = FolderStore::new(dir.join("stall"));
        let img3 = ImageRef::parse(&format!("docker://127.0.0.1:{p_stall}/org/app@sha256:{manifest_d}")).unwrap();
        assert!(fetch_image(&store3, &auth, &img3, None, Platform::current(), Duration::from_millis(250)).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "hits public ghcr.io; run manually with --ignored"]
    fn fetches_real_cpecontainers_portal_from_ghcr() {
        let dir = tmp_dir("ghcr-live");
        let store = FolderStore::new(dir.join("blobs"));
        let image = ImageRef::parse(
            "docker://ghcr.io/cpecontainers/app-sample-portal:0.4.1@sha256:459e58e69ffd64e90871fdb0246521873d41fa0c18065e81b44ee93b33bd999a",
        )
        .unwrap();
        let live =
            fetch_image(&store, &Authorities::Public, &image, None, Platform::current(), DEFAULT_TIMEOUT).unwrap();
        assert_eq!(live.len(), 4, "expected index, manifest, config and layer: {live:?}");
        for d in &live {
            assert!(store.verify_blob(d).is_ok(), "blob failed verification: {d}");
        }
        let unpack_dir = dir.join("rootfs");
        crate::unpack::unpack_layer_file(&store.blob_path(&live[3]).unwrap(), &unpack_dir, 16 * 1024 * 1024).unwrap();
        let entries: Vec<_> = fs::read_dir(&unpack_dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(!entries.is_empty(), "unpacked rootfs is empty");
        eprintln!("fetched and unpacked live cpecontainers/app-sample-portal:0.4.1 blobs={live:?} root={entries:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}

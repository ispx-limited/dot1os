//! Image reference parsing and content-addressed blob storage.

use dot1os_sdk::random;
use openssl::hash::{Hasher, MessageDigest, hash};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

/// Where an image reference is resolved from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Local,
    Registry { host: String, port: u16, repo: String },
}

/// A parsed image reference requiring a pinned SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    pub name: String,
    pub digest: String,
    pub source: Source,
}

pub fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn has_parent_dir(path: &str) -> bool {
    Path::new(path).components().any(|c| matches!(c, Component::ParentDir))
}

fn split_host_port(authority: &str) -> Result<(String, u16), String> {
    if authority.is_empty() || authority.contains('@') {
        return Err("invalid registry host".into());
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err("invalid IPv6 registry host".into());
        };
        if host.is_empty() {
            return Err("empty registry host".into());
        }
        let port = match after {
            "" => 443,
            s => s.strip_prefix(':').and_then(|p| p.parse().ok()).ok_or_else(|| "invalid registry port".to_string())?,
        };
        return Ok((host.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port_str)) => {
            if host.is_empty() {
                return Err("empty registry host".into());
            }
            let port = port_str.parse::<u16>().map_err(|_| "invalid registry port".to_string())?;
            Ok((host.to_string(), port))
        }
        None => Ok((authority.to_string(), 443)),
    }
}

fn parse_registry(raw: &str, name: &str, digest: String) -> Result<ImageRef, String> {
    let Some((authority, rest)) = raw.split_once('/') else {
        return Err("registry reference must include a repository path".into());
    };
    if rest.is_empty() || rest.contains('?') || rest.contains('#') {
        return Err("invalid registry repository path".into());
    }
    let (mut host, port) = split_host_port(authority)?;
    let repo_with_tag = rest.trim_start_matches('/');
    let repo = match repo_with_tag.rsplit_once('/') {
        Some((prefix, last)) => {
            let clean_last = last.split(':').next().unwrap_or(last);
            format!("{prefix}/{clean_last}")
        }
        None => repo_with_tag.split(':').next().unwrap_or(repo_with_tag).to_string(),
    };
    if repo.is_empty() || has_parent_dir(&repo) {
        return Err("invalid registry repository path".into());
    }
    let repo = if host.eq_ignore_ascii_case("docker.io") {
        host = "registry-1.docker.io".into();
        if repo.contains('/') { repo } else { format!("library/{repo}") }
    } else {
        host = host.to_ascii_lowercase();
        repo
    };
    Ok(ImageRef { name: name.to_string(), digest, source: Source::Registry { host, port, repo } })
}

impl ImageRef {
    /// Parses a local (`file://...` or bare name) or registry (`docker://...`, `oci://...`,
    /// `https://...`, or `host/repo`) reference pinned by `@sha256:<64 hex>`.
    /// Tags alone and plain `http://` registry URLs are refused (decision 0039).
    pub fn parse(url: &str) -> Result<ImageRef, String> {
        let trimmed = url.trim();
        let (scheme, rest) = match trimmed.split_once("://") {
            Some((s, r)) => (Some(s.to_ascii_lowercase()), r),
            None => (None, trimmed),
        };
        if scheme.as_deref() == Some("http") {
            return Err("registry images must use HTTPS".into());
        }
        let Some((name, digest_raw)) = rest.rsplit_once("@sha256:") else {
            return Err("image reference must include @sha256:<digest>; tags alone are refused".into());
        };
        let digest = digest_raw.to_ascii_lowercase();
        if !is_sha256_hex(&digest) {
            return Err("image digest must be 64 hexadecimal SHA-256 characters".into());
        }
        if name.is_empty() {
            return Err("image reference is missing a name before @sha256:".into());
        }
        if has_parent_dir(name) {
            return Err("image name must not contain parent path segments".into());
        }
        match scheme.as_deref() {
            Some("file") => {
                Ok(ImageRef { name: name.trim_start_matches('/').to_string(), digest, source: Source::Local })
            }
            Some("docker") | Some("oci") | Some("https") => parse_registry(name, name, digest),
            Some(other) => Err(format!("unsupported image scheme {other}")),
            None => {
                let looks_registry = name.split_once('/').is_some_and(|(first, _)| {
                    first.contains('.') || first.contains(':') || first.eq_ignore_ascii_case("localhost")
                });
                if looks_registry {
                    parse_registry(name, name, digest)
                } else {
                    Ok(ImageRef { name: name.trim_start_matches('/').to_string(), digest, source: Source::Local })
                }
            }
        }
    }

    /// Short display name for a deployment or execution unit.
    pub fn short_name(&self) -> String {
        let base = self.name.rsplit('/').next().unwrap_or(&self.name);
        base.split(':').next().unwrap_or(base).chars().take(64).collect()
    }

    /// Version label derived from a tag if present, otherwise the first 12 hex digits of the digest.
    pub fn default_version(&self) -> String {
        let base = self.name.rsplit('/').next().unwrap_or(&self.name);
        match base.split_once(':') {
            Some((_, tag)) if !tag.is_empty() => tag.chars().take(32).collect(),
            _ => self.digest.chars().take(12).collect(),
        }
    }
}

/// Content-addressed store for app manifests, configs, and layers.
/// Designed so UBI storage can implement the same interface later.
pub trait BlobStore: Send + Sync {
    fn verify_blob(&self, digest: &str) -> Result<u64, String>;
    fn read_blob(&self, digest: &str, max_bytes: usize) -> Result<Vec<u8>, String>;
    fn put_blob(&self, digest: &str, reader: &mut dyn Read, max_bytes: u64) -> Result<u64, String>;
    fn list_blobs(&self) -> io::Result<Vec<String>>;
    fn remove_blob(&self, digest: &str) -> io::Result<()>;
    fn clean_temps(&self) -> io::Result<()>;
    fn verify_local(&self, image: &ImageRef) -> Result<u64, String>;
}

/// Local directory store rooted at `DOT1OS_APPS`.
pub struct FolderStore {
    root: PathBuf,
}

impl FolderStore {
    pub fn new(root: PathBuf) -> FolderStore {
        FolderStore { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn blob_path(&self, digest: &str) -> Result<PathBuf, String> {
        let d = digest.to_ascii_lowercase();
        if !is_sha256_hex(&d) {
            return Err("invalid SHA-256 digest".into());
        }
        Ok(self.root.join(d))
    }

    fn candidate_local(&self, image: &ImageRef) -> Result<PathBuf, String> {
        let root = fs::canonicalize(&self.root)
            .map_err(|err| format!("apps folder {} is not readable: {err}", self.root.display()))?;
        let by_digest = root.join(&image.digest);
        let by_sha = root.join(format!("sha256-{}", image.digest));
        let by_name = root.join(&image.name);
        let chosen = [by_digest, by_sha, by_name].into_iter().find(|path| path.is_file()).ok_or_else(|| {
            format!("image {}@sha256:{} was not found in {}", image.name, image.digest, self.root.display())
        })?;
        let real = fs::canonicalize(&chosen).map_err(|err| format!("cannot open image: {err}"))?;
        if !real.starts_with(&root) {
            return Err("image path escapes the apps folder".into());
        }
        Ok(real)
    }
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn verify_file(path: &Path, expected: &str) -> Result<u64, String> {
    let mut file = File::open(path).map_err(|err| format!("cannot open {}: {err}", path.display()))?;
    let mut hasher = Hasher::new(MessageDigest::sha256()).map_err(|err| format!("sha256 failed: {err}"))?;
    let mut buf = [0u8; 16 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|err| format!("cannot read image: {err}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]).map_err(|err| format!("sha256 failed: {err}"))?;
        total += n as u64;
    }
    let got = hex_of(&hasher.finish().map_err(|err| format!("sha256 failed: {err}"))?);
    if got != expected {
        return Err(format!("image digest mismatch: expected {expected}, got {got}"));
    }
    Ok(total)
}

impl BlobStore for FolderStore {
    fn verify_blob(&self, digest: &str) -> Result<u64, String> {
        let expected = digest.to_ascii_lowercase();
        let path = self.blob_path(&expected)?;
        if !path.is_file() {
            return Err(format!("blob {expected} not found"));
        }
        verify_file(&path, &expected)
    }

    fn read_blob(&self, digest: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let expected = digest.to_ascii_lowercase();
        let path = self.blob_path(&expected)?;
        let file = File::open(&path).map_err(|err| format!("blob {expected} not readable: {err}"))?;
        let mut out = Vec::new();
        file.take((max_bytes as u64).saturating_add(1))
            .read_to_end(&mut out)
            .map_err(|err| format!("cannot read blob {expected}: {err}"))?;
        if out.len() > max_bytes {
            return Err(format!("blob {expected} exceeds {max_bytes} bytes"));
        }
        let got = sha256_hex(&out);
        if got != expected {
            return Err(format!("blob digest mismatch: expected {expected}, got {got}"));
        }
        Ok(out)
    }

    fn put_blob(&self, digest: &str, reader: &mut dyn Read, max_bytes: u64) -> Result<u64, String> {
        let expected = digest.to_ascii_lowercase();
        let dest = self.blob_path(&expected)?;
        fs::create_dir_all(&self.root).map_err(|err| format!("cannot create apps folder: {err}"))?;
        let tmp = self.root.join(format!(".tmp-{expected}-{:08x}", random().unwrap_or(0)));
        let res = (|| -> Result<u64, String> {
            let mut file = File::create(&tmp).map_err(|err| format!("cannot create temp blob: {err}"))?;
            let mut hasher = Hasher::new(MessageDigest::sha256()).map_err(|err| format!("sha256 failed: {err}"))?;
            let mut buf = [0u8; 16 * 1024];
            let mut total = 0u64;
            loop {
                let n = reader.read(&mut buf).map_err(|err| format!("download failed: {err}"))?;
                if n == 0 {
                    break;
                }
                total = total.saturating_add(n as u64);
                if total > max_bytes {
                    return Err(format!("blob {expected} exceeds {max_bytes} bytes"));
                }
                hasher.update(&buf[..n]).map_err(|err| format!("sha256 failed: {err}"))?;
                file.write_all(&buf[..n]).map_err(|err| format!("cannot write temp blob: {err}"))?;
            }
            file.sync_all().map_err(|err| format!("cannot sync temp blob: {err}"))?;
            drop(file);
            let got = hex_of(&hasher.finish().map_err(|err| format!("sha256 failed: {err}"))?);
            if got != expected {
                return Err(format!("image digest mismatch: expected {expected}, got {got}"));
            }
            fs::rename(&tmp, &dest).map_err(|err| format!("cannot commit blob: {err}"))?;
            Ok(total)
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }

    fn list_blobs(&self) -> io::Result<Vec<String>> {
        let entries = match fs::read_dir(&self.root) {
            Ok(e) => e,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            if let Ok(ft) = entry.file_type()
                && ft.is_file()
                && let Some(name) = entry.file_name().to_str()
                && is_sha256_hex(name)
                && name == name.to_ascii_lowercase()
            {
                out.push(name.to_string());
            }
        }
        Ok(out)
    }

    fn remove_blob(&self, digest: &str) -> io::Result<()> {
        let Ok(path) = self.blob_path(digest) else { return Ok(()) };
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }

    fn clean_temps(&self) -> io::Result<()> {
        let entries = match fs::read_dir(&self.root) {
            Ok(e) => e,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && name.starts_with(".tmp-")
            {
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(())
    }

    fn verify_local(&self, image: &ImageRef) -> Result<u64, String> {
        let path = self.candidate_local(image)?;
        verify_file(&path, &image.digest)
    }
}

/// Computes lowercase hex SHA-256 of bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let sum = hash(MessageDigest::sha256(), bytes).expect("sha256");
    hex_of(&sum)
}

#[cfg(test)]
pub struct MemoryStore {
    files: std::collections::BTreeMap<String, Vec<u8>>,
}

#[cfg(test)]
impl MemoryStore {
    pub fn with(entries: &[(&str, &[u8])]) -> MemoryStore {
        MemoryStore { files: entries.iter().map(|(k, v)| (k.to_string(), v.to_vec())).collect() }
    }

    pub fn verify_local(&self, image: &ImageRef) -> Result<u64, String> {
        let bytes = self
            .files
            .get(&image.digest)
            .or_else(|| self.files.get(&image.name))
            .ok_or_else(|| format!("image {}@sha256:{} was not found", image.name, image.digest))?;
        let got = sha256_hex(bytes);
        if got != image.digest {
            return Err(format!("image digest mismatch: expected {}, got {got}", image.digest));
        }
        Ok(bytes.len() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_tag_only_http_and_bad_digests() {
        let good = sha256_hex(b"hello");
        assert!(ImageRef::parse("portal:1.0").is_err());
        assert!(ImageRef::parse("portal@sha256:not-hex").is_err());
        assert!(ImageRef::parse(&format!("http://ghcr.io/a/b@sha256:{good}")).is_err());
        assert!(ImageRef::parse(&format!("../escape@sha256:{good}")).is_err());

        let local = ImageRef::parse(&format!("file://portal:1.2@sha256:{good}")).unwrap();
        assert_eq!(local.source, Source::Local);
        assert_eq!(local.short_name(), "portal");
        assert_eq!(local.default_version(), "1.2");

        let ghcr =
            ImageRef::parse(&format!("docker://ghcr.io/cpecontainers/app-sample-portal:0.4.1@sha256:{good}")).unwrap();
        assert_eq!(
            ghcr.source,
            Source::Registry { host: "ghcr.io".into(), port: 443, repo: "cpecontainers/app-sample-portal".into() }
        );
        assert_eq!(ghcr.short_name(), "app-sample-portal");
        assert_eq!(ghcr.default_version(), "0.4.1");

        let bare = ImageRef::parse(&format!("127.0.0.1:5000/org/app:2.0@sha256:{good}")).unwrap();
        assert_eq!(bare.source, Source::Registry { host: "127.0.0.1".into(), port: 5000, repo: "org/app".into() });

        let oci = ImageRef::parse(&format!("oci://docker.io/alpine:3.20@sha256:{good}")).unwrap();
        assert_eq!(
            oci.source,
            Source::Registry { host: "registry-1.docker.io".into(), port: 443, repo: "library/alpine".into() }
        );
    }

    #[test]
    fn folder_store_streams_verifies_and_discards_bad_blobs() {
        let dir = std::env::temp_dir().join(format!("dot1os-apps-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = FolderStore::new(dir.clone());
        let data = b"app-bundle";
        let digest = sha256_hex(data);
        assert_eq!(store.put_blob(&digest, &mut &data[..], 1024).unwrap(), data.len() as u64);
        assert_eq!(store.verify_blob(&digest).unwrap(), data.len() as u64);
        assert_eq!(store.read_blob(&digest, 1024).unwrap(), data);
        assert_eq!(store.list_blobs().unwrap(), vec![digest.clone()]);

        let wrong = "0".repeat(64);
        assert!(store.put_blob(&wrong, &mut &b"tampered"[..], 1024).unwrap_err().contains("digest mismatch"));
        assert!(!dir.join(&wrong).exists());
        assert_eq!(store.list_blobs().unwrap(), vec![digest.clone()]);

        store.remove_blob(&digest).unwrap();
        assert!(store.list_blobs().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}

//! Image reference parsing and local-folder digest verification.

use openssl::hash::{MessageDigest, hash};
use std::path::{Component, Path, PathBuf};

/// A parsed image reference requiring a pinned SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    pub name: String,
    pub digest: String,
}

impl ImageRef {
    /// Parses `name@sha256:<64 hex>` (with optional `file://` prefix).
    /// Tags alone are refused (decision 0039).
    pub fn parse(url: &str) -> Result<ImageRef, String> {
        let trimmed = url.trim();
        let raw = trimmed.strip_prefix("file://").unwrap_or(trimmed);
        let Some((name, rest)) = raw.rsplit_once("@sha256:") else {
            return Err("image reference must include @sha256:<digest>; tags alone are refused".into());
        };
        let digest = rest.to_ascii_lowercase();
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("image digest must be 64 hexadecimal SHA-256 characters".into());
        }
        let name = name.trim_start_matches('/').to_string();
        if name.is_empty() {
            return Err("image reference is missing a name before @sha256:".into());
        }
        if Path::new(&name).components().any(|c| matches!(c, Component::ParentDir)) {
            return Err("image name must not contain parent path segments".into());
        }
        Ok(ImageRef { name, digest })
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

/// Verifies an image artifact exists and matches its SHA-256 digest.
pub trait Store: Send + Sync {
    fn verify(&self, image: &ImageRef) -> Result<u64, String>;
}

/// Local directory store rooted at `DOT1OS_APPS`.
pub struct FolderStore {
    root: PathBuf,
}

impl FolderStore {
    pub fn new(root: PathBuf) -> FolderStore {
        FolderStore { root }
    }

    fn candidate(&self, image: &ImageRef) -> Result<PathBuf, String> {
        let root = std::fs::canonicalize(&self.root)
            .map_err(|err| format!("apps folder {} is not readable: {err}", self.root.display()))?;
        let by_digest = root.join(&image.digest);
        let by_sha = root.join(format!("sha256-{}", image.digest));
        let by_name = root.join(&image.name);
        let chosen = [by_digest, by_sha, by_name].into_iter().find(|path| path.is_file()).ok_or_else(|| {
            format!("image {}@sha256:{} was not found in {}", image.name, image.digest, self.root.display())
        })?;
        let real = std::fs::canonicalize(&chosen).map_err(|err| format!("cannot open image: {err}"))?;
        if !real.starts_with(&root) {
            return Err("image path escapes the apps folder".into());
        }
        Ok(real)
    }
}

impl Store for FolderStore {
    fn verify(&self, image: &ImageRef) -> Result<u64, String> {
        let path = self.candidate(image)?;
        let bytes = std::fs::read(&path).map_err(|err| format!("cannot read image: {err}"))?;
        let sum = hash(MessageDigest::sha256(), &bytes).map_err(|err| format!("sha256 failed: {err}"))?;
        let got: String = sum.iter().map(|b| format!("{b:02x}")).collect();
        if got != image.digest {
            return Err(format!("image digest mismatch: expected {}, got {got}", image.digest));
        }
        Ok(bytes.len() as u64)
    }
}

/// Computes lowercase hex SHA-256 of bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let sum = hash(MessageDigest::sha256(), bytes).expect("sha256");
    sum.iter().map(|b| format!("{b:02x}")).collect()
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
}

#[cfg(test)]
impl Store for MemoryStore {
    fn verify(&self, image: &ImageRef) -> Result<u64, String> {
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
    fn refuses_tag_only_and_bad_digests() {
        assert!(ImageRef::parse("portal:1.0").is_err());
        assert!(ImageRef::parse("portal@sha256:not-hex").is_err());
        assert!(
            ImageRef::parse("../escape@sha256:0000000000000000000000000000000000000000000000000000000000000000")
                .is_err()
        );
        let good = sha256_hex(b"hello");
        let parsed = ImageRef::parse(&format!("file://portal:1.2@sha256:{good}")).unwrap();
        assert_eq!(parsed.short_name(), "portal");
        assert_eq!(parsed.default_version(), "1.2");
        assert_eq!(parsed.digest, good);
    }

    #[test]
    fn verifies_digest_in_folder_store() {
        let dir = std::env::temp_dir().join(format!("dot1os-apps-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let data = b"app-bundle";
        let digest = sha256_hex(data);
        std::fs::write(dir.join(&digest), data).unwrap();
        let store = FolderStore::new(dir.clone());
        let image = ImageRef::parse(&format!("portal@sha256:{digest}")).unwrap();
        assert_eq!(store.verify(&image).unwrap(), data.len() as u64);

        let wrong = "0".repeat(64);
        std::fs::write(dir.join("bad.tar"), b"tampered").unwrap();
        let bad = ImageRef::parse(&format!("bad.tar@sha256:{wrong}")).unwrap();
        assert!(store.verify(&bad).unwrap_err().contains("digest mismatch"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

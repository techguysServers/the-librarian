use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

pub fn hash_file(path: &Path) -> Result<String> {
    let bytes =
        fs::read(path).with_context(|| format!("Failed to read file {}", path.display()))?;
    Ok(hash_bytes(&bytes))
}

/// Hash a set of `(relative path, content)` entries. `hash_dir` uses the same scheme, so a
/// rendered (in-memory) skill hashes identically to the same files on disk.
pub fn hash_entries<'a, I>(entries: I) -> String
where
    I: IntoIterator<Item = (&'a str, &'a [u8])>,
{
    let mut sorted: Vec<(&str, &[u8])> = entries.into_iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let mut hasher = Sha256::new();
    for (rel, bytes) in sorted {
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update(bytes);
        hasher.update([0u8]);
    }
    hex::encode(hasher.finalize())
}

/// Hash a file or a directory, whichever is at `path`.
pub fn hash_path(path: &Path) -> Result<String> {
    if fs::symlink_metadata(path)?.is_dir() {
        hash_dir(path)
    } else {
        hash_file(path)
    }
}

pub fn hash_dir(root: &Path) -> Result<String> {
    let mut files = Vec::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry.with_context(|| format!("Failed to walk {}", root.display()))?;
        let path = entry.path();
        if path == root {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .with_context(|| format!("Failed to strip prefix for {}", path.display()))?;
        if should_ignore_rel(rel) {
            continue;
        }
        if entry.file_type().is_file() {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            files.push((rel_str, path.to_path_buf()));
        }
    }
    let mut contents = Vec::with_capacity(files.len());
    for (rel_str, full_path) in files {
        let bytes = fs::read(&full_path)
            .with_context(|| format!("Failed to read {}", full_path.display()))?;
        contents.push((rel_str, bytes));
    }
    Ok(hash_entries(
        contents.iter().map(|(r, b)| (r.as_str(), b.as_slice())),
    ))
}

pub fn should_ignore_rel(rel: &Path) -> bool {
    rel.components().any(|c| {
        let name = c.as_os_str().to_string_lossy();
        name == ".git" || name == ".DS_Store"
    })
}

pub fn short_hash(hash: &str) -> &str {
    &hash[..hash.len().min(7)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn dir_hash_is_deterministic_and_ignores_ds_store() {
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();

        fs::write(a.path().join("SKILL.md"), "hello").unwrap();
        fs::create_dir_all(a.path().join("sub")).unwrap();
        fs::write(a.path().join("sub/ref.md"), "world").unwrap();
        fs::write(a.path().join(".DS_Store"), "junk").unwrap();

        fs::write(b.path().join("SKILL.md"), "hello").unwrap();
        fs::create_dir_all(b.path().join("sub")).unwrap();
        fs::write(b.path().join("sub/ref.md"), "world").unwrap();

        assert_eq!(hash_dir(a.path()).unwrap(), hash_dir(b.path()).unwrap());
    }
}

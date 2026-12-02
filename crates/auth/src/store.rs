//! On-disk token store: `<data_dir>/auth.json` with 0600 permissions on Unix.
//!
//! Rules (hard gates, not nice-to-haves):
//! - File is created with 0600; an existing store with looser permissions is
//!   refused rather than silently used.
//! - Writes are atomic (write temp file in the same dir, then rename) so a
//!   crash mid-write cannot leave a truncated store.
//! - The store is never written anywhere but the whycodes data directory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AuthError, Result};
use crate::token::ProviderAuth;

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    providers: BTreeMap<String, ProviderAuth>,
}

/// OAuth token store rooted at the whycodes data directory.
pub struct TokenStore {
    path: PathBuf,
}

impl TokenStore {
    /// Store at `<data_dir>/auth.json`.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join("auth.json"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read_file(&self) -> Result<StoreFile> {
        match std::fs::read_to_string(&self.path) {
            Ok(content) => {
                self.check_permissions()?;
                Ok(serde_json::from_str(&content)?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(StoreFile::default()),
            Err(e) => Err(AuthError::Io(e)),
        }
    }

    fn write_file(&self, file: &StoreFile) -> Result<()> {
        let parent = self.path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent)?;
        let content = serde_json::to_string_pretty(file)?;
        write_private(&self.path, content.as_bytes())?;
        Ok(())
    }

    /// Hold the store for one read-modify-write. Other processes (a second
    /// session refreshing its token) wait, so no update is lost.
    fn lock(&self) -> Result<std::fs::File> {
        let parent = self.path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent)?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path.with_extension("json.lock"))?;
        file.lock()?;
        Ok(file)
    }

    /// Refuse to use a store that other users can read.
    fn check_permissions(&self) -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&self.path)?.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                return Err(AuthError::InsecureStorePermissions(format!(
                    "{} (mode {:o})",
                    self.path.display(),
                    mode
                )));
            }
        }
        Ok(())
    }

    /// Get the stored auth for a provider, if any.
    pub fn get(&self, provider: &str) -> Result<Option<ProviderAuth>> {
        Ok(self.read_file()?.providers.get(provider).cloned())
    }

    /// Insert or replace the auth for a provider.
    pub fn set(&self, provider: &str, auth: ProviderAuth) -> Result<()> {
        let _held = self.lock()?;
        let mut file = self.read_file()?;
        file.providers.insert(provider.to_string(), auth);
        self.write_file(&file)
    }

    /// Remove the auth for a provider. Returns true when one existed.
    pub fn remove(&self, provider: &str) -> Result<bool> {
        let _held = self.lock()?;
        let mut file = self.read_file()?;
        let removed = file.providers.remove(provider).is_some();
        if removed {
            self.write_file(&file)?;
        }
        Ok(removed)
    }

    /// List providers with stored auth (method + expiry only, never tokens).
    pub fn list(&self) -> Result<Vec<(String, ProviderAuth)>> {
        let file = self.read_file()?;
        Ok(file.providers.into_iter().collect())
    }
}

/// Replace `path` with `content` through a temp file that is owner-only
/// from the moment it exists and has a name no other writer uses.
pub(crate) fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let unique = format!(
        "{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let tmp = path.with_extension(unique);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp)?;
    let written = file.write_all(content);
    drop(file);
    let replaced = written.and_then(|()| std::fs::rename(&tmp, path));
    if replaced.is_err() {
        let removed = std::fs::remove_file(&tmp);
        tracing::debug!(
            ?removed,
            "auth store: temp file dropped after a failed write"
        );
    }
    replaced
}

#[cfg(unix)]
pub(crate) fn set_owner_only(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn set_owner_only(_path: &Path) -> Result<()> {
    // Windows ACL hardening is a follow-up; the store still lives under the
    // per-user data directory which is not shared by default.
    Ok(())
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;

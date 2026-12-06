//! Persisted extension approvals (EN-11). `--approve` records the SHA-256 of
//! the exact manifest and executable that were reviewed; a later `ext call`
//! without the flag runs only when both hashes still match, so a modified
//! binary or manifest is never silently trusted.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::data_directory;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub manifest_sha256: String,
    pub entrypoint_sha256: String,
    pub approved_at: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ApprovalFile {
    #[serde(default)]
    approvals: BTreeMap<String, Approval>,
}

fn store_path() -> Result<PathBuf> {
    let directory = data_directory()
        .context("aucun répertoire de données utilisateur pour enregistrer les approbations")?;
    Ok(directory.join("extension-approvals.json"))
}

fn load_store(path: &Path) -> Result<ApprovalFile> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .with_context(|| format!("registre d'approbations illisible : {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ApprovalFile::default()),
        Err(error) => Err(error).with_context(|| format!("lecture de {}", path.display())),
    }
}

/// SHA-256 hex digest of a file's exact bytes.
pub fn sha256_file(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("lecture de {} pour empreinte", path.display()))?;
    Ok(hex::encode(Sha256::digest(&bytes)))
}

/// What the registry says about these exact contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustStatus {
    /// Same manifest and executable hashes as a recorded approval.
    Approved,
    /// No approval was ever recorded for this extension id.
    Unknown,
    /// An approval exists, but the manifest or the executable changed since.
    Changed,
}

pub fn trust_status(
    extension_id: &str,
    manifest_sha256: &str,
    entrypoint_sha256: &str,
) -> Result<TrustStatus> {
    let path = store_path()?;
    let store = load_store(&path)?;
    Ok(match store.approvals.get(extension_id) {
        Some(approval)
            if approval.manifest_sha256 == manifest_sha256
                && approval.entrypoint_sha256 == entrypoint_sha256 =>
        {
            TrustStatus::Approved
        }
        Some(_) => TrustStatus::Changed,
        None => TrustStatus::Unknown,
    })
}

/// Records the approval of these exact contents, replacing any older one.
pub fn record_approval(
    extension_id: &str,
    manifest_sha256: &str,
    entrypoint_sha256: &str,
) -> Result<PathBuf> {
    let path = store_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("création de {}", parent.display()))?;
    }
    let mut store = load_store(&path)?;
    store.approvals.insert(
        extension_id.to_owned(),
        Approval {
            manifest_sha256: manifest_sha256.to_owned(),
            entrypoint_sha256: entrypoint_sha256.to_owned(),
            approved_at: chrono::Utc::now().to_rfc3339(),
        },
    );
    let text = serde_json::to_string_pretty(&store)?;
    // Write-then-rename so a crash cannot leave a half-written registry.
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text)
        .with_context(|| format!("écriture de {}", temporary.display()))?;
    std::fs::rename(&temporary, &path)
        .with_context(|| format!("renommage vers {}", path.display()))?;
    Ok(path)
}

/// Removes a recorded approval. Returns whether one existed.
pub fn revoke_approval(extension_id: &str) -> Result<bool> {
    let path = store_path()?;
    let mut store = load_store(&path)?;
    if store.approvals.remove(extension_id).is_none() {
        return Ok(false);
    }
    let text = serde_json::to_string_pretty(&store)?;
    std::fs::write(&path, text).with_context(|| format!("écriture de {}", path.display()))?;
    Ok(true)
}

/// Guard for `--entrypoint`: the override exists for development and tests
/// and is refused in release builds, where it would let any binary inherit a
/// known extension's approval.
pub fn ensure_entrypoint_override_allowed() -> Result<()> {
    if cfg!(debug_assertions) {
        Ok(())
    } else {
        bail!("--entrypoint est réservé aux builds de développement")
    }
}

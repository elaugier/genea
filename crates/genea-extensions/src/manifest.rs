//! Versioned extension manifests.
//!
//! A manifest is data, not code. Loading one never executes anything: the host
//! must additionally receive an explicit [`TrustDecision::Approved`] before a
//! process is spawned.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::ExtensionError;

/// Only protocol version 1 is understood by this build.
pub const PROTOCOL_VERSION: u32 = 1;

/// Permissions an extension must declare and that the host enforces before
/// forwarding genealogical data to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    PersonRead,
    EventRead,
    RelationshipRead,
    SourceRead,
    MediaRead,
}

impl Permission {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PersonRead => "person:read",
            Self::EventRead => "event:read",
            Self::RelationshipRead => "relationship:read",
            Self::SourceRead => "source:read",
            Self::MediaRead => "media:read",
        }
    }

    pub fn parse(value: &str) -> Result<Self, ExtensionError> {
        Ok(match value {
            "person:read" => Self::PersonRead,
            "event:read" => Self::EventRead,
            "relationship:read" => Self::RelationshipRead,
            "source:read" => Self::SourceRead,
            "media:read" => Self::MediaRead,
            other => {
                return Err(ExtensionError::InvalidManifest(format!(
                    "permission inconnue : {other}"
                )));
            }
        })
    }
}

/// Trust is never implicit. An extension is executed only after the user (or
/// an administrator policy) has approved it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustDecision {
    Approved,
    Denied,
}

#[derive(Debug, Clone)]
pub struct ExtensionManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub protocol_version: u32,
    pub description: Option<String>,
    pub entrypoint: String,
    pub permissions: Vec<Permission>,
    /// Directory containing the manifest; relative entrypoints resolve from it.
    pub manifest_dir: PathBuf,
}

#[derive(Debug, Deserialize)]
struct RawManifest {
    extension: RawExtension,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExtension {
    id: String,
    name: String,
    version: String,
    protocol_version: u32,
    description: Option<String>,
    entrypoint: String,
    #[serde(default)]
    permissions: Vec<String>,
}

impl ExtensionManifest {
    /// Reads and validates `genea-extension.toml`. No process is started.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ExtensionError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)?;
        let manifest_dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        Self::parse(&text, manifest_dir)
    }

    /// Parses a manifest string. Useful for tests and for future registry
    /// previews that must not touch the filesystem.
    pub fn parse(text: &str, manifest_dir: impl Into<PathBuf>) -> Result<Self, ExtensionError> {
        let raw: RawManifest = toml::from_str(text)
            .map_err(|error| ExtensionError::InvalidManifest(error.to_string()))?;
        let extension = raw.extension;
        validate_id(&extension.id)?;
        if extension.name.trim().is_empty() {
            return Err(ExtensionError::InvalidManifest(
                "le nom de l'extension est vide".to_owned(),
            ));
        }
        if extension.version.trim().is_empty() {
            return Err(ExtensionError::InvalidManifest(
                "la version de l'extension est vide".to_owned(),
            ));
        }
        if extension.protocol_version != PROTOCOL_VERSION {
            return Err(ExtensionError::InvalidManifest(format!(
                "protocole {} non pris en charge (attendu : {PROTOCOL_VERSION})",
                extension.protocol_version
            )));
        }
        validate_entrypoint(&extension.entrypoint)?;
        let mut permissions = Vec::new();
        for permission in &extension.permissions {
            let parsed = Permission::parse(permission)?;
            if !permissions.contains(&parsed) {
                permissions.push(parsed);
            }
        }
        Ok(Self {
            id: extension.id,
            name: extension.name,
            version: extension.version,
            protocol_version: extension.protocol_version,
            description: extension.description,
            entrypoint: extension.entrypoint,
            permissions,
            manifest_dir: manifest_dir.into(),
        })
    }

    #[must_use]
    pub fn has_permission(&self, permission: Permission) -> bool {
        self.permissions.contains(&permission)
    }

    /// Resolves the entrypoint to an existing executable path.
    ///
    /// The entrypoint is always resolved inside the manifest directory, never
    /// through `PATH`: a manifest must not be able to run an arbitrary
    /// installed program. Manifests may not contain absolute paths or `..`
    /// escapes; an explicit override is available for development and tests.
    pub fn resolve_entrypoint(&self) -> Result<PathBuf, ExtensionError> {
        let candidates = [
            self.manifest_dir.join(&self.entrypoint),
            self.manifest_dir.join(with_exe_suffix(&self.entrypoint)),
        ];
        candidates
            .into_iter()
            .find(|candidate| candidate.is_file())
            .ok_or_else(|| {
                ExtensionError::EntrypointNotFound(format!(
                    "{} (répertoire : {})",
                    self.entrypoint,
                    self.manifest_dir.display()
                ))
            })
    }
}

fn with_exe_suffix(name: &str) -> String {
    if name.ends_with(std::env::consts::EXE_SUFFIX) {
        name.to_owned()
    } else {
        format!("{name}{}", std::env::consts::EXE_SUFFIX)
    }
}

fn validate_id(id: &str) -> Result<(), ExtensionError> {
    if id.is_empty() || id.len() > 64 {
        return Err(ExtensionError::InvalidManifest(
            "l'identifiant doit contenir entre 1 et 64 caractères".to_owned(),
        ));
    }
    let valid = id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'));
    if !valid {
        return Err(ExtensionError::InvalidManifest(
            "l'identifiant ne peut contenir que lettres, chiffres, '-', '_' et '.'".to_owned(),
        ));
    }
    Ok(())
}

fn validate_entrypoint(entrypoint: &str) -> Result<(), ExtensionError> {
    if entrypoint.trim().is_empty() {
        return Err(ExtensionError::InvalidManifest(
            "le point d'entrée est vide".to_owned(),
        ));
    }
    if entrypoint.chars().any(char::is_control) {
        return Err(ExtensionError::InvalidManifest(
            "le point d'entrée contient des caractères de contrôle".to_owned(),
        ));
    }
    // La validation est volontairement indépendante de l'OS hôte : '/' et '\'
    // sont tous deux traités comme séparateurs, sinon un manifeste accepté
    // sous Linux pourrait échapper du répertoire de l'extension sous Windows
    // (et inversement pour les chemins absolus Windows).
    let unified = entrypoint.replace('\\', "/");
    let mut chars = unified.chars();
    let drive_prefix =
        matches!(chars.next(), Some(c) if c.is_ascii_alphabetic()) && chars.next() == Some(':');
    if unified.starts_with('/') || drive_prefix {
        return Err(ExtensionError::InvalidManifest(
            "un manifeste ne peut pas contenir de chemin absolu ; utilisez un chemin relatif ou un nom de commande".to_owned(),
        ));
    }
    if unified.split('/').any(|component| component == "..") {
        return Err(ExtensionError::InvalidManifest(
            "le point d'entrée ne peut pas remonter hors du répertoire de l'extension".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
[extension]
id = "lifespan"
name = "Durée de vie"
version = "0.1.0"
protocol_version = 1
description = "Exemple"
entrypoint = "genea-extension-lifespan"
permissions = ["person:read", "event:read"]
"#;

    #[test]
    fn parses_a_valid_manifest() {
        let manifest = ExtensionManifest::parse(VALID, ".").expect("manifest");
        assert_eq!(manifest.id, "lifespan");
        assert!(manifest.has_permission(Permission::PersonRead));
        assert!(manifest.has_permission(Permission::EventRead));
        assert!(!manifest.has_permission(Permission::SourceRead));
    }

    #[test]
    fn rejects_unknown_permissions() {
        let text = VALID.replace("\"event:read\"", "\"everything:read\"");
        assert!(ExtensionManifest::parse(&text, ".").is_err());
    }

    #[test]
    fn rejects_a_future_protocol_version() {
        let text = VALID.replace("protocol_version = 1", "protocol_version = 2");
        let error = ExtensionManifest::parse(&text, ".").expect_err("must fail");
        assert!(error.to_string().contains("protocole"));
    }

    #[test]
    fn rejects_parent_directory_entrypoints() {
        let text = VALID.replace(
            "entrypoint = \"genea-extension-lifespan\"",
            "entrypoint = \"../evil\"",
        );
        assert!(ExtensionManifest::parse(&text, ".").is_err());
        let windows_separator = VALID.replace(
            "entrypoint = \"genea-extension-lifespan\"",
            "entrypoint = \"..\\\\evil\"",
        );
        assert!(ExtensionManifest::parse(&windows_separator, ".").is_err());
        let absolute = VALID.replace(
            "entrypoint = \"genea-extension-lifespan\"",
            "entrypoint = \"C:/Windows/System32/cmd.exe\"",
        );
        assert!(ExtensionManifest::parse(&absolute, ".").is_err());
    }

    #[test]
    fn rejects_invalid_ids() {
        let text = VALID.replace("id = \"lifespan\"", "id = \"lifespan/evil\"");
        assert!(ExtensionManifest::parse(&text, ".").is_err());
    }

    #[test]
    fn deduplicates_permissions() {
        let text = VALID.replace(
            "permissions = [\"person:read\", \"event:read\"]",
            "permissions = [\"person:read\", \"person:read\", \"event:read\"]",
        );
        let manifest = ExtensionManifest::parse(&text, ".").expect("manifest");
        assert_eq!(manifest.permissions.len(), 2);
    }

    #[test]
    fn permissions_are_optional() {
        let text = VALID.replace(
            "permissions = [\"person:read\", \"event:read\"]",
            "permissions = []",
        );
        let manifest = ExtensionManifest::parse(&text, ".").expect("manifest");
        assert!(manifest.permissions.is_empty());
        assert!(!manifest.has_permission(Permission::PersonRead));
    }

    #[test]
    fn rejects_control_characters_in_entrypoints() {
        let text = VALID.replace(
            "entrypoint = \"genea-extension-lifespan\"",
            "entrypoint = \"genea\\u0007evil\"",
        );
        assert!(ExtensionManifest::parse(&text, ".").is_err());
    }

    #[test]
    fn resolves_entrypoints_relative_to_the_manifest_dir() {
        let directory = tempfile::tempdir().expect("dir");
        let tool = directory
            .path()
            .join(format!("tool{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&tool, b"").expect("tool file");
        let text = VALID.replace(
            "entrypoint = \"genea-extension-lifespan\"",
            "entrypoint = \"tool\"",
        );
        let manifest = ExtensionManifest::parse(&text, directory.path()).expect("valid manifest");
        assert_eq!(manifest.resolve_entrypoint().expect("resolved"), tool);
    }

    #[test]
    fn missing_entrypoints_are_reported_with_the_manifest_dir() {
        let directory = tempfile::tempdir().expect("dir");
        let text = VALID.replace(
            "entrypoint = \"genea-extension-lifespan\"",
            "entrypoint = \"definitely-missing-tool-xyz\"",
        );
        let manifest = ExtensionManifest::parse(&text, directory.path()).expect("valid manifest");
        let error = manifest.resolve_entrypoint().expect_err("must fail");
        assert!(error.to_string().contains("definitely-missing-tool-xyz"));
        assert!(
            error
                .to_string()
                .contains(&directory.path().display().to_string())
        );
    }

    #[test]
    fn rejects_a_misspelt_key_instead_of_loading_without_permissions() {
        let text = VALID.replace("permissions =", "permission =");
        assert!(ExtensionManifest::parse(&text, ".").is_err());
    }

    #[test]
    fn the_entrypoint_is_never_resolved_through_path() {
        let directory = tempfile::tempdir().expect("temp directory");
        // A program that certainly exists on PATH, but not in the manifest
        // directory: it must not be found.
        let program = if cfg!(windows) { "cmd" } else { "sh" };
        let text = VALID.replace("genea-extension-lifespan", program);
        let manifest = ExtensionManifest::parse(&text, directory.path()).expect("manifest");
        assert!(manifest.resolve_entrypoint().is_err());
    }
}

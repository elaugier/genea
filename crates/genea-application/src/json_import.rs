//! Versioned JSON import.
//!
//! The importer is deliberately strict: the whole file is validated before any
//! database write, entity invariants are checked by the domain, duplicate
//! identifiers are rejected and references must resolve either inside the file
//! or in the current store. Media bytes are optional in format v1 but mandatory
//! for a portable restore; format v2 embeds them as base64.

use std::collections::HashMap;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use genea_domain::{Assertion, Event, Person, Relationship, Source};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{AppResult, ApplicationError};
use crate::service::ExportMedia;

pub const JSON_FORMAT: &str = "genea-json";
pub const JSON_FORMAT_VERSION_MAX: u32 = 2;
pub const MAX_JSON_ENTITIES: usize = 500_000;

/// Parsed JSON export. Unknown top-level metadata is ignored, but the format
/// marker and version are strict so a future incompatible file is not half-read.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonImportFile {
    pub format: String,
    pub format_version: u32,
    #[serde(default)]
    pub schema_version: Option<u32>,
    #[serde(default)]
    pub generated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub people: Vec<Person>,
    #[serde(default)]
    pub events: Vec<Event>,
    #[serde(default)]
    pub relationships: Vec<Relationship>,
    #[serde(default)]
    pub sources: Vec<Source>,
    #[serde(default)]
    pub assertions: Vec<Assertion>,
    #[serde(default)]
    pub media: Vec<ExportMedia>,
}

/// Validated file plus decoded media bytes keyed by media id.
#[derive(Debug)]
pub struct PreparedJsonImport {
    pub file: JsonImportFile,
    pub media_bytes: HashMap<String, Vec<u8>>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonImportStats {
    pub people: usize,
    pub events: usize,
    pub relationships: usize,
    pub sources: usize,
    pub assertions: usize,
    pub media: usize,
    pub media_links: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonImportReport {
    pub imported: JsonImportStats,
    pub skipped_existing: u64,
    pub warnings: Vec<String>,
}

/// Parses and validates everything that can be validated without storage.
/// No write and no media-store mutation happens here.
pub fn prepare(text: &str) -> AppResult<PreparedJsonImport> {
    let mut file: JsonImportFile = serde_json::from_str(text).map_err(|error| {
        ApplicationError::InvalidInput(format!(
            "fichier JSON invalide à la ligne {} colonne {} : {}",
            error.line(),
            error.column(),
            error
        ))
    })?;
    if file.format != JSON_FORMAT {
        return Err(ApplicationError::InvalidInput(format!(
            "format JSON inattendu « {} » ; « {JSON_FORMAT} » est requis",
            file.format
        )));
    }
    if file.format_version == 0 || file.format_version > JSON_FORMAT_VERSION_MAX {
        return Err(ApplicationError::InvalidInput(format!(
            "version de format {} non supportée ; versions acceptées : 1 à {JSON_FORMAT_VERSION_MAX}",
            file.format_version
        )));
    }

    let total = file
        .people
        .len()
        .saturating_add(file.events.len())
        .saturating_add(file.relationships.len())
        .saturating_add(file.sources.len())
        .saturating_add(file.assertions.len())
        .saturating_add(file.media.len());
    if total == 0 {
        // Usually a renamed or misspelt collection key: importing nothing must
        // not look like a success.
        return Err(ApplicationError::InvalidInput(
            "le fichier ne contient aucune entité à importer".to_owned(),
        ));
    }
    if total > MAX_JSON_ENTITIES {
        return Err(ApplicationError::InvalidInput(format!(
            "l'import contient {total} entités, au-delà de la limite de {MAX_JSON_ENTITIES}"
        )));
    }

    reject_duplicate_ids(
        file.people.iter().map(|person| person.id.as_str()),
        "personnes",
    )?;
    reject_duplicate_ids(
        file.events.iter().map(|event| event.id.as_str()),
        "événements",
    )?;
    reject_duplicate_ids(
        file.relationships
            .iter()
            .map(|relationship| relationship.id.as_str()),
        "relations",
    )?;
    reject_duplicate_ids(
        file.sources.iter().map(|source| source.id.as_str()),
        "sources",
    )?;
    reject_duplicate_ids(
        file.assertions
            .iter()
            .map(|assertion| assertion.id.as_str()),
        "assertions",
    )?;
    reject_duplicate_ids(
        file.media.iter().map(|entry| entry.media.id.as_str()),
        "médias",
    )?;

    // Trim to the canonical form first: a padded value in the file would
    // otherwise be validated and then persisted as-is, while constructors
    // store the trimmed form.
    for person in &mut file.people {
        *person = person.normalized();
    }
    for source in &mut file.sources {
        *source = source.normalized();
    }
    for assertion in &mut file.assertions {
        *assertion = assertion.normalized();
    }
    for entry in &mut file.media {
        entry.media = entry.media.normalized();
    }

    for person in &file.people {
        person.validate()?;
    }
    for event in &file.events {
        event.validate()?;
    }
    for relationship in &file.relationships {
        relationship.validate()?;
    }
    for source in &file.sources {
        source.validate()?;
    }
    for assertion in &file.assertions {
        assertion.validate()?;
    }

    let mut media_bytes = HashMap::new();
    for entry in &file.media {
        entry.media.validate()?;
        reject_duplicate_media_targets(entry)?;
        if let Some(encoded) = &entry.data_base64 {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|error| {
                    ApplicationError::InvalidInput(format!(
                        "média {} : base64 invalide : {error}",
                        entry.media.id
                    ))
                })?;
            validate_media_bytes(&entry.media, &bytes)?;
            media_bytes.insert(entry.media.id.to_string(), bytes);
        }
    }

    Ok(PreparedJsonImport { file, media_bytes })
}

/// Verifies size and SHA-256 declared by media metadata against actual bytes.
pub fn validate_media_bytes(media: &genea_domain::Media, bytes: &[u8]) -> AppResult<()> {
    if bytes.len() as u64 != media.byte_size {
        return Err(ApplicationError::InvalidInput(format!(
            "média {} : taille réelle {} différente de la taille déclarée {}",
            media.id,
            bytes.len(),
            media.byte_size
        )));
    }
    let digest = Sha256::digest(bytes);
    let hash = hex::encode(digest);
    if hash != media.content_hash {
        return Err(ApplicationError::InvalidInput(format!(
            "média {} : empreinte réelle différente de l'empreinte déclarée",
            media.id
        )));
    }
    Ok(())
}

fn reject_duplicate_ids<'a>(ids: impl Iterator<Item = &'a str>, label: &str) -> AppResult<()> {
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if !seen.insert(id.to_owned()) {
            return Err(ApplicationError::InvalidInput(format!(
                "identifiant dupliqué dans les {label} : {id}"
            )));
        }
    }
    Ok(())
}

fn reject_duplicate_media_targets(entry: &ExportMedia) -> AppResult<()> {
    let mut seen = std::collections::HashSet::new();
    for target in &entry.targets {
        let key = format!("{}:{}", target.kind(), target.id());
        if !seen.insert(key) {
            return Err(ApplicationError::InvalidInput(format!(
                "média {} : cible dupliquée {}:{}",
                entry.media.id,
                target.kind(),
                target.id()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_format_is_rejected_before_entities_are_read() {
        let error = prepare(r#"{"format":"other","format_version":1}"#).expect_err("invalid");
        assert!(error.to_string().contains("format JSON inattendu"));
    }

    #[test]
    fn future_format_is_rejected() {
        let error = prepare(r#"{"format":"genea-json","format_version":99}"#).expect_err("invalid");
        assert!(error.to_string().contains("non supportée"));
    }
}

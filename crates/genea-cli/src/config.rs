//! Configuration loading for the command line.
//!
//! Paths in the file are resolved relative to the configuration file, so a
//! project directory can be moved without rewriting them. No secret is stored
//! in the file: remote providers read their key from the named environment
//! variable.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub storage: StorageConfig,
    pub web: WebConfig,
    pub ai: AiConfig,
    pub extensions: ExtensionsConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct StorageConfig {
    pub database: PathBuf,
    pub media: PathBuf,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            database: PathBuf::from("data/genea.db"),
            media: PathBuf::from("data/media"),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct WebConfig {
    pub address: String,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            address: "127.0.0.1:7777".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct AiConfig {
    /// `fake` (default, deterministic and offline) or `openai`.
    pub provider: String,
    pub base_url: String,
    pub model: String,
    /// Name of the environment variable holding the API key, if any.
    pub api_key_env: Option<String>,
    /// Required to contact a non-loopback model host.
    pub allow_remote_data: bool,
    pub timeout_secs: u64,
    pub max_context_tokens: usize,
    pub max_output_tokens: Option<usize>,
    pub temperature: Option<f32>,
    pub tool_calling: bool,
    pub structured_output: bool,
    pub vision: bool,
    /// Server-sent events streaming for providers that support it.
    pub streaming: bool,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            provider: "fake".to_owned(),
            base_url: "http://127.0.0.1:8080/v1".to_owned(),
            model: "local-model".to_owned(),
            api_key_env: None,
            allow_remote_data: false,
            timeout_secs: 120,
            max_context_tokens: 4096,
            max_output_tokens: Some(1024),
            temperature: Some(0.2),
            tool_calling: true,
            structured_output: false,
            vision: false,
            streaming: true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ExtensionsConfig {
    /// Manifests known to this project. Loading a manifest never executes it.
    pub paths: Vec<PathBuf>,
}

impl Config {
    /// Writes the default configuration once, leaving an existing file intact.
    pub fn ensure_file(path: &Path) -> Result<bool> {
        if path.exists() {
            return Ok(false);
        }
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(Self::default().to_toml()?.as_bytes())?;
        match temporary.persist_noclobber(path) {
            Ok(_) => Ok(true),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => {
                Err(error.error).with_context(|| format!("écriture de {}", path.display()))
            }
        }
    }

    /// Loads a configuration file. Relative paths are resolved against its
    /// parent directory.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("lecture de la configuration {}", path.display()))?;
        let mut config: Self = toml::from_str(&text)
            .with_context(|| format!("configuration TOML invalide : {}", path.display()))?;
        let base = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        config.resolve_relative(&base);
        Ok(config)
    }

    /// Loads the explicit file, or the shared default one when it exists,
    /// otherwise returns built-in defaults.
    pub fn load_optional(explicit: Option<&Path>) -> Result<Self> {
        if let Some(path) = explicit {
            return Self::load(path);
        }
        match default_config_path() {
            Some(path) if path.exists() => {
                tracing::info!(config = %path.display(), "configuration loaded");
                Self::load(&path)
            }
            _ => Ok(Self::default()),
        }
    }

    fn resolve_relative(&mut self, base: &Path) {
        self.storage.database = resolve(base, &self.storage.database);
        self.storage.media = resolve(base, &self.storage.media);
        self.extensions.paths = self
            .extensions
            .paths
            .iter()
            .map(|path| resolve(base, path))
            .collect();
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string_pretty(self)?)
    }
}

fn resolve(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// The configuration file every subcommand uses when `--config` is absent:
/// `./genea.toml` when the current directory is a project, otherwise
/// `genea.toml` in the per-user data directory. `launch` and the other
/// subcommands must agree on this, or they would show different databases.
pub fn default_config_path() -> Option<PathBuf> {
    let local = Path::new("genea.toml");
    if local.exists() {
        return Some(local.to_path_buf());
    }
    data_directory().map(|directory| directory.join("genea.toml"))
}

/// Per-user data directory of the packaged application.
pub fn data_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    let path = std::env::var_os("LOCALAPPDATA").map(|home| PathBuf::from(home).join("Genea"));
    #[cfg(target_os = "macos")]
    let path = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support/Genea"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let path = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| Path::new(value).is_absolute())
        .map(|home| PathBuf::from(home).join("genea"))
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share/genea"))
        });
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_are_resolved_against_the_config_directory() {
        let mut config = Config::default();
        config.resolve_relative(Path::new("project"));
        assert_eq!(
            config.storage.database,
            PathBuf::from("project/data/genea.db")
        );
        assert_eq!(config.storage.media, PathBuf::from("project/data/media"));
    }

    #[test]
    fn absolute_paths_are_preserved() {
        let mut config = Config::default();
        let absolute = std::env::temp_dir().join("genea-absolute.db");
        config.storage.database = absolute.clone();
        config.resolve_relative(Path::new("project"));
        assert_eq!(config.storage.database, absolute);
    }

    #[test]
    fn defaults_are_offline_and_local() {
        let config = Config::default();
        assert_eq!(config.ai.provider, "fake");
        assert!(!config.ai.allow_remote_data);
        assert!(config.web.address.starts_with("127.0.0.1:"));
    }
}

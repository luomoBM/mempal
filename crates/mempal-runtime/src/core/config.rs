use std::path::{Path, PathBuf};
use std::{env, fs};

use serde::{Deserialize, Serialize};
use thiserror::Error;

const DEFAULT_DB_PATH: &str = "~/.mempal/palace.db";
const DEFAULT_EMBED_BACKEND: &str = "model2vec";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub db_path: String,
    pub embed: EmbedConfig,
    pub context: ContextConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            db_path: DEFAULT_DB_PATH.into(),
            embed: EmbedConfig::default(),
            context: ContextConfig::default(),
        }
    }
}

impl Config {
    pub fn load() -> Result<Self, ConfigError> {
        Self::load_from(&default_config_path())
    }

    pub fn load_from(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(contents) => Ok(toml::from_str(&contents)?),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(ConfigError::Read {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        let werr = |p: &Path| {
            let path = p.to_path_buf();
            move |source| ConfigError::Write { path, source }
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(werr(parent))?;
        }
        fs::write(path, toml::to_string_pretty(self)?).map_err(werr(path))
    }

    pub fn save_default(&self) -> Result<(), ConfigError> {
        self.save_to(&default_config_path())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct EmbedConfig {
    pub backend: String,
    pub model: Option<String>,
    pub api_endpoint: Option<String>,
    pub api_model: Option<String>,
    pub dimensions: Option<usize>,
}

impl Default for EmbedConfig {
    fn default() -> Self {
        Self {
            backend: DEFAULT_EMBED_BACKEND.into(),
            model: None,
            api_endpoint: None,
            api_model: None,
            dimensions: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct ContextConfig {
    pub include_cards_default: bool,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config from {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to write config to {path}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse config TOML")]
    Parse(#[from] toml::de::Error),
    #[error("failed to serialize config TOML")]
    Serialize(#[from] toml::ser::Error),
}

fn default_config_path() -> PathBuf {
    env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".mempal").join("config.toml"))
        .unwrap_or_else(|| PathBuf::from("~/.mempal/config.toml"))
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn parses_api_embedding_dimensions() {
        let config: Config = toml::from_str(
            "[embed]\nbackend = \"api\"\napi_endpoint = \"http://localhost:11434/api/embeddings\"\napi_model = \"nomic-embed-text\"\ndimensions = 768\n",
        )
        .expect("parse config");
        assert_eq!(config.embed.dimensions, Some(768));
    }
}

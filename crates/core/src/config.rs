use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_server_url")]
    pub server_url: String,
    #[serde(default)]
    pub token: String,
    #[serde(default = "default_hermes_url")]
    pub hermes_url: String,
    #[serde(default)]
    pub hermes_key: String,
    #[serde(default)]
    pub hermes_db: Option<String>,
}

fn default_server_url() -> String {
    "http://127.0.0.1:7790".to_string()
}

fn default_hermes_url() -> String {
    "http://127.0.0.1:8642/v1/chat/completions".to_string()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server_url: default_server_url(),
            token: String::new(),
            hermes_url: default_hermes_url(),
            hermes_key: String::new(),
            hermes_db: None,
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("ciel").join("config.toml")
    }

    pub fn load() -> Result<Self> {
        let path = Self::path();
        let mut cfg = if path.is_file() {
            let raw = std::fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            toml::from_str(&raw).with_context(|| format!("failed to parse {}", path.display()))?
        } else {
            Self::default()
        };

        if let Ok(v) = std::env::var("CIEL_URL") {
            if !v.is_empty() {
                cfg.server_url = v;
            }
        }
        if let Ok(v) = std::env::var("CIEL_TOKEN") {
            if !v.is_empty() {
                cfg.token = v;
            }
        }
        if let Ok(v) = std::env::var("HERMES_API_URL") {
            if !v.is_empty() {
                cfg.hermes_url = v;
            }
        }
        if let Ok(v) = std::env::var("HERMES_API_KEY").or_else(|_| std::env::var("API_SERVER_KEY"))
        {
            if !v.is_empty() {
                cfg.hermes_key = v;
            }
        }
        if let Ok(v) = std::env::var("HERMES_STATE_DB") {
            if !v.is_empty() {
                cfg.hermes_db = Some(v);
            }
        }

        Ok(cfg)
    }

    pub fn save(&self) -> Result<PathBuf> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let raw = toml::to_string_pretty(self)?;
        write_private(&path, &raw)?;
        Ok(path)
    }
}

/// Writes a file that may hold a secret (`config.toml` carries the hub token, `pairing.json`
/// the pairing code). On Unix the file is created owner-only from the start, so there is no
/// window in which another user could read it; an existing file is truncated and re-permissioned
/// because truncation keeps its old mode.
pub fn write_private(path: &std::path::Path, body: &str) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .with_context(|| format!("failed to write {}", path.display()))?;
    file.write_all(body.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("failed to restrict {}", path.display()))?;
    }
    Ok(())
}

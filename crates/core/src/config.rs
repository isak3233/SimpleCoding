//! `~/.config/simplecoding/config.toml`

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Delad hemlighet mellan app, daemon och server.
    pub token: Option<String>,
    /// T.ex. `http://127.0.0.1:7878` (via SSH-tunnel). Tomt = bara lokal data.
    pub server_url: Option<String>,
}

pub fn path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".config/simplecoding/config.toml"))
}

/// Läser config-filen. `SIMPLECODING_TOKEN` går före filens token.
pub fn load() -> Result<Config> {
    let mut config = match path() {
        Some(p) if p.exists() => {
            let text = std::fs::read_to_string(&p)
                .with_context(|| format!("kunde inte läsa {}", p.display()))?;
            toml::from_str(&text).with_context(|| format!("ogiltig {}", p.display()))?
        }
        _ => Config::default(),
    };
    if let Ok(token) = std::env::var("SIMPLECODING_TOKEN") {
        config.token = Some(token);
    }
    config.token = config.token.filter(|t| !t.trim().is_empty());
    Ok(config)
}

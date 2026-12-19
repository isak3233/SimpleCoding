//! `~/.config/simplecoding/config.toml`

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Delad hemlighet mellan app, daemon och server.
    pub token: Option<String>,
    /// T.ex. `http://127.0.0.1:7878` (via SSH-tunnel). Tomt = bara lokal data.
    pub server_url: Option<String>,
    /// `claude`, `codex` eller `antigravity`.
    pub default_leader: Option<String>,
    /// Global genväg som visar fönstret. Standard `CmdOrCtrl+Shift+Space`.
    pub hotkey: Option<String>,
    /// VM:ar med `simplecoding-daemon`.
    pub targets: Vec<RemoteTarget>,
}

/// En VM som nås med `ssh -L <local_port>:127.0.0.1:<daemon_port> <ssh_host>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteTarget {
    pub name: String,
    /// Allt som `ssh` accepterar, t.ex. `opc@1.2.3.4` eller ett alias i `~/.ssh/config`.
    pub ssh_host: String,
    #[serde(default = "default_daemon_port")]
    pub daemon_port: u16,
    /// Lokal port för tunneln. 0 = välj en ledig.
    #[serde(default)]
    pub local_port: u16,
    /// Token för daemonen. Tom = samma som `token`.
    #[serde(default)]
    pub token: Option<String>,
}

fn default_daemon_port() -> u16 {
    7879
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// `SIMPLECODING_CONFIG` går före standardsökvägen.
pub fn path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("SIMPLECODING_CONFIG") {
        return Some(PathBuf::from(p));
    }
    Some(home_dir()?.join(".config/simplecoding/config.toml"))
}

pub fn parse(text: &str) -> Result<Config> {
    Ok(toml::from_str(text)?)
}

/// Läser config-filen. `SIMPLECODING_TOKEN` går före filens token.
pub fn load() -> Result<Config> {
    let mut config = match path() {
        Some(p) if p.exists() => {
            let text = std::fs::read_to_string(&p)
                .with_context(|| format!("could not read {}", p.display()))?;
            parse(&text).with_context(|| format!("Invalid configuration: {}", p.display()))?
        }
        _ => Config::default(),
    };
    if let Ok(token) = std::env::var("SIMPLECODING_TOKEN") {
        config.token = Some(token);
    }
    config.token = config.token.filter(|t| !t.trim().is_empty());
    config.server_url = config.server_url.filter(|t| !t.trim().is_empty());
    Ok(config)
}

/// Skriver filen med rättigheter 600 (token ligger i den).
pub fn save(config: &Config) -> Result<()> {
    let p = path().context("cannot find home directory")?;
    save_to(config, &p)
}

pub fn save_to(config: &Config, p: &Path) -> Result<()> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = toml::to_string_pretty(config)?;
    let tmp = p.with_extension("toml.tmp");
    std::fs::write(&tmp, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, p)?;
    Ok(())
}

impl Config {
    pub fn target(&self, name: &str) -> Option<&RemoteTarget> {
        self.targets.iter().find(|t| t.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_parse_with_defaults() {
        let c = parse(
            r#"
token = "t"
[[targets]]
name = "oracle"
ssh_host = "opc@vm"
"#,
        )
        .unwrap();
        assert_eq!(c.targets[0].daemon_port, 7879);
        assert_eq!(c.target("oracle").unwrap().ssh_host, "opc@vm");
    }

    #[test]
    fn save_and_parse_round_trip() {
        let dir = std::env::temp_dir().join(format!("sc-config-{}", uuid::Uuid::new_v4()));
        let file = dir.join("config.toml");
        let c = Config {
            token: Some("hemlig".into()),
            default_leader: Some("codex".into()),
            targets: vec![RemoteTarget {
                name: "vm".into(),
                ssh_host: "h".into(),
                daemon_port: 7879,
                local_port: 0,
                token: None,
            }],
            ..Default::default()
        };
        save_to(&c, &file).unwrap();
        assert_eq!(parse(&std::fs::read_to_string(&file).unwrap()).unwrap(), c);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

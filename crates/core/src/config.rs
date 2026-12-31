//! `~/.config/simplecoding/config.toml`

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub update_automatically: bool,
    pub disable_computer_relay: bool,
    pub allow_phone_yolo: bool,
    /// Får telefonen godkänna verktyg i den här datorns chattar? Neka får den alltid.
    pub allow_phone_approvals: bool,
    /// Får telefonen skapa, redigera och ta bort globala workflows på den här datorn?
    pub allow_phone_workflows: bool,
    /// Får telefonen skapa, redigera och ta bort agenternas regelfiler på den här datorn?
    pub allow_phone_rules: bool,
    /// Delad hemlighet mellan app, daemon och server.
    pub token: Option<String>,
    /// Manuell synkserver när ingen VM är vald.
    pub server_url: Option<String>,
    /// `claude`, `codex` eller `antigravity`.
    pub default_leader: Option<String>,
    /// `system` (standard), `light` eller `dark`.
    pub theme: Option<String>,
    /// Textstorlek i chatten i procent. `None` = 100.
    pub chat_zoom: Option<u16>,
    /// Notiser på datorn. Sparas omvänt, så att en gammal fil och `Default` betyder på.
    pub disable_notifications: bool,
    pub disable_approval_notifications: bool,
    pub disable_plan_notifications: bool,
    pub disable_run_notifications: bool,
    /// Global genväg som visar fönstret. Standard `CmdOrCtrl+Shift+Space`.
    pub hotkey: Option<String>,
    /// VM:ar med `simplecoding-daemon`.
    #[serde(deserialize_with = "read_targets")]
    pub targets: Vec<RemoteTarget>,
    /// Extra AI subscriptions/accounts configured by the user (e.g. two Claude/Codex/Antigravity logins).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<AgentAccount>,
    /// Providers hidden/disabled by the user (can be re-enabled from the agent selector).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_providers: Vec<crate::Provider>,
    /// Sätts bara vid den allra första starten: ingen leverantör är tillagd än, så Settings
    /// visar bara formuläret för att lägga till en. Saknas fältet (uppgradering) är det falskt.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_first_provider: bool,
    /// Namn som användaren gett leverantörens vanliga inloggning, med `Provider::id` som nyckel.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub default_names: std::collections::BTreeMap<String, String>,
    /// Språk för röstinmatningen.
    #[serde(skip_serializing_if = "VoiceLanguage::is_auto")]
    pub voice_language: VoiceLanguage,
}

/// Language for voice input. Unknown values read as `Auto`, so a newer file still loads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "&'static str")]
pub enum VoiceLanguage {
    #[default]
    Auto,
    Swedish,
    English,
}

impl VoiceLanguage {
    pub fn id(self) -> &'static str {
        match self {
            VoiceLanguage::Auto => "auto",
            VoiceLanguage::Swedish => "sv",
            VoiceLanguage::English => "en",
        }
    }

    pub fn is_auto(&self) -> bool {
        *self == VoiceLanguage::Auto
    }
}

impl From<String> for VoiceLanguage {
    fn from(id: String) -> Self {
        match id.as_str() {
            "sv" => VoiceLanguage::Swedish,
            "en" => VoiceLanguage::English,
            _ => VoiceLanguage::Auto,
        }
    }
}

impl From<VoiceLanguage> for &'static str {
    fn from(language: VoiceLanguage) -> Self {
        language.id()
    }
}

/// An additional subscription/login profile for a provider, stored in an isolated directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAccount {
    /// Safe slug (`[a-z0-9_-]{1,32}`) identifying this account's isolated directory.
    pub id: String,
    pub provider: crate::Provider,
    pub label: String,
    /// `None` = Local computer, `Some(vm_name)` = configured VM target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// Vad [`Config::add_subscription`] lade till.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Added {
    /// Leverantörens vanliga inloggning, alltså den CLI:t redan har på datorn.
    Default,
    /// En extra prenumeration med egen mapp och detta id.
    Extra(String),
}

/// Första starten någonsin: varken config-filen eller databasen finns. Måste avgöras innan
/// databasen öppnas, för då skapas den. Saknas bara den ena har appen körts förut.
pub fn is_first_start(config: Option<&Path>, database: &Path) -> bool {
    config.is_some_and(|c| !c.exists()) && !database.exists()
}

/// Validates an account slug so it can safely be used as a single directory name.
pub fn valid_account_slug(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && !id.starts_with(['.', '-'])
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Derives a unique safe slug for a new account label.
pub fn make_account_id(
    provider: crate::Provider,
    label: &str,
    existing: &[AgentAccount],
) -> String {
    let mut base: String = label
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while base.contains("--") {
        base = base.replace("--", "-");
    }
    base = base.trim_matches(['-', '_']).to_string();
    if base.is_empty() {
        base = format!("{}-2", provider.id());
    }
    base.truncate(26);
    base = base.trim_end_matches(['-', '_']).to_string();
    if !existing
        .iter()
        .any(|a| a.provider == provider && a.id == base)
        && valid_account_slug(&base)
    {
        return base;
    }
    for n in 2..1000 {
        let candidate = format!("{base}-{n}");
        if valid_account_slug(&candidate)
            && !existing
                .iter()
                .any(|a| a.provider == provider && a.id == candidate)
        {
            return candidate;
        }
    }
    format!(
        "{}-{}",
        provider.id(),
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    )
}

/// Isolated config directory `<data_dir>/accounts/<provider>/<account_id>`.
pub fn account_dir(
    data_dir: &Path,
    provider: crate::Provider,
    account_id: &str,
) -> Option<PathBuf> {
    if !valid_account_slug(account_id) {
        return None;
    }
    Some(
        data_dir
            .join("accounts")
            .join(provider.id())
            .join(account_id),
    )
}

/// Environment variables that isolate a provider CLI to `dir`.
pub fn account_env(provider: crate::Provider, dir: &Path) -> Vec<(String, String)> {
    let d = dir.display().to_string();
    match provider {
        crate::Provider::Claude => vec![("CLAUDE_CONFIG_DIR".into(), d)],
        crate::Provider::Codex => vec![("CODEX_HOME".into(), d)],
        crate::Provider::Antigravity => vec![
            ("HOME".into(), d.clone()),
            ("USERPROFILE".into(), d.clone()),
            (
                "XDG_CONFIG_HOME".into(),
                dir.join(".config").display().to_string(),
            ),
            (
                "XDG_DATA_HOME".into(),
                dir.join(".local").join("share").display().to_string(),
            ),
        ],
    }
}

/// En VM som nås med `ssh -L <local_port>:127.0.0.1:<daemon_port> <ssh_host>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteTarget {
    pub name: String,
    /// Allt som `ssh` accepterar, t.ex. `opc@1.2.3.4` eller ett alias i `~/.ssh/config`.
    pub ssh_host: String,
    #[serde(default)]
    pub identity_file: Option<String>,
    #[serde(default = "default_daemon_port")]
    pub daemon_port: u16,
    #[serde(default)]
    pub sync: bool,
    #[serde(default = "default_sync_port")]
    pub sync_port: u16,
    /// Lokal port för tunneln. 0 = välj en ledig.
    #[serde(default)]
    pub local_port: u16,
    /// Token för daemonen. Tom = samma som `token`.
    #[serde(default)]
    pub token: Option<String>,
}

fn default_sync_port() -> u16 {
    7878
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
        crate::private::create_dir(dir)?;
    }
    let text = toml::to_string_pretty(config)?;
    let tmp = p.with_extension("toml.tmp");
    crate::private::write(&tmp, text)?;
    std::fs::rename(&tmp, p)?;
    Ok(())
}

impl Config {
    pub fn sync_target(&self) -> Option<&RemoteTarget> {
        self.targets.iter().find(|t| t.sync)
    }

    pub fn target(&self, name: &str) -> Option<&RemoteTarget> {
        self.targets.iter().find(|t| t.name == name)
    }

    pub fn is_provider_enabled(&self, p: crate::Provider) -> bool {
        self.enabled_providers().contains(&p)
    }

    /// Har användaren lagt till leverantören?
    pub fn is_provider_added(&self, p: crate::Provider) -> bool {
        !self.awaiting_first_provider && self.is_provider_enabled(p)
    }

    /// Leverantörens vanliga inloggning, med namnet om den fått ett.
    pub fn default_label(&self, p: crate::Provider) -> String {
        match self.default_names.get(p.id()) {
            Some(name) => format!("{} · {name}", p.label()),
            None => p.label().into(),
        }
    }

    /// Lägger till en prenumeration. Första gången för en leverantör är det dess vanliga
    /// inloggning (så en redan inloggad CLI fungerar direkt, namnet är valfritt). Därefter
    /// blir det en extra inloggning, som måste ha ett namn.
    ///
    /// `in_use` är leverantörer som redan har chattar. De räknas som tillagda, så att de inte
    /// försvinner när den första läggs till.
    pub fn add_subscription(
        &mut self,
        p: crate::Provider,
        name: &str,
        target: Option<String>,
        in_use: &[crate::Provider],
    ) -> Result<Added, &'static str> {
        let name = name.trim();
        if !self.is_provider_added(p) {
            if self.awaiting_first_provider {
                self.disabled_providers = crate::Provider::ALL
                    .into_iter()
                    .filter(|x| *x != p && !in_use.contains(x))
                    .collect();
                self.default_leader = Some(p.id().into());
                self.awaiting_first_provider = false;
            } else {
                self.disabled_providers.retain(|x| *x != p);
            }
            if name.is_empty() {
                self.default_names.remove(p.id());
            } else {
                self.default_names.insert(p.id().into(), name.into());
            }
            return Ok(Added::Default);
        }
        if name.is_empty() {
            return Err("Enter a name for the subscription (e.g. Work).");
        }
        let id = make_account_id(p, name, &self.accounts);
        self.accounts.push(AgentAccount {
            id: id.clone(),
            provider: p,
            label: name.into(),
            target,
        });
        Ok(Added::Extra(id))
    }

    pub fn enabled_providers(&self) -> Vec<crate::Provider> {
        let enabled: Vec<crate::Provider> = crate::Provider::ALL
            .into_iter()
            .filter(|p| !self.disabled_providers.contains(p))
            .collect();
        if enabled.is_empty() {
            crate::Provider::ALL.to_vec()
        } else {
            enabled
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_language_defaults_to_auto_and_round_trips() {
        assert_eq!(parse("").unwrap().voice_language, VoiceLanguage::Auto);
        let c = parse("voice_language = 'sv'").unwrap();
        assert_eq!(c.voice_language, VoiceLanguage::Swedish);
        assert_eq!(parse(&toml::to_string(&c).unwrap()).unwrap(), c);
        // A value from a newer version must not break the whole file.
        let c = parse("voice_language = 'fi'").unwrap();
        assert_eq!(c.voice_language, VoiceLanguage::Auto);
        assert!(!toml::to_string(&c).unwrap().contains("voice_language"));
    }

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
        assert!(!c.allow_phone_yolo && !c.allow_phone_approvals && !c.allow_phone_workflows);
        assert!(!c.allow_phone_rules);
        // Notiser är på för en fil som saknar inställningarna.
        assert!(!c.update_automatically && !Config::default().update_automatically);
        assert!(!c.disable_notifications && !c.disable_approval_notifications);
        assert!(!c.disable_plan_notifications && !c.disable_run_notifications);
        assert_eq!(c.targets[0].daemon_port, 7879);
        assert!(!c.targets[0].sync);
        assert_eq!(c.targets[0].sync_port, 7878);
        assert_eq!(c.target("oracle").unwrap().ssh_host, "opc@vm");
    }

    #[test]
    fn save_and_parse_round_trip() {
        let dir = std::env::temp_dir().join(format!("sc-config-{}", uuid::Uuid::new_v4()));
        let file = dir.join("config.toml");
        let c = Config {
            token: Some("hemlig".into()),
            default_leader: Some("codex".into()),
            chat_zoom: Some(125),
            disable_plan_notifications: true,
            update_automatically: true,
            targets: vec![RemoteTarget {
                name: "vm".into(),
                ssh_host: "h".into(),
                identity_file: None,
                daemon_port: 7879,
                sync: true,
                sync_port: 9901,
                local_port: 0,
                token: None,
            }],
            ..Default::default()
        };
        save_to(&c, &file).unwrap();
        assert_eq!(parse(&std::fs::read_to_string(&file).unwrap()).unwrap(), c);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn account_slug_dir_and_env() {
        assert!(valid_account_slug("work-2"));
        assert!(!valid_account_slug("../bad"));
        assert!(!valid_account_slug(""));
        let id = make_account_id(crate::Provider::Claude, "My Work!", &[]);
        assert_eq!(id, "my-work");
        let existing = vec![AgentAccount {
            id: id.clone(),
            provider: crate::Provider::Claude,
            label: "My Work!".into(),
            target: None,
        }];
        assert_eq!(
            make_account_id(crate::Provider::Claude, "My Work!", &existing),
            "my-work-2"
        );
        let base = Path::new("/tmp/sc-data");
        assert!(account_dir(base, crate::Provider::Codex, "../x").is_none());
        let dir = account_dir(base, crate::Provider::Codex, "work").unwrap();
        assert_eq!(
            account_env(crate::Provider::Codex, &dir),
            vec![("CODEX_HOME".into(), dir.display().to_string())]
        );
        assert_eq!(
            account_env(crate::Provider::Claude, &dir)[0].0,
            "CLAUDE_CONFIG_DIR"
        );
    }

    #[test]
    fn first_start_only_without_config_and_database() {
        let dir = std::env::temp_dir().join(format!("sc-first-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (config, db) = (dir.join("config.toml"), dir.join("simplecoding.db"));
        assert!(is_first_start(Some(&config), &db));
        // En uppgraderad installation har en databas även om den aldrig sparat en config.
        std::fs::write(&db, "").unwrap();
        assert!(!is_first_start(Some(&config), &db));
        std::fs::write(&config, "").unwrap();
        std::fs::remove_file(&db).unwrap();
        assert!(!is_first_start(Some(&config), &db));
        assert!(!is_first_start(None, &db));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_old_config_keeps_its_providers() {
        let c = parse("disabled_providers = [\"codex\"]").unwrap();
        assert!(!c.awaiting_first_provider && c.default_names.is_empty());
        assert!(c.is_provider_added(crate::Provider::Claude));
        assert!(c.is_provider_added(crate::Provider::Antigravity));
        assert!(!c.is_provider_added(crate::Provider::Codex));
        assert!(parse("").unwrap().is_provider_added(crate::Provider::Codex));
    }

    #[test]
    fn first_subscription_is_the_signed_in_default() {
        use crate::Provider as P;
        let mut c = Config {
            awaiting_first_provider: true,
            ..Default::default()
        };
        assert!(P::ALL.iter().all(|&p| !c.is_provider_added(p)));
        // Namnet är valfritt och ingen extra mapp skapas.
        assert_eq!(
            c.add_subscription(P::Codex, " ", None, &[]),
            Ok(Added::Default)
        );
        assert_eq!(c.enabled_providers(), vec![P::Codex]);
        assert!(!c.awaiting_first_provider && c.accounts.is_empty());
        assert_eq!(c.default_leader.as_deref(), Some("codex"));
        assert_eq!(c.default_label(P::Codex), "Codex");
        // Nästa leverantör läggs till, med namn.
        assert_eq!(
            c.add_subscription(P::Claude, "Work", None, &[]),
            Ok(Added::Default)
        );
        assert_eq!(c.enabled_providers(), vec![P::Claude, P::Codex]);
        assert_eq!(c.default_label(P::Claude), "Claude Code · Work");
        // Samma leverantör igen ger en extra inloggning som måste ha ett namn.
        assert!(c.add_subscription(P::Claude, "", None, &[]).is_err());
        assert_eq!(
            c.add_subscription(P::Claude, "Home", Some("vm".into()), &[]),
            Ok(Added::Extra("home".into()))
        );
        assert_eq!(c.accounts.len(), 1);
        assert_eq!(c.accounts[0].target.as_deref(), Some("vm"));
        // En borttagen leverantör går att lägga till igen.
        c.disabled_providers.push(P::Codex);
        assert_eq!(
            c.add_subscription(P::Codex, "", None, &[]),
            Ok(Added::Default)
        );
        assert!(c.is_provider_added(P::Codex));
        let parsed = parse(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert_eq!(parsed, c);
    }

    #[test]
    fn providers_with_chats_stay_when_the_first_is_added() {
        use crate::Provider as P;
        let mut c = Config {
            awaiting_first_provider: true,
            ..Default::default()
        };
        c.add_subscription(P::Codex, "", None, &[P::Claude])
            .unwrap();
        assert_eq!(c.enabled_providers(), vec![P::Claude, P::Codex]);
    }

    #[test]
    fn disabled_providers_round_trip_and_keep_fallback() {
        let mut c = Config {
            disabled_providers: vec![crate::Provider::Codex, crate::Provider::Antigravity],
            ..Default::default()
        };
        assert_eq!(c.enabled_providers(), vec![crate::Provider::Claude]);
        assert!(c.is_provider_enabled(crate::Provider::Claude));
        assert!(!c.is_provider_enabled(crate::Provider::Codex));
        assert!(!c.is_provider_enabled(crate::Provider::Antigravity));
        let parsed = parse(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert_eq!(parsed.disabled_providers, c.disabled_providers);
        // Safety fallback: disabling all three never returns an empty list.
        c.disabled_providers = crate::Provider::ALL.to_vec();
        assert_eq!(c.enabled_providers(), crate::Provider::ALL.to_vec());
    }
}

fn read_targets<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<RemoteTarget>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Targets {
        List(Vec<RemoteTarget>),
        Text(String),
    }
    match Targets::deserialize(d)? {
        Targets::List(mut v) => {
            let mut selected = false;
            for t in &mut v {
                t.sync &= !selected;
                selected |= t.sync;
            }
            Ok(v)
        }
        Targets::Text(text) => targets_from_text(&text).map_err(serde::de::Error::custom),
    }
}
pub fn targets_from_text(text: &str) -> Result<Vec<RemoteTarget>, String> {
    let mut out: Vec<RemoteTarget> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() || parts[0].starts_with('#') {
            continue;
        }
        if parts.len() < 2 || parts.len() > 3 {
            return Err(format!(
                "Line {}: enter `name ssh-host [daemon-port]`",
                n + 1
            ));
        }
        let daemon_port = match parts.get(2) {
            Some(p) => p
                .parse()
                .map_err(|_| format!("Line {}: invalid port {p}", n + 1))?,
            None => 7879,
        };
        if out.iter().any(|t| t.name == parts[0]) {
            return Err(format!("Line {}: duplicate name {}", n + 1, parts[0]));
        }
        out.push(RemoteTarget {
            name: parts[0].into(),
            ssh_host: parts[1].into(),
            identity_file: None,
            daemon_port,
            sync: false,
            sync_port: 7878,
            local_port: 0,
            token: None,
        });
    }
    Ok(out)
}

#[test]
fn migrate_targets() {
    let old = parse("targets = 'build user@build 8000'").unwrap();
    let structured =
        parse("[[targets]]\nname='build'\nssh_host='user@build'\ndaemon_port=8000").unwrap();
    assert_eq!(old, structured);
    assert_eq!(old.targets[0].identity_file, None);
    assert_eq!(parse(&toml::to_string(&old).unwrap()).unwrap(), old);
}

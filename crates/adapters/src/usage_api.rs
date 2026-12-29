//! Kvoten direkt från leverantörernas egna API:er, med CLI:ernas sparade inloggningar.
//! Bara läsning: token förnyas aldrig här, eftersom det kan logga ut CLI:n. Är den för
//! gammal svarar funktionerna `None` och anroparen får fråga CLI:n i stället.
//!
//! Antigravity saknas med flit: Googles API nekar alla som inte utger sig för att vara
//! deras egen klient, så där används `agy usage`.

use sc_core::LimitWindow;
use serde_json::Value;
use std::{path::Path, time::Duration};

pub const CLAUDE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
pub const CLAUDE_BETA: &str = "oauth-2025-04-20";
pub const CODEX_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
/// Sekunder innan ett anrop ger upp.
pub const TIMEOUT: u64 = 6;

fn json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn agent() -> ureq::Agent {
    // Som i mobilappen: ring kräver varken cmake eller nasm för att byggas.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    ureq::Agent::config_builder()
        .https_only(true)
        // Inloggningen ska aldrig följa med till en annan adress.
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(TIMEOUT)))
        .build()
        .into()
}

fn text(result: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Option<String> {
    let mut response = result.ok()?;
    if response.status() != 200 {
        return None;
    }
    response.body_mut().read_to_string().ok()
}

fn known(windows: Vec<LimitWindow>) -> Option<Vec<LimitWindow>> {
    (!windows.is_empty()).then_some(windows)
}

pub fn claude() -> Option<Vec<LimitWindow>> {
    claude_in(None)
}

pub fn claude_in(config_dir: Option<&std::path::Path>) -> Option<Vec<LimitWindow>> {
    let dir = config_dir
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(Into::into))
        .or_else(|| sc_core::config::home_dir().map(|h| h.join(".claude")))?;
    let login = json(&dir.join(".credentials.json"))?;
    let token = login["claudeAiOauth"]["accessToken"].as_str()?;
    let body = text(
        agent()
            .get(CLAUDE_URL)
            .header("Authorization", &format!("Bearer {token}"))
            .header("anthropic-beta", CLAUDE_BETA)
            .call(),
    )?;
    known(crate::parse::claude_api(&body))
}

pub fn codex() -> Option<Vec<LimitWindow>> {
    codex_in(None)
}

pub fn codex_in(codex_home: Option<&std::path::Path>) -> Option<Vec<LimitWindow>> {
    let home = codex_home
        .map(std::path::PathBuf::from)
        .or_else(sc_core::models::codex_home)?;
    let login = json(&home.join("auth.json"))?;
    let token = login["tokens"]["access_token"].as_str()?;
    let account = login["tokens"]["account_id"].as_str()?;
    let body = text(
        agent()
            .get(CODEX_URL)
            .header("Authorization", &format!("Bearer {token}"))
            .header("ChatGPT-Account-Id", account)
            .call(),
    )?;
    known(crate::parse::codex_api(&body))
}

//! CLI model IDs and the labels shown in the desktop and phone pickers.
use crate::Provider;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub type Models = Vec<(String, String)>;

const CLAUDE: &[(&str, &str)] = &[
    ("opus", "Opus (latest)"),
    ("sonnet", "Sonnet (latest)"),
    ("haiku", "Haiku (latest)"),
    ("claude-fable-5-2", "Fable 5.2"),
    ("claude-fable-5-1", "Fable 5.1"),
    ("claude-fable-5", "Fable 5"),
    ("claude-opus-5-6", "Opus 5.6"),
    ("claude-opus-5-5", "Opus 5.5"),
    ("claude-opus-5", "Opus 5"),
    ("claude-opus-4-8", "Opus 4.8"),
    ("claude-opus-4-7", "Opus 4.7"),
    ("claude-opus-4-6", "Opus 4.6"),
    ("claude-sonnet-5-6", "Sonnet 5.6"),
    ("claude-sonnet-5-5", "Sonnet 5.5"),
    ("claude-sonnet-5", "Sonnet 5"),
    ("claude-sonnet-4-6", "Sonnet 4.6"),
    ("claude-haiku-5-5", "Haiku 5.5"),
    ("claude-haiku-4-5", "Haiku 4.5"),
];
const CODEX: &[(&str, &str)] = &[
    ("gpt-6.3-astra", "GPT-6.3 Astra"),
    ("gpt-6.2-astra", "GPT-6.2 Astra"),
    ("gpt-6.2-sol", "GPT-6.2 Sol"),
    ("gpt-6.1-terra", "GPT-6.1 Terra"),
    ("gpt-6.1-sol", "GPT-6.1 Sol"),
    ("gpt-6-astra", "GPT-6 Astra"),
    ("gpt-6-sol", "GPT-6 Sol"),
    ("gpt-6-luna", "GPT-6 Luna"),
    ("gpt-5.6-luna", "GPT-5.6 Luna"),
];
const ANTIGRAVITY: &[(&str, &str)] = &[
    ("gemini-4-neon-high", "Gemini Neon (High)"),
    ("gemini-4-carbon-medium", "Gemini Carbon (Medium)"),
    ("gemini-helium-high", "Gemini Helium (High)"),
];

pub fn defaults(provider: Provider) -> Models {
    let list = match provider {
        Provider::Claude => CLAUDE,
        Provider::Codex => CODEX,
        Provider::Antigravity => ANTIGRAVITY,
    };
    list.iter()
        .map(|&(id, name)| (id.into(), name.into()))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    pub claude: Models,
    pub codex: Models,
    pub antigravity: Models,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            claude: defaults(Provider::Claude),
            codex: defaults(Provider::Codex),
            antigravity: defaults(Provider::Antigravity),
        }
    }
}

impl Catalog {
    pub fn get(&self, provider: Provider) -> &Models {
        match provider {
            Provider::Claude => &self.claude,
            Provider::Codex => &self.codex,
            Provider::Antigravity => &self.antigravity,
        }
    }
}

/// Resonemangsnivåer som respektive CLI tar emot (utan "Default").
pub fn efforts(provider: Provider) -> &'static [&'static str] {
    match provider {
        Provider::Claude => &["low", "medium", "high", "xhigh", "max"],
        Provider::Codex => &["minimal", "low", "medium", "high", "xhigh"],
        Provider::Antigravity => &["low", "medium", "high", "xhigh", "max"],
    }
}

/// Default is first and Custom is last, including for unknown saved IDs.
pub fn index(list: &[(String, String)], id: &str) -> usize {
    if id.is_empty() {
        0
    } else {
        1 + list.iter().position(|(i, _)| i == id).unwrap_or(list.len())
    }
}

/// Modellens namn för visning: katalogens, annars härlett ur ID:t.
pub fn display_name(list: &[(String, String)], id: &str) -> String {
    let find = |id: &str| list.iter().find(|(i, _)| i == id).map(|(_, n)| n.clone());
    if let Some(name) = find(id) {
        return name;
    }
    // `[1m]`: samma modell med en miljon tokens kontext.
    let (id, long) = match id.strip_suffix("[1m]") {
        Some(id) => (id, " (1M)"),
        None => (id, ""),
    };
    let dated = |d: &str| d.len() == 8 && d.bytes().all(|c| c.is_ascii_digit());
    let id = match id.rsplit_once('-') {
        Some((base, date)) if dated(date) => base,
        _ => id,
    };
    let name = find(id)
        .or_else(|| claude_name(id))
        .or_else(|| gpt_name(id))
        .unwrap_or_else(|| id.to_owned());
    name + long
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// `claude-opus-5-6` eller `claude-3-5-sonnet`.
fn claude_name(id: &str) -> Option<String> {
    let (numbers, words): (Vec<&str>, Vec<&str>) = id
        .strip_prefix("claude-")?
        .split('-')
        .partition(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()));
    match words.as_slice() {
        [family] if !numbers.is_empty() => {
            Some(format!("{} {}", capitalized(family), numbers.join(".")))
        }
        _ => None,
    }
}

fn gpt_name(id: &str) -> Option<String> {
    let mut parts = id.strip_prefix("gpt-")?.split('-');
    let mut name = format!("GPT-{}", parts.next()?);
    for part in parts {
        name.push(' ');
        name.push_str(&capitalized(part));
    }
    Some(name)
}

/// Tab-separated output of `agy models`.
pub fn parse_models(text: &str) -> Models {
    text.lines()
        .filter_map(|l| l.trim().split_once('\t'))
        .filter(|(id, name)| !id.is_empty() && !name.is_empty())
        .map(|(i, n)| (i.into(), n.into()))
        .collect()
}

/// `$CODEX_HOME`, annars `~/.codex`.
pub fn codex_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::config::home_dir().map(|p| p.join(".codex")))
}

pub fn codex_models() -> Models {
    read_codex_cache(codex_home().as_deref())
}

/// Resonemangsnivån Codex använder för modellen när ingen är vald.
pub fn codex_default_effort(model: &str) -> Option<String> {
    let bytes = std::fs::read(codex_home()?.join("models_cache.json")).ok()?;
    default_effort_in(&bytes, model)
}

fn default_effort_in(bytes: &[u8], model: &str) -> Option<String> {
    let cache: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    cache["models"]
        .as_array()?
        .iter()
        .find(|m| m["slug"] == model)?["default_reasoning_level"]
        .as_str()
        .filter(|e| !e.is_empty())
        .map(str::to_owned)
}

fn read_codex_cache(home: Option<&Path>) -> Models {
    home.and_then(|dir| std::fs::read(dir.join("models_cache.json")).ok())
        .and_then(|bytes| parse_codex_cache(&bytes))
        .unwrap_or_else(|| defaults(Provider::Codex))
}

fn parse_codex_cache(bytes: &[u8]) -> Option<Models> {
    #[derive(Deserialize)]
    struct Cache {
        models: Vec<Entry>,
    }
    #[derive(Deserialize)]
    struct Entry {
        slug: String,
        display_name: String,
        visibility: String,
    }
    let cache: Cache = serde_json::from_slice(bytes).ok()?;
    let list: Models = cache
        .models
        .into_iter()
        .filter(|m| {
            m.visibility == "list" && !m.slug.trim().is_empty() && !m.display_name.trim().is_empty()
        })
        .map(|m| {
            let name = m.display_name.trim();
            let label = match name.strip_prefix("GPT-").and_then(|s| s.split_once('-')) {
                Some((version, suffix)) if version.starts_with(|c: char| c.is_ascii_digit()) => {
                    format!("GPT-{version} {suffix}")
                }
                _ => name.to_owned(),
            };
            (m.slug, label)
        })
        .collect();
    (!list.is_empty()).then_some(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_models_and_picker_order() {
        let catalog = Catalog::default();
        let list = catalog.get(Provider::Claude);
        assert_eq!(list.len(), 18);
        assert_eq!(index(list, ""), 0);
        for (i, id) in ["opus", "sonnet", "haiku", "claude-fable-5-2"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(index(list, id), i + 1);
        }
        assert_eq!(list[3].1, "Fable 5.2");
        assert_eq!(index(list, "claude-opus-5-5"), 8);
        assert_eq!(index(list, "claude-haiku-4-5"), 18);
        assert_eq!(index(list, "legacy"), 19);
        assert_eq!(catalog.codex.len(), 9);
        assert_eq!(catalog.antigravity.len(), 3);
        assert_eq!(
            parse_models("Fetching...\nx\tFriendly\r\n"),
            vec![("x".into(), "Friendly".into())]
        );
    }

    #[test]
    fn model_ids_become_names() {
        let list = defaults(Provider::Claude);
        for (id, name) in [
            ("claude-opus-5-6", "Opus 5.6"),
            ("opus", "Opus (latest)"),
            ("claude-haiku-4-5-20251001", "Haiku 4.5"),
            ("claude-opus-5-6[1m]", "Opus 5.6 (1M)"),
            ("claude-sonnet-7-1", "Sonnet 7.1"),
            ("claude-3-5-sonnet-20241022", "Sonnet 3.5"),
            ("gpt-7-nova", "GPT-7 Nova"),
            ("something-else", "something-else"),
            ("claude-", "claude-"),
        ] {
            assert_eq!(display_name(&list, id), name, "{id}");
        }
    }

    #[test]
    fn codex_default_effort_comes_from_the_models_entry() {
        let cache = br#"{"models":[{"slug":"a","default_reasoning_level":"low"},{"slug":"b"}]}"#;
        assert_eq!(default_effort_in(cache, "a").as_deref(), Some("low"));
        assert_eq!(default_effort_in(cache, "b"), None);
        assert_eq!(default_effort_in(cache, "c"), None);
        assert_eq!(default_effort_in(b"broken", "a"), None);
    }

    #[test]
    fn codex_visibility_order_and_labels() {
        let cache = br#"{"models":[
            {"slug":"z","display_name":"GPT-6.2-Sol","visibility":"list","priority":2},
            {"slug":"hidden","display_name":"Hidden","visibility":"hide"},
            {"slug":"a","display_name":"GPT-6.1 Terra","visibility":"list","priority":1}
        ]}"#;
        assert_eq!(
            parse_codex_cache(cache).unwrap(),
            vec![
                ("z".into(), "GPT-6.2 Sol".into()),
                ("a".into(), "GPT-6.1 Terra".into())
            ]
        );
    }

    #[test]
    fn codex_falls_back_without_a_usable_cache() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let fallback = defaults(Provider::Codex);
        assert_eq!(read_codex_cache(Some(&dir)), fallback);
        for content in [
            "",
            "invalid",
            "{}",
            r#"{"models":[]}"#,
            r#"{"models":[{"slug":"x","display_name":"X","visibility":"hidden"}]}"#,
        ] {
            std::fs::write(dir.join("models_cache.json"), content).unwrap();
            assert_eq!(read_codex_cache(Some(&dir)), fallback);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

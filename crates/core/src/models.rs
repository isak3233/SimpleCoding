//! CLI model IDs and the labels shown in the desktop and phone pickers.
use crate::Provider;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub type Models = Vec<(String, String)>;
pub type ModelEfforts = std::collections::BTreeMap<String, Vec<String>>;

const EFFORT_ORDER: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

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
    ("gemini-4-neon", "Gemini Neon"),
    ("gemini-4-carbon", "Gemini Carbon"),
    ("gemini-helium", "Gemini Helium"),
    ("gemini-4-hydrogen", "Gemini Hydrogen"),
    ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
    ("gemini-pro-orchestrator", "Orchestrator (Carbon)"),
    ("claude-opus-5-5", "Claude Opus 5.5"),
    ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
];

pub fn default_agy_efforts() -> ModelEfforts {
    let levels = |xs: &[&str]| xs.iter().map(|&s| s.to_string()).collect();
    ModelEfforts::from([
        (
            "gemini-4-neon".into(),
            levels(&["low", "medium", "high", "xhigh"]),
        ),
        ("gemini-4-carbon".into(), levels(&["low", "medium", "high"])),
        (
            "gemini-helium".into(),
            levels(&["low", "medium", "high", "xhigh"]),
        ),
        (
            "gemini-4-hydrogen".into(),
            levels(&["low", "medium", "high", "xhigh"]),
        ),
        ("gemini-pro-orchestrator-neon".into(), Vec::new()),
        ("gemini-pro-orchestrator".into(), Vec::new()),
        ("claude-opus-5-5".into(), levels(&["low", "medium", "high"])),
        (
            "claude-sonnet-5-5".into(),
            levels(&["low", "medium", "high"]),
        ),
    ])
}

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
    #[serde(default)]
    pub antigravity_efforts: ModelEfforts,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            claude: defaults(Provider::Claude),
            codex: defaults(Provider::Codex),
            antigravity: defaults(Provider::Antigravity),
            antigravity_efforts: default_agy_efforts(),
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

    pub fn efforts_for(&self, provider: Provider, model: Option<&str>) -> Vec<String> {
        match provider {
            Provider::Claude | Provider::Codex => {
                efforts(provider).iter().map(|&e| e.to_string()).collect()
            }
            Provider::Antigravity => agy_model_efforts(&self.antigravity_efforts, model),
        }
    }

    pub fn normalize_antigravity(&mut self) {
        let models = std::mem::take(&mut self.antigravity);
        let efforts = std::mem::take(&mut self.antigravity_efforts);
        let (models, efforts) = normalize_agy_models(models, efforts);
        self.antigravity = models;
        self.antigravity_efforts = efforts;
    }
}

/// Resonemangsnivåer som respektive CLI tar emot (utan "Default").
pub fn efforts(provider: Provider) -> &'static [&'static str] {
    match provider {
        Provider::Claude => &["low", "medium", "high", "xhigh", "max"],
        Provider::Codex => &["minimal", "low", "medium", "high", "xhigh"],
        Provider::Antigravity => &["low", "medium", "high", "xhigh"],
    }
}

/// Splits an Antigravity model ID with an embedded effort suffix (e.g. `gemini-4-neon-high`).
pub fn split_agy_model_id(id: &str) -> (&str, Option<&str>) {
    for &level in EFFORT_ORDER {
        if id.len() > level.len() + 1 {
            let split = id.len() - level.len() - 1;
            if id.is_char_boundary(split)
                && id.as_bytes()[split] == b'-'
                && id[split + 1..].eq_ignore_ascii_case(level)
            {
                let base = &id[..split];
                if !base.is_empty() {
                    return (base, Some(level));
                }
            }
        }
    }
    (id, None)
}

/// Splits a display label like `Gemini Neon (High)` into `(base_label, Some("high"))`.
pub fn split_agy_label(label: &str) -> (&str, Option<String>) {
    if let Some((model, rest)) = label.rsplit_once(" (")
        && let Some(effort) = rest.strip_suffix(')')
    {
        let effort = effort.to_ascii_lowercase();
        if EFFORT_ORDER.contains(&effort.as_str()) {
            return (model, Some(effort));
        }
    }
    (label, None)
}

/// Supported reasoning efforts for an Antigravity model (empty if the model does not accept `--effort`).
pub fn agy_model_efforts(efforts_map: &ModelEfforts, model: Option<&str>) -> Vec<String> {
    let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) else {
        return efforts(Provider::Antigravity)
            .iter()
            .map(|&e| e.to_string())
            .collect();
    };
    let (base, _) = split_agy_model_id(model);
    if let Some(list) = efforts_map.get(base) {
        return list.clone();
    }
    if let Some(list) = default_agy_efforts().get(base) {
        return list.clone();
    }
    if base.to_ascii_lowercase().contains("orchestrator") {
        return Vec::new();
    }
    efforts(Provider::Antigravity)
        .iter()
        .map(|&e| e.to_string())
        .collect()
}

/// Default is first and Custom is last, including for unknown saved IDs.
pub fn index(list: &[(String, String)], id: &str) -> usize {
    if id.is_empty() {
        0
    } else if let Some(pos) = list.iter().position(|(i, _)| i == id) {
        1 + pos
    } else {
        let (base, suffix) = split_agy_model_id(id);
        if suffix.is_some()
            && let Some(pos) = list.iter().position(|(i, _)| i == base)
        {
            return 1 + pos;
        }
        1 + list.len()
    }
}

/// Modellens namn för visning: katalogens, annars härlett ur ID:t.
pub fn display_name(list: &[(String, String)], id: &str) -> String {
    let find = |id: &str| list.iter().find(|(i, _)| i == id).map(|(_, n)| n.clone());
    if let Some(name) = find(id) {
        return name;
    }
    let (agy_base, agy_effort) = split_agy_model_id(id);
    if let Some(eff) = agy_effort
        && let Some(name) = find(agy_base)
    {
        return format!("{name} ({})", capitalized(eff));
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

/// Splits an Antigravity `(model, effort)` choice so embedded effort suffixes never duplicate or conflict.
pub fn split_agy_choice(
    provider: Provider,
    model: Option<String>,
    effort: Option<String>,
) -> (Option<String>, Option<String>) {
    if provider == Provider::Antigravity
        && let Some(m) = model
    {
        let (base, embedded) = split_agy_model_id(&m);
        if let Some(eff) = embedded {
            return (Some(base.to_string()), effort.or_else(|| Some(eff.into())));
        }
        return (Some(m), effort);
    }
    (model, effort)
}

/// Normalizes an Antigravity model list and effort map into deduplicated base models and ordered efforts.
pub fn normalize_agy_models(
    raw_models: Models,
    existing_efforts: ModelEfforts,
) -> (Models, ModelEfforts) {
    let mut models: Models = Vec::new();
    let mut efforts_map = ModelEfforts::new();
    for (id, name) in raw_models {
        if id.is_empty() || name.is_empty() {
            continue;
        }
        let (base_id, id_effort) = split_agy_model_id(&id);
        let (base_label, label_effort) = split_agy_label(&name);
        let entry = efforts_map.entry(base_id.to_string()).or_default();
        if let Some(eff) = id_effort {
            let eff = label_effort.unwrap_or_else(|| eff.to_ascii_lowercase());
            if !entry.iter().any(|e| e == &eff) {
                entry.push(eff);
            }
        }
        if let Some(extra) = existing_efforts.get(&id) {
            for e in extra {
                let lower = e.to_ascii_lowercase();
                if !entry.iter().any(|x| x == &lower) {
                    entry.push(lower);
                }
            }
        }
        if id != base_id
            && let Some(extra) = existing_efforts.get(base_id)
        {
            for e in extra {
                let lower = e.to_ascii_lowercase();
                if !entry.iter().any(|x| x == &lower) {
                    entry.push(lower);
                }
            }
        }
        if !models.iter().any(|(i, _)| i == base_id) {
            let label = if id_effort.is_some() && !base_label.is_empty() {
                base_label
            } else {
                name.as_str()
            };
            models.push((base_id.to_string(), label.to_string()));
        }
    }
    let rank = |e: &str| EFFORT_ORDER.iter().position(|&x| x == e).unwrap_or(99);
    for list in efforts_map.values_mut() {
        list.sort_by_key(|e| rank(e));
        list.dedup();
    }
    (models, efforts_map)
}

/// Tab-separated output of `agy models`, split into deduplicated base models and their supported efforts.
pub fn parse_agy_models(text: &str) -> (Models, ModelEfforts) {
    let raw: Models = text
        .lines()
        .filter_map(|line| {
            let (id, name) = line.trim().split_once('\t')?;
            (!id.is_empty() && !name.is_empty()).then(|| (id.to_string(), name.to_string()))
        })
        .collect();
    normalize_agy_models(raw, ModelEfforts::new())
}

/// Tab-separated output of `agy models`, deduplicated to base models.
pub fn parse_models(text: &str) -> Models {
    parse_agy_models(text).0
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
        assert_eq!(catalog.antigravity.len(), 8);
        assert_eq!(
            parse_models("Fetching...\nx\tFriendly\r\n"),
            vec![("x".into(), "Friendly".into())]
        );
    }

    #[test]
    fn agy_models_split_base_and_efforts() {
        let raw = "\
Fetching available models...
gemini-4-neon-high\tGemini Neon (High)
gemini-4-neon-xhigh\tGemini Neon (XHigh)
gemini-4-neon-low\tGemini Neon (Low)
gemini-4-neon-medium\tGemini Neon (Medium)
gemini-4-carbon-high\tGemini Carbon (High)
gemini-4-carbon-low\tGemini Carbon (Low)
gemini-pro-orchestrator-neon\tOrchestrator (Neon)
claude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)
claude-sonnet-5-5-low\tClaude Sonnet 5.5 (Low)
";
        let (models, efforts_map) = parse_agy_models(raw);
        assert_eq!(
            models,
            vec![
                ("gemini-4-neon".into(), "Gemini Neon".into()),
                ("gemini-4-carbon".into(), "Gemini Carbon".into()),
                (
                    "gemini-pro-orchestrator-neon".into(),
                    "Orchestrator (Neon)".into()
                ),
                ("claude-sonnet-5-5".into(), "Claude Sonnet 5.5".into()),
            ]
        );
        assert_eq!(
            agy_model_efforts(&efforts_map, Some("gemini-4-neon")),
            ["low", "medium", "high", "xhigh"]
        );
        assert_eq!(
            agy_model_efforts(&efforts_map, Some("gemini-4-neon-high")),
            ["low", "medium", "high", "xhigh"]
        );
        assert_eq!(
            agy_model_efforts(&efforts_map, Some("gemini-4-carbon")),
            ["low", "high"]
        );
        assert!(agy_model_efforts(&efforts_map, Some("gemini-pro-orchestrator-neon")).is_empty());
        assert!(agy_model_efforts(&efforts_map, Some("unknown-orchestrator")).is_empty());
        assert_eq!(
            agy_model_efforts(&efforts_map, None),
            ["low", "medium", "high", "xhigh"]
        );
        // Legacy suffixed ID still finds the base model in index and keeps effort in display_name.
        assert_eq!(index(&models, "gemini-4-neon-high"), 1);
        assert_eq!(index(&models, "legacy"), 5);
        assert_eq!(
            display_name(&models, "gemini-4-neon-high"),
            "Gemini Neon (High)"
        );
        assert_eq!(display_name(&models, "gemini-4-neon"), "Gemini Neon");
        assert_eq!(
            split_agy_model_id("gemini-4-neon-xhigh"),
            ("gemini-4-neon", Some("xhigh"))
        );
        assert_eq!(
            split_agy_model_id("gemini-pro-orchestrator-neon"),
            ("gemini-pro-orchestrator-neon", None)
        );
        assert_eq!(
            split_agy_label("Gemini Neon (High)"),
            ("Gemini Neon", Some("high".into()))
        );
        assert_eq!(
            split_agy_label("Orchestrator (Neon)"),
            ("Orchestrator (Neon)", None)
        );
        // Older catalog JSON without antigravity_efforts still deserializes cleanly.
        let old = r#"{"claude":[],"codex":[],"antigravity":[]}"#;
        let parsed: Catalog = serde_json::from_str(old).unwrap();
        assert!(parsed.antigravity_efforts.is_empty());

        // normalize_antigravity splits raw legacy daemon lists into base models + efforts.
        let mut legacy = Catalog {
            antigravity: vec![
                ("gemini-4-neon-high".into(), "Gemini Neon (High)".into()),
                ("gemini-4-neon-medium".into(), "Gemini Neon (Medium)".into()),
                (
                    "gemini-pro-orchestrator-neon".into(),
                    "Orchestrator (Neon)".into(),
                ),
            ],
            antigravity_efforts: ModelEfforts::new(),
            ..Default::default()
        };
        legacy.normalize_antigravity();
        assert_eq!(
            legacy.antigravity,
            [
                ("gemini-4-neon".into(), "Gemini Neon".into()),
                (
                    "gemini-pro-orchestrator-neon".into(),
                    "Orchestrator (Neon)".into(),
                ),
            ]
        );
        assert_eq!(
            legacy.efforts_for(Provider::Antigravity, Some("gemini-4-neon")),
            ["medium", "high"]
        );
        assert!(
            legacy
                .efforts_for(Provider::Antigravity, Some("gemini-pro-orchestrator-neon"))
                .is_empty()
        );
        assert_eq!(
            split_agy_choice(
                Provider::Antigravity,
                Some("gemini-4-neon-high".into()),
                None
            ),
            (Some("gemini-4-neon".into()), Some("high".into()))
        );
        assert_eq!(
            split_agy_choice(
                Provider::Antigravity,
                Some("gemini-4-neon-high".into()),
                Some("low".into())
            ),
            (Some("gemini-4-neon".into()), Some("low".into()))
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

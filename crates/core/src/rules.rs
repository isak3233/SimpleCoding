//! Agenternas regelfiler (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`) för datorn, VM:en och
//! telefonen.
//!
//! Över protokollet går aldrig en sökväg till en fil, bara ett [`RuleFile`] ur en fast lista
//! (och för extra konton en kontrollerad kontonamnsdel). Vilken fil det blir bestämmer
//! värden själv. Alla skrivningar är atomiska och kräver att filen ser ut som när den lästes.
//!
//! Vilka filer agenterna läser är kontrollerat mot Claude Code 2.1.358, codex-cli 0.180.0
//! och agy 1.6.6, se `docs/RULES.md`.

use crate::{Provider, config};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

/// Största regelfil som går att läsa och spara, som för workflows.
pub const MAX_BYTES: usize = crate::workflows::MAX_BYTES;

/// Antigravity klipper en regelfil efter så här många byte.
const AGY_LIMIT: usize = 24_000;
/// Codex slutar läsa regelfiler efter så här många byte (`project_doc_max_bytes`).
const CODEX_LIMIT: usize = 32 * 1024;

/// Visas när en äldre daemon eller dator inte kan regelfiler.
pub const UPDATE_VM: &str = "Update the agent service on the VM to edit agent rules.";
pub const UPDATE_COMPUTER: &str =
    "Update SimpleCoding on the computer (and the agent service on the VM) to edit agent rules.";
pub const CHANGED: &str = "The file changed on disk since you opened it. Nothing was overwritten.";
pub const PHONE_OFF: &str = "Editing agent rules from the phone is off on this computer. Turn on \
     'Allow editing agent rules from the phone' in Settings there.";

/// Bara en skrivning åt gången, så att jämförelsen och bytet hör ihop.
static WRITE: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleFile {
    ClaudeGlobal,
    ClaudeProject,
    ClaudeProjectDir,
    ClaudeLocal,
    CodexGlobal,
    CodexGlobalOverride,
    /// `<projekt>/AGENTS.md`: Codex och Antigravity, och Claude om `CLAUDE.md` saknas.
    AgentsProject,
    AgentsProjectOverride,
    GeminiGlobal,
    GeminiGlobalAgents,
    GeminiConfig,
    GeminiConfigAgents,
    GeminiProject,
    GeminiProjectDir,
    AgentsProjectDir,
}

impl RuleFile {
    /// I den ordning de visas.
    pub const ALL: [RuleFile; 15] = [
        RuleFile::ClaudeGlobal,
        RuleFile::ClaudeProject,
        RuleFile::ClaudeProjectDir,
        RuleFile::ClaudeLocal,
        RuleFile::CodexGlobal,
        RuleFile::CodexGlobalOverride,
        RuleFile::AgentsProject,
        RuleFile::AgentsProjectOverride,
        RuleFile::GeminiGlobal,
        RuleFile::GeminiProject,
        RuleFile::GeminiGlobalAgents,
        RuleFile::GeminiConfig,
        RuleFile::GeminiConfigAgents,
        RuleFile::GeminiProjectDir,
        RuleFile::AgentsProjectDir,
    ];

    pub fn id(self) -> &'static str {
        match self {
            RuleFile::ClaudeGlobal => "claude_global",
            RuleFile::ClaudeProject => "claude_project",
            RuleFile::ClaudeProjectDir => "claude_project_dir",
            RuleFile::ClaudeLocal => "claude_local",
            RuleFile::CodexGlobal => "codex_global",
            RuleFile::CodexGlobalOverride => "codex_global_override",
            RuleFile::AgentsProject => "agents_project",
            RuleFile::AgentsProjectOverride => "agents_project_override",
            RuleFile::GeminiGlobal => "gemini_global",
            RuleFile::GeminiGlobalAgents => "gemini_global_agents",
            RuleFile::GeminiConfig => "gemini_config",
            RuleFile::GeminiConfigAgents => "gemini_config_agents",
            RuleFile::GeminiProject => "gemini_project",
            RuleFile::GeminiProjectDir => "gemini_project_dir",
            RuleFile::AgentsProjectDir => "agents_project_dir",
        }
    }

    pub fn from_id(id: &str) -> Option<RuleFile> {
        RuleFile::ALL.into_iter().find(|f| f.id() == id)
    }

    pub fn is_global(self) -> bool {
        matches!(
            self,
            RuleFile::ClaudeGlobal
                | RuleFile::CodexGlobal
                | RuleFile::CodexGlobalOverride
                | RuleFile::GeminiGlobal
                | RuleFile::GeminiGlobalAgents
                | RuleFile::GeminiConfig
                | RuleFile::GeminiConfigAgents
        )
    }

    /// Vilka agenter som visar filen.
    pub fn agents(self) -> &'static [Provider] {
        match self {
            RuleFile::ClaudeGlobal
            | RuleFile::ClaudeProject
            | RuleFile::ClaudeProjectDir
            | RuleFile::ClaudeLocal => &[Provider::Claude],
            RuleFile::CodexGlobal
            | RuleFile::CodexGlobalOverride
            | RuleFile::AgentsProjectOverride => &[Provider::Codex],
            RuleFile::AgentsProject => &[Provider::Codex, Provider::Antigravity],
            _ => &[Provider::Antigravity],
        }
    }

    /// Sökvägen under agentens mapp (globala) eller projektet, `/` som avskiljare.
    pub fn relative(self) -> &'static str {
        match self {
            RuleFile::ClaudeGlobal | RuleFile::ClaudeProject => "CLAUDE.md",
            RuleFile::ClaudeProjectDir => ".claude/CLAUDE.md",
            RuleFile::ClaudeLocal => "CLAUDE.local.md",
            RuleFile::CodexGlobal | RuleFile::AgentsProject | RuleFile::GeminiGlobalAgents => {
                "AGENTS.md"
            }
            RuleFile::CodexGlobalOverride | RuleFile::AgentsProjectOverride => "AGENTS.override.md",
            RuleFile::GeminiGlobal | RuleFile::GeminiProject => "GEMINI.md",
            RuleFile::GeminiConfig => "config/GEMINI.md",
            RuleFile::GeminiConfigAgents => "config/AGENTS.md",
            RuleFile::GeminiProjectDir => ".agents/GEMINI.md",
            RuleFile::AgentsProjectDir => ".agents/AGENTS.md",
        }
    }

    /// Filer som visas även när de saknas. Övriga visas bara om de finns eller om
    /// användaren ber om alla.
    pub fn is_main(self) -> bool {
        matches!(
            self,
            RuleFile::ClaudeGlobal
                | RuleFile::ClaudeProject
                | RuleFile::CodexGlobal
                | RuleFile::AgentsProject
                | RuleFile::GeminiGlobal
                | RuleFile::GeminiProject
        )
    }

    /// En mening om hur filen används.
    pub fn hint(self) -> &'static str {
        match self {
            RuleFile::ClaudeGlobal => "Claude reads this in every project.",
            RuleFile::ClaudeProject => "Claude reads this in this project.",
            RuleFile::ClaudeProjectDir => "Read together with the project's CLAUDE.md.",
            RuleFile::ClaudeLocal => {
                "Your private notes for this project, read after CLAUDE.md. Keep it out of Git."
            }
            RuleFile::CodexGlobal => "Codex reads this in every project.",
            RuleFile::CodexGlobalOverride => {
                "While it has text, Codex reads it instead of AGENTS.md."
            }
            RuleFile::AgentsProject => {
                "Shared: Codex and Antigravity read it. Claude only if the project has no CLAUDE.md."
            }
            RuleFile::AgentsProjectOverride => {
                "While it has text, Codex reads it instead of AGENTS.md."
            }
            RuleFile::GeminiGlobal => "Antigravity reads this in every project.",
            RuleFile::GeminiGlobalAgents => "Antigravity reads this together with GEMINI.md.",
            RuleFile::GeminiConfig | RuleFile::GeminiConfigAgents => {
                "Antigravity also reads this in every project."
            }
            RuleFile::GeminiProject => "Antigravity reads this in this project.",
            RuleFile::GeminiProjectDir | RuleFile::AgentsProjectDir => {
                "Antigravity also reads this in this project."
            }
        }
    }

    /// Varning om agenten inte läser hela filen.
    pub fn size_warning(self, bytes: usize) -> Option<&'static str> {
        if self.agents().contains(&Provider::Antigravity) && bytes > AGY_LIMIT {
            Some("Antigravity cuts off rule files after 24,000 bytes.")
        } else if self.agents().contains(&Provider::Codex) && bytes > CODEX_LIMIT {
            Some("Codex stops reading rule files after 32 KB in total.")
        } else {
            None
        }
    }
}

/// Var agenternas globala filer finns på en värd.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roots {
    /// `CLAUDE_CONFIG_DIR` eller `~/.claude`.
    pub claude: PathBuf,
    /// `CODEX_HOME` eller `~/.codex`.
    pub codex: PathBuf,
    /// `~/.gemini`.
    pub gemini: PathBuf,
    /// `<data_dir>/accounts`, extra kontons egna mappar.
    pub accounts: PathBuf,
    /// Sparade förlorar-versioner. Ingen agent läser den mappen.
    pub copies: PathBuf,
}

impl Roots {
    pub fn from_env() -> Option<Roots> {
        // CLI:erna använder profilmappen på Windows, inte en `HOME` från t.ex. Git Bash.
        let home = if cfg!(windows) {
            std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .or_else(config::home_dir)?
        } else {
            config::home_dir()?
        };
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Some(Roots {
            claude: var("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
            codex: var("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
            gemini: home.join(".gemini"),
            accounts: crate::data_dir().join("accounts"),
            copies: config::path()?.parent()?.join("rule-copies"),
        })
    }

    /// Allt under en mapp, för tester och skärmbilder.
    pub fn under(dir: &Path) -> Roots {
        Roots {
            claude: dir.join(".claude"),
            codex: dir.join(".codex"),
            gemini: dir.join(".gemini"),
            accounts: dir.join("accounts"),
            copies: dir.join("rule-copies"),
        }
    }

    /// Mappen för en global fil. Extra konton har egna mappar, se `config::account_env`.
    fn global(&self, file: RuleFile, account: Option<&str>) -> Result<PathBuf, String> {
        let provider = file.agents()[0];
        let Some(account) = account else {
            return Ok(match provider {
                Provider::Claude => self.claude.clone(),
                Provider::Codex => self.codex.clone(),
                Provider::Antigravity => self.gemini.clone(),
            });
        };
        if !config::valid_account_slug(account) {
            return Err("Unknown account.".into());
        }
        let dir = self.accounts.join(provider.id()).join(account);
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return Err(
                "This subscription has no folder on this machine yet. Log in first.".into(),
            );
        }
        Ok(match provider {
            Provider::Antigravity => dir.join(".gemini"),
            _ => dir,
        })
    }

    /// Extra konton som har en mapp här.
    fn account_dirs(&self) -> Vec<(Provider, String)> {
        let mut out = Vec::new();
        for provider in Provider::ALL {
            let mut ids: Vec<String> = std::fs::read_dir(self.accounts.join(provider.id()))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|id| config::valid_account_slug(id))
                .collect();
            ids.sort();
            out.extend(ids.into_iter().map(|id| (provider, id)));
        }
        out
    }
}

/// Vilken fil det gäller. Projektet anges separat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleId {
    pub file: RuleFile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl From<RuleFile> for RuleId {
    fn from(file: RuleFile) -> Self {
        RuleId {
            file,
            account: None,
        }
    }
}

/// Filens sökväg, efter att länkar ut ur mappen har avvisats.
pub fn path_for(roots: &Roots, id: &RuleId, project: Option<&Path>) -> Result<PathBuf, String> {
    let base = if id.file.is_global() {
        roots.global(id.file, id.account.as_deref())?
    } else {
        if id.account.is_some() {
            return Err("Project files do not belong to an account.".into());
        }
        let project = project.ok_or("Choose a project first.")?;
        if !project.is_absolute() || !project.is_dir() {
            return Err("The project folder does not exist.".into());
        }
        project.to_path_buf()
    };
    let relative = id.file.relative();
    let path = relative
        .split('/')
        .fold(base.clone(), |p, part| p.join(part));
    check_inside(&base, &path)?;
    Ok(path)
}

/// Nekar en fil som är en länk, och en undermapp som leder ut ur `base`. Att `base` själv
/// är en länk (t.ex. `~/.claude` i dotfiles) är användarens eget val.
fn check_inside(base: &Path, path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err("This file is a link. Edit it outside SimpleCoding.".into());
        }
        Ok(meta) if !meta.is_file() => return Err("This is not a regular file.".into()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Could not open the file: {e}")),
    }
    let Some(parent) = path.parent().filter(|p| *p != base) else {
        return Ok(());
    };
    match std::fs::symlink_metadata(parent) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Could not open the folder: {e}")),
        Ok(_) => {
            let inside = std::fs::canonicalize(parent)
                .and_then(|p| Ok(p.starts_with(std::fs::canonicalize(base)?)))
                .map_err(|e| format!("Could not open the folder: {e}"))?;
            if inside {
                Ok(())
            } else {
                Err("The folder is a link that leads outside. Edit it outside SimpleCoding.".into())
            }
        }
    }
}

/// En filversion: ändras när innehållet (även radslut och BOM) ändras.
pub fn version(bytes: &[u8]) -> String {
    Uuid::new_v5(&Uuid::NAMESPACE_OID, bytes)
        .simple()
        .to_string()
}

const BOM: &[u8] = b"\xef\xbb\xbf";

/// Texten med `\n` som radslut och utan BOM.
pub fn normalize(text: &str) -> String {
    text.strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n")
}

/// Ger `text` samma radslut och BOM som `old`.
fn restyle(text: &str, old: Option<&[u8]>) -> Vec<u8> {
    let text = normalize(text);
    let Some(old) = old else {
        return text.into_bytes();
    };
    let crlf = old.windows(2).filter(|w| w == b"\r\n").count();
    let lf = old.iter().filter(|b| **b == b'\n').count();
    let text = if crlf > 0 && crlf * 2 >= lf {
        text.replace('\n', "\r\n")
    } else {
        text
    };
    let mut out = if old.starts_with(BOM) {
        BOM.to_vec()
    } else {
        Vec::new()
    };
    out.extend_from_slice(text.as_bytes());
    out
}

/// Filens byte, `None` om den saknas.
fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Could not read the file: {e}")),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Could not read the file: {e}"))?;
    if bytes.len() > MAX_BYTES {
        return Err(too_large());
    }
    Ok(Some(bytes))
}

fn too_large() -> String {
    format!(
        "The file is larger than {} KB and cannot be edited here.",
        MAX_BYTES / 1024
    )
}

/// En regelfil på disk.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleText {
    /// Med `\n` som radslut. Tom om filen saknas.
    #[serde(default)]
    pub content: String,
    /// `None` = filen finns inte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

fn text_of(bytes: Option<Vec<u8>>) -> Result<RuleText, String> {
    let Some(bytes) = bytes else {
        return Ok(RuleText::default());
    };
    let version = Some(version(&bytes));
    let text = String::from_utf8(bytes)
        .map_err(|_| "The file is not UTF-8 text and cannot be edited here.".to_string())?;
    Ok(RuleText {
        content: normalize(&text),
        version,
    })
}

pub fn read(roots: &Roots, id: &RuleId, project: Option<&Path>) -> Result<RuleText, String> {
    text_of(read_bytes(&path_for(roots, id, project)?)?)
}

/// Varför en skrivning inte blev av.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// Filen ser inte längre ut som när den lästes.
    Changed,
    Failed(String),
}

impl From<String> for WriteError {
    fn from(message: String) -> Self {
        WriteError::Failed(message)
    }
}

impl WriteError {
    pub fn message(&self) -> String {
        match self {
            WriteError::Changed => CHANGED.into(),
            WriteError::Failed(message) => message.clone(),
        }
    }
}

/// Byter ut filen i ett steg, så att den aldrig ligger halvskriven.
fn replace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let fail = |e: std::io::Error| format!("Could not save the file: {e}");
    let dir = path.parent().ok_or("Could not save the file.")?;
    std::fs::create_dir_all(dir).map_err(fail)?;
    let old = std::fs::metadata(path).ok();
    // Ett namnbyte skulle annars gå förbi en skrivskyddad fil.
    if old.as_ref().is_some_and(|m| m.permissions().readonly()) {
        return Err("Could not save the file: it is read-only.".into());
    }
    let tmp = dir.join(format!(".sc-{}.tmp", Uuid::new_v4().simple()));
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        if let Some(old) = &old {
            file.set_permissions(old.permissions())?;
        }
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map_err(fail)
}

/// Skapar eller ersätter filen. `expected` är versionen som lästes, `None` om den inte
/// fanns. Radslut och BOM behålls.
pub fn save(
    roots: &Roots,
    id: &RuleId,
    project: Option<&Path>,
    content: &str,
    expected: Option<&str>,
) -> Result<RuleText, WriteError> {
    let path = path_for(roots, id, project)?;
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let old = read_bytes(&path)?;
    if old.as_deref().map(version).as_deref() != expected {
        return Err(WriteError::Changed);
    }
    // Det som inte går att visa får inte heller skrivas över.
    text_of(old.clone())?;
    let bytes = restyle(content, old.as_deref());
    if bytes.len() > MAX_BYTES {
        return Err(WriteError::Failed(format!(
            "The text is too large ({} bytes; max {} KB).",
            bytes.len(),
            MAX_BYTES / 1024
        )));
    }
    replace(&path, &bytes)?;
    Ok(text_of(Some(bytes))?)
}

/// Tar bort filen, om den ser ut som när den lästes.
pub fn delete(
    roots: &Roots,
    id: &RuleId,
    project: Option<&Path>,
    expected: &str,
) -> Result<(), WriteError> {
    let path = path_for(roots, id, project)?;
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let old = read_bytes(&path)?;
    if old.as_deref().map(version).as_deref() != Some(expected) {
        return Err(WriteError::Changed);
    }
    std::fs::remove_file(&path)
        .map_err(|e| WriteError::Failed(format!("Could not delete the file: {e}")))
}

/// En sparad version som annars hade försvunnit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleCopy {
    /// Filnamnet i mappen med kopior.
    pub name: String,
    pub file: RuleFile,
    /// Varifrån texten kom, t.ex. en VM:s namn.
    pub from: String,
    /// Sekunder sedan 1970.
    pub at: i64,
}

fn slug(text: &str) -> String {
    let slug: String = text
        .chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            _ => '-',
        })
        .take(32)
        .collect();
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "copy".into()
    } else {
        slug.into()
    }
}

/// Namnet är `<fil>.<varifrån>.<tid>.<hash>.md`.
fn parse_copy(name: &str) -> Option<RuleCopy> {
    let ok = name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b));
    let parts: Vec<&str> = name.split('.').collect();
    let [file, from, at, hash, "md"] = parts[..] else {
        return None;
    };
    (ok && !from.is_empty() && !hash.is_empty()).then(|| {
        Some(RuleCopy {
            name: name.into(),
            file: RuleFile::from_id(file)?,
            from: from.into(),
            at: at.parse().ok()?,
        })
    })?
}

/// Nyast först.
pub fn copies(roots: &Roots) -> Vec<RuleCopy> {
    let mut out: Vec<RuleCopy> = std::fs::read_dir(&roots.copies)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| parse_copy(e.file_name().to_str()?))
        .collect();
    out.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Sparar `content` bland kopiorna. Samma text från samma håll sparas en gång.
pub fn keep_copy(
    roots: &Roots,
    file: RuleFile,
    from: &str,
    content: &str,
) -> Result<RuleCopy, String> {
    let content = normalize(content);
    let from = slug(from);
    let hash = &version(content.as_bytes())[..12];
    if let Some(old) = copies(roots)
        .into_iter()
        .find(|c| c.file == file && c.from == from && c.name.split('.').nth(3) == Some(hash))
        && read_copy(roots, &old.name).is_ok_and(|t| t == content)
    {
        return Ok(old);
    }
    let at = crate::now_millis() / 1000;
    let name = format!("{}.{from}.{at}.{hash}.md", file.id());
    crate::private::create_dir(&roots.copies)
        .and_then(|()| crate::private::write(&roots.copies.join(&name), &content))
        .map_err(|e| format!("Could not keep a copy: {e}"))?;
    Ok(RuleCopy {
        name,
        file,
        from,
        at,
    })
}

fn copy_path(roots: &Roots, name: &str) -> Result<PathBuf, String> {
    parse_copy(name).ok_or("Unknown copy.")?;
    let path = roots.copies.join(name);
    check_inside(&roots.copies, &path)?;
    Ok(path)
}

pub fn read_copy(roots: &Roots, name: &str) -> Result<String, String> {
    let text = text_of(read_bytes(&copy_path(roots, name)?)?)?;
    match text.version {
        Some(_) => Ok(text.content),
        None => Err("The copy no longer exists.".into()),
    }
}

pub fn delete_copy(roots: &Roots, name: &str) -> Result<(), String> {
    std::fs::remove_file(copy_path(roots, name)?)
        .map_err(|e| format!("Could not delete the copy: {e}"))
}

/// En rad i listan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleEntry {
    #[serde(flatten)]
    pub id: RuleId,
    #[serde(default)]
    pub exists: bool,
    #[serde(default)]
    pub bytes: u64,
    /// Varför filen inte går att redigera (länk, för stor, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

fn entry(roots: &Roots, id: RuleId, project: Option<&Path>) -> RuleEntry {
    let state = path_for(roots, &id, project).and_then(|path| {
        let bytes = read_bytes(&path)?;
        let len = bytes.as_ref().map(Vec::len);
        text_of(bytes)?;
        Ok(len)
    });
    let (exists, bytes, problem) = match state {
        Ok(len) => (len.is_some(), len.unwrap_or_default() as u64, None),
        Err(problem) => (true, 0, Some(problem)),
    };
    RuleEntry {
        id,
        exists,
        bytes,
        problem,
    }
}

/// Alla filer i listan: globala, extra kontons globala och projektets.
pub fn list(roots: &Roots, project: Option<&Path>) -> Vec<RuleEntry> {
    let accounts = roots.account_dirs();
    let mut out = Vec::new();
    for file in RuleFile::ALL {
        if file.is_global() {
            out.push(entry(roots, file.into(), None));
            for (_, account) in accounts.iter().filter(|(p, _)| *p == file.agents()[0]) {
                let id = RuleId {
                    file,
                    account: Some(account.clone()),
                };
                out.push(entry(roots, id, None));
            }
        } else if let Some(project) = project {
            out.push(entry(roots, file.into(), Some(project)));
        }
    }
    out
}

/// En global fil, som synken ser den.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSnapshot {
    pub file: RuleFile,
    #[serde(flatten)]
    pub text: RuleText,
    /// Filen går inte att läsa. Då rörs den inte på någon sida.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Standardkontots globala filer, de som synkas.
pub fn globals(roots: &Roots) -> Vec<RuleSnapshot> {
    RuleFile::ALL
        .into_iter()
        .filter(|f| f.is_global())
        .map(|file| match read(roots, &file.into(), None) {
            Ok(text) => RuleSnapshot {
                file,
                text,
                problem: None,
            },
            Err(problem) => RuleSnapshot {
                file,
                text: RuleText::default(),
                problem: Some(problem),
            },
        })
        .collect()
}

/// `project` är en mapp på VM:en, eller datorns projekt-id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RuleOp {
    List {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    /// Globala filer med innehåll, för synken.
    Globals,
    Read {
        #[serde(flatten)]
        id: RuleId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    Save {
        #[serde(flatten)]
        id: RuleId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        content: String,
        /// Versionen som redigerades, `None` för en ny fil.
        #[serde(default)]
        expected: Option<String>,
        /// Skriv även om filen har ändrats, och spara då den som fanns som kopia.
        #[serde(default)]
        keep_theirs: bool,
    },
    Delete {
        #[serde(flatten)]
        id: RuleId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        expected: String,
    },
    /// Spara en version som annars skulle försvinna.
    KeepCopy {
        file: RuleFile,
        content: String,
    },
    ReadCopy {
        name: String,
    },
    DeleteCopy {
        name: String,
    },
}

impl RuleOp {
    /// Ändrar den en regelfil eller en kopia? Då gäller inställningen för telefonen.
    pub fn writes(&self) -> bool {
        matches!(
            self,
            RuleOp::Save { .. }
                | RuleOp::Delete { .. }
                | RuleOp::KeepCopy { .. }
                | RuleOp::DeleteCopy { .. }
        )
    }

    fn project(&self) -> Option<&str> {
        match self {
            RuleOp::List { project }
            | RuleOp::Read { project, .. }
            | RuleOp::Save { project, .. }
            | RuleOp::Delete { project, .. } => project.as_deref(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum RuleReply {
    List {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        files: Vec<RuleEntry>,
        #[serde(default)]
        copies: Vec<RuleCopy>,
    },
    Globals {
        files: Vec<RuleSnapshot>,
    },
    /// Svar på `Read` och `Save`, och efter `Delete` (utan version).
    Text {
        #[serde(flatten)]
        id: RuleId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(flatten)]
        text: RuleText,
    },
    CopyText {
        name: String,
        content: String,
    },
    /// Kopian sparades eller togs bort.
    Done,
    Error {
        message: String,
        /// Filen har ändrats sedan den lästes.
        #[serde(default)]
        changed: bool,
    },
}

impl RuleReply {
    pub fn error(message: impl Into<String>) -> RuleReply {
        RuleReply::Error {
            message: message.into(),
            changed: false,
        }
    }
}

impl From<WriteError> for RuleReply {
    fn from(e: WriteError) -> RuleReply {
        RuleReply::Error {
            message: e.message(),
            changed: e == WriteError::Changed,
        }
    }
}

/// Sparar en kopia av filen om den inte längre är `expected`. Ger versionen som finns nu.
fn set_aside(
    roots: &Roots,
    id: &RuleId,
    project: Option<&Path>,
    expected: Option<&str>,
) -> Result<Option<String>, String> {
    let now = read(roots, id, project)?;
    if now.version.is_some() && now.version.as_deref() != expected {
        keep_copy(roots, id.file, "on-disk", &now.content)?;
    }
    Ok(now.version)
}

/// Utför en begäran. `resolve` gör om protokollets projekt till en mapp på värden.
pub fn handle(
    roots: &Roots,
    op: RuleOp,
    resolve: impl Fn(&str) -> Result<PathBuf, String>,
) -> RuleReply {
    let dir = match op.project().map(resolve).transpose() {
        Ok(dir) => dir,
        Err(message) => return RuleReply::error(message),
    };
    let dir = dir.as_deref();
    let done = |result: Result<(), String>| match result {
        Ok(()) => RuleReply::Done,
        Err(message) => RuleReply::error(message),
    };
    match op {
        RuleOp::List { project } => {
            if dir.is_some_and(|d| !d.is_absolute() || !d.is_dir()) {
                return RuleReply::error("The project folder does not exist.");
            }
            RuleReply::List {
                project,
                files: list(roots, dir),
                copies: copies(roots),
            }
        }
        RuleOp::Globals => RuleReply::Globals {
            files: globals(roots),
        },
        RuleOp::Read { id, project } => match read(roots, &id, dir) {
            Ok(text) => RuleReply::Text { id, project, text },
            Err(message) => RuleReply::error(message),
        },
        RuleOp::Save {
            id,
            project,
            content,
            mut expected,
            keep_theirs,
        } => {
            if keep_theirs {
                match set_aside(roots, &id, dir, expected.as_deref()) {
                    Ok(now) => expected = now,
                    Err(message) => return RuleReply::error(message),
                }
            }
            match save(roots, &id, dir, &content, expected.as_deref()) {
                Ok(text) => RuleReply::Text { id, project, text },
                Err(e) => e.into(),
            }
        }
        RuleOp::Delete {
            id,
            project,
            expected,
        } => match delete(roots, &id, dir, &expected) {
            Ok(()) => RuleReply::Text {
                id,
                project,
                text: RuleText::default(),
            },
            Err(e) => e.into(),
        },
        RuleOp::KeepCopy { file, content } => {
            if content.len() > MAX_BYTES {
                return RuleReply::error(too_large());
            }
            done(keep_copy(roots, file, "my-edit", &content).map(drop))
        }
        RuleOp::ReadCopy { name } => match read_copy(roots, &name) {
            Ok(content) => RuleReply::CopyText { name, content },
            Err(message) => RuleReply::error(message),
        },
        RuleOp::DeleteCopy { name } => done(delete_copy(roots, &name)),
    }
}

pub mod view;

#[cfg(test)]
mod tests;

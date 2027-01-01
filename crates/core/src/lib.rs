//! Delade typer för app, daemon, server och MCP.

pub mod actions;
pub mod approval;
pub mod attachments;
pub mod build_rules;
pub mod chat_link;
pub mod composer;
pub mod config;
pub mod delete;
pub mod diff;
pub use approval::{
    ApprovalAnswer, ApprovalEntry, ApprovalKind, ApprovalRequest, ApprovalText, Approvals,
};
pub mod event;
pub mod helper_report;
pub mod markdown;
pub mod message_time;
pub mod models;
pub mod notes;
pub mod pairing;
pub mod private;
pub mod protocol;
pub mod questions;
pub mod queue;
pub mod rules;
pub mod sender;
pub mod side;
pub mod summary;
pub mod tools;
pub mod wakeup;
pub mod workflow_text;
pub mod workflows;

pub use delete::DeleteGuard;
pub use event::{AgentEvent, LimitWindow};
pub use sender::Sender;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

/// En AI-leverantör vars CLI vi kör. Vilken som helst kan vara ledare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Codex,
    Antigravity,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::Claude, Provider::Codex, Provider::Antigravity];

    pub fn id(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Antigravity => "antigravity",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Provider::Claude => "Claude Code",
            Provider::Codex => "Codex",
            Provider::Antigravity => "Antigravity",
        }
    }

    /// Programmet som körs (`claude`, `codex`, `agy`).
    pub fn program(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Antigravity => "agy",
        }
    }

    pub fn from_id(id: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.id() == id)
    }

    pub fn index(self) -> usize {
        Provider::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }
}

impl Provider {
    /// Körlägen som leverantörens CLI klarar.
    pub fn modes(self) -> &'static [RunMode] {
        &[RunMode::Manual, RunMode::Plan, RunMode::Auto]
    }
}

/// Hur mycket agenten får göra i en chat. Full access (`yolo`) väljs för sig.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RunMode {
    /// Frågar som vanligt.
    #[default]
    Manual,
    /// Gör en plan och väntar på att den godkänns.
    Plan,
    /// Säkra saker godkänns automatiskt av leverantörens CLI.
    Auto,
}

impl RunMode {
    pub fn id(self) -> &'static str {
        match self {
            RunMode::Manual => "manual",
            RunMode::Plan => "plan",
            RunMode::Auto => "auto",
        }
    }

    /// Okända värden (t.ex. från en nyare version) blir `Manual`.
    pub fn from_id(id: &str) -> RunMode {
        match id {
            "plan" => RunMode::Plan,
            "auto" => RunMode::Auto,
            _ => RunMode::Manual,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RunMode::Manual => "Manual",
            RunMode::Plan => "Plan",
            RunMode::Auto => "Auto",
        }
    }
}

impl<'de> Deserialize<'de> for RunMode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Option::<String>::deserialize(d)?
            .map(|id| RunMode::from_id(&id))
            .unwrap_or_default())
    }
}

/// Var en session körs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Target {
    #[default]
    Local,
    /// VM med `simplecoding-daemon`, nådd via SSH-tunnel. Namnet pekar på en
    /// `[[targets]]`-post i config.toml.
    Remote { name: String },
}

impl Target {
    /// Kort form för databasen: `local` eller `remote:<namn>`.
    pub fn key(&self) -> String {
        match self {
            Target::Local => "local".into(),
            Target::Remote { name } => format!("remote:{name}"),
        }
    }

    pub fn from_key(key: &str) -> Target {
        match key.strip_prefix("remote:") {
            Some(name) => Target::Remote { name: name.into() },
            None => Target::Local,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Target::Local => "Local".into(),
            Target::Remote { name } => format!("VM: {name}"),
        }
    }
}

/// En chat med en ledare. Sparas i `sessions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub project_id: Uuid,
    pub title: String,
    pub leader: Provider,
    pub model: Option<String>,
    /// Arbetsmapp på target-maskinen.
    pub workdir: String,
    pub target: Target,
    /// "Gör vad du vill": hoppar över alla godkännanden. Av som standard.
    pub yolo: bool,
    pub remote_control: bool,
    /// Ledarens eget konversations-id, för `--resume`.
    pub conversation_id: Option<String>,
    pub status: RunStatus,
    pub updated_at: i64,
    /// Dold i sidopanelen tills den återställs.
    #[serde(default)]
    pub archived: bool,
    /// Resonemangsnivå (`low`, `medium`, `high` …). `None` = CLI:ts standard.
    #[serde(default)]
    pub effort: Option<String>,
    /// Namnet på ett workflow (fil i workflow-mappen). `None` = inget.
    #[serde(default)]
    pub workflow: Option<String>,
    #[serde(default)]
    pub mode: RunMode,
    /// Chatten är en hjälpagent som `parent` startat. Visas aldrig som egen rad och synkas inte.
    #[serde(default)]
    pub parent: Option<Uuid>,
    /// Ledarchatten som skapade denna vanliga chat.
    #[serde(default)]
    pub created_by: Option<Uuid>,
    /// "Continue when usage resets": fortsätt själv när kvoten återställts. Av som standard.
    #[serde(default)]
    pub continue_on_reset: bool,
    /// Optional extra subscription/account slug (`Config::accounts`). `None` = default login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl Session {
    pub fn new(project: &Project, leader: Provider) -> Session {
        Session {
            id: Uuid::new_v4(),
            project_id: project.id,
            title: "New chat".into(),
            leader,
            model: None,
            workdir: project.path.clone(),
            target: project.target.clone(),
            yolo: false,
            remote_control: false,
            conversation_id: None,
            status: RunStatus::Idle,
            updated_at: now_millis(),
            archived: false,
            effort: None,
            workflow: None,
            mode: RunMode::Auto,
            parent: None,
            created_by: None,
            continue_on_reset: false,
            account: None,
        }
    }
}

/// En arbetsmapp (oftast ett git-repo) med dess chattar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    /// Sökväg på target-maskinen.
    pub path: String,
    pub target: Target,
    pub updated_at: i64,
}

const STANDALONE_NS: Uuid = Uuid::from_bytes([
    0x7c, 0x3b, 0x18, 0x4e, 0x91, 0xa2, 0x4f, 0x60, 0xb5, 0x01, 0x2d, 0x8e, 0x44, 0xc7, 0x90, 0xaa,
]);

/// Deterministic project ID for standalone chats ("General") on a given target.
pub fn standalone_project_id(target: &Target) -> Uuid {
    Uuid::new_v5(&STANDALONE_NS, target.key().as_bytes())
}

pub fn is_standalone_project(id: Uuid, target: &Target) -> bool {
    id == standalone_project_id(target)
}

pub fn standalone_dir() -> PathBuf {
    data_dir().join("standalone")
}

pub fn ensure_standalone_dir() -> std::io::Result<PathBuf> {
    let dir = standalone_dir();
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn standalone_project(target: Target, path: String) -> Project {
    Project {
        id: standalone_project_id(&target),
        name: "General".into(),
        path,
        target,
        updated_at: now_millis(),
    }
}

impl Project {
    pub fn new(path: &str, target: Target) -> Project {
        let trimmed = path.trim().trim_end_matches(['/', '\\']);
        let name = trimmed
            .rsplit(['/', '\\'])
            .find(|s| !s.is_empty())
            .unwrap_or(trimmed)
            .to_string();
        Project {
            id: Uuid::new_v4(),
            name: if name.is_empty() { path.into() } else { name },
            path: path.trim().to_string(),
            target,
            updated_at: now_millis(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    #[default]
    Idle,
    Running,
    Done,
    Error,
    Cancelled,
}

impl RunStatus {
    pub fn id(self) -> &'static str {
        match self {
            RunStatus::Idle => "idle",
            RunStatus::Running => "running",
            RunStatus::Done => "done",
            RunStatus::Error => "error",
            RunStatus::Cancelled => "cancelled",
        }
    }

    pub fn from_id(id: &str) -> RunStatus {
        match id {
            "running" => RunStatus::Running,
            "done" => RunStatus::Done,
            "error" => RunStatus::Error,
            "cancelled" => RunStatus::Cancelled,
            _ => RunStatus::Idle,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RunStatus::Idle => "waiting",
            RunStatus::Running => "running",
            RunStatus::Done => "done",
            RunStatus::Error => "error",
            RunStatus::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
    Tool,
    /// Fel och kvotmeddelanden.
    Error,
    /// Information från appen själv.
    Info,
}

impl Role {
    pub fn id(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
            Role::Error => "error",
            Role::Info => "info",
        }
    }

    pub fn from_id(id: &str) -> Role {
        match id {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            "tool" => Role::Tool,
            "error" => Role::Error,
            _ => Role::Info,
        }
    }
}

/// Ett sparat inlägg i en chat. Läggs bara till, ändras aldrig.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: Uuid,
    pub session_id: Uuid,
    pub role: Role,
    /// Rubrik, t.ex. verktygets namn. Tom för vanlig text.
    pub title: String,
    pub body: String,
    /// Verktygets utdata (bara för `Role::Tool`).
    pub detail: String,
    pub created_at: i64,
    /// Vem som skrev ett `Role::User`-inlägg. `None`: sparat före fältet fanns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<Sender>,
}

impl Message {
    pub fn new(session_id: Uuid, role: Role, title: &str, body: &str) -> Message {
        Message {
            id: Uuid::new_v4(),
            session_id,
            role,
            title: title.into(),
            body: body.into(),
            detail: String::new(),
            created_at: now_millis(),
            sender: None,
        }
    }
}

/// Delegerad deluppgift (milstolpe M3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: Uuid,
    pub session_id: Uuid,
    pub provider: Provider,
    pub model: Option<String>,
    pub prompt: String,
    pub workdir: String,
    /// Eget git worktree, om ett skapades.
    pub worktree: Option<String>,
    pub status: RunStatus,
    pub result: String,
    /// Kort logg: verktygsanrop och fel, en rad per händelse.
    pub log: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Task {
    /// The first line as a title: plain text without Markdown markers.
    pub fn short_prompt(&self) -> String {
        let line = self
            .prompt
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default();
        let heading = line.trim_start_matches('#');
        let line = match heading.strip_prefix(' ') {
            Some(text) if heading.len() < line.len() => text,
            _ => line,
        };
        let line = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .unwrap_or(line);
        markdown::visible_text(line.trim())
            .chars()
            .take(60)
            .collect()
    }
}

/// Allt en adapter behöver för att köra en prompt.
#[derive(Debug, Clone, Default)]
pub struct RunRequest {
    pub prompt: String,
    pub model: Option<String>,
    /// Leverantörens eget konversations-id, för att fortsätta en chat.
    pub resume: Option<String>,
    pub yolo: bool,
    /// MCP-server som ger ledaren `delegate_*`-verktygen.
    pub mcp: Option<McpServer>,
    /// Resonemangsnivå. Tom = CLI:ts standard.
    pub effort: Option<String>,
    /// Extra instruktioner (workflow, frågeformat). Claude: systemprompt, Codex:
    /// developer_instructions, Antigravity: före prompten.
    pub instructions: Option<String>,
    /// Får ändra filer i arbetsmappen utan att fråga, men inte köra godtyckliga kommandon
    /// (sidoagenten). Ignoreras när `yolo` är på.
    pub edits_only: bool,
    /// Mappen har egna Claude-inställningar men är inte betrodd: läs bara användarens.
    pub ignore_project_settings: bool,
    /// Ignoreras av sidoagenten (`edits_only`), utom `Plan`.
    pub mode: RunMode,
    /// Absolute local paths to attached images for this turn.
    pub images: Vec<String>,
}

/// En stdio-MCP-server som ledaren ska starta.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct McpServer {
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Färdig JSON-fil för Claude `--mcp-config`. Skapas av anroparen.
    pub config_file: Option<PathBuf>,
}

impl McpServer {
    /// Innehåll för Claudes `--mcp-config`.
    pub fn claude_config_json(&self) -> String {
        let env: serde_json::Map<String, serde_json::Value> = self
            .env
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
            .collect();
        serde_json::json!({
            "mcpServers": {
                "simplecoding": {
                    "type": "stdio",
                    "command": self.command,
                    "args": self.args,
                    "env": env,
                }
            }
        })
        .to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: &'static str,
    pub args: Vec<String>,
    /// Extra miljövariabler för processen.
    pub env: Vec<(String, String)>,
}

impl CommandSpec {
    pub fn new(program: &'static str, args: Vec<String>) -> CommandSpec {
        CommandSpec {
            program,
            args,
            env: Vec::new(),
        }
    }

    /// För visning. Inte för att köras i ett skal.
    pub fn display(&self) -> String {
        let quoted: Vec<String> = self
            .args
            .iter()
            .map(|a| {
                if a.is_empty() || a.contains(char::is_whitespace) {
                    format!("{a:?}")
                } else {
                    a.clone()
                }
            })
            .collect();
        format!("{} {}", self.program, quoted.join(" "))
    }
}

/// Tolkar en CLI:s utdata, rad för rad, till gemensamma händelser.
pub trait EventParser: Send {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent>;
    /// En rad från stderr. Standard: kvotfel blir `Error`, resten loggas.
    fn parse_stderr(&mut self, line: &str) -> Vec<AgentEvent> {
        if event::looks_like_quota_error(line) {
            vec![AgentEvent::Error {
                message: line.trim().to_string(),
                quota: true,
            }]
        } else {
            vec![AgentEvent::Log {
                line: line.to_string(),
            }]
        }
    }
}

pub trait AgentAdapter: Send + Sync {
    fn provider(&self) -> Provider;
    /// Icke-interaktiv körning med JSON-strömmad utdata.
    fn run_command(&self, request: &RunRequest) -> CommandSpec;
    /// Startar leverantörens fjärrstyrning, om den har en.
    fn remote_control_command(&self, session_name: &str, yolo: bool) -> Option<CommandSpec>;
    fn parser(&self) -> Box<dyn EventParser>;
}

pub fn now() -> i64 {
    now_millis() / 1000
}

pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Var appen sparar sin data: `~/.local/share/simplecoding` (Linux),
/// `~/Library/Application Support/simplecoding` (Mac), `%APPDATA%\simplecoding` (Windows).
/// `SIMPLECODING_DATA_DIR` går före.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SIMPLECODING_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let home = config::home_dir().unwrap_or_else(|| PathBuf::from("."));
    if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or(home)
            .join("simplecoding")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/simplecoding")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"))
            .join("simplecoding")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn helper_titles_are_plain_text() {
        let title = |prompt: &str| {
            super::Task {
                id: Default::default(),
                session_id: Default::default(),
                provider: super::Provider::Claude,
                model: None,
                prompt: prompt.into(),
                workdir: String::new(),
                worktree: None,
                status: super::RunStatus::Done,
                result: String::new(),
                log: String::new(),
                created_at: 0,
                updated_at: 0,
            }
            .short_prompt()
        };
        assert_eq!(
            title("\n## Test **keyboard** `a**b` [docs](http://x)\nmore"),
            "Test keyboard a**b docs"
        );
        assert_eq!(title("- #1 item"), "#1 item");
    }

    use super::*;

    #[test]
    fn project_name_is_last_path_component() {
        assert_eq!(Project::new("/home/a/repo/", Target::Local).name, "repo");
        assert_eq!(Project::new(r"C:\kod\app", Target::Local).name, "app");
    }

    #[test]
    fn standalone_project_ids_are_deterministic_per_target() {
        let local = standalone_project_id(&Target::Local);
        assert_eq!(local, standalone_project_id(&Target::Local));
        assert!(is_standalone_project(local, &Target::Local));
        let remote_t = Target::Remote { name: "vm1".into() };
        let remote = standalone_project_id(&remote_t);
        assert_ne!(local, remote);
        assert!(is_standalone_project(remote, &remote_t));
        assert!(!is_standalone_project(local, &remote_t));
    }

    #[test]
    fn target_key_round_trips() {
        for t in [
            Target::Local,
            Target::Remote {
                name: "oracle".into(),
            },
        ] {
            assert_eq!(Target::from_key(&t.key()), t);
        }
    }

    #[test]
    fn run_modes_parse_leniently() {
        for mode in [RunMode::Manual, RunMode::Plan, RunMode::Auto] {
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(json, format!("\"{}\"", mode.id()));
            assert_eq!(serde_json::from_str::<RunMode>(&json).unwrap(), mode);
            assert_eq!(RunMode::from_id(mode.id()), mode);
        }
        for unknown in ["\"yolo\"", "\"\"", "null"] {
            assert_eq!(
                serde_json::from_str::<RunMode>(unknown).unwrap(),
                RunMode::Manual
            );
        }
        assert_eq!(Provider::Claude.modes().len(), 3);
        assert_eq!(Provider::Codex.modes().len(), 3);
        assert_eq!(Provider::Antigravity.modes().len(), 3);
        assert!(Provider::Codex.modes().contains(&RunMode::Plan));
        assert!(Provider::Codex.modes().contains(&RunMode::Auto));
        assert_eq!(RunMode::default(), RunMode::Manual);
        let p = Project::new("/tmp/demo", Target::Local);
        assert_eq!(Session::new(&p, Provider::Claude).mode, RunMode::Auto);
    }

    #[test]
    fn mcp_config_json_is_valid() {
        let server = McpServer {
            command: "/x/simplecoding-mcp".into(),
            env: vec![("A".into(), "b".into())],
            ..Default::default()
        };
        let v: serde_json::Value = serde_json::from_str(&server.claude_config_json()).unwrap();
        assert_eq!(v["mcpServers"]["simplecoding"]["env"]["A"], "b");
    }
}

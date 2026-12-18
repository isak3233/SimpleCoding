//! Delade typer för app, daemon, server och MCP.

pub mod config;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

/// En AI-leverantör vars CLI vi kör. Vilken som helst kan vara ledare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
}

/// Var en session körs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Target {
    Local,
    /// VM med `simplecoding-daemon`, nådd via SSH-tunnel.
    Remote {
        name: String,
        ssh_host: String,
        port: u16,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub title: String,
    pub leader: Provider,
    pub model: Option<String>,
    pub workdir: PathBuf,
    pub target: Target,
    /// "Gör vad du vill": hoppar över alla godkännanden. Av som standard.
    pub yolo: bool,
    pub remote_control: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
    Tool,
}

/// Allt en adapter behöver för att köra en prompt.
#[derive(Debug, Clone, Default)]
pub struct RunRequest {
    pub prompt: String,
    pub model: Option<String>,
    /// Leverantörens eget konversations-id, för att fortsätta en chat.
    pub resume: Option<String>,
    pub yolo: bool,
    /// MCP-konfiguration som ger ledaren `delegate_*`-verktygen (Claude).
    pub mcp_config: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: &'static str,
    pub args: Vec<String>,
}

pub trait AgentAdapter {
    fn provider(&self) -> Provider;
    /// Icke-interaktiv körning med JSON-strömmad utdata.
    fn run_command(&self, request: &RunRequest) -> CommandSpec;
    /// Startar leverantörens fjärrstyrning, om den har en.
    fn remote_control_command(&self, session_name: &str, yolo: bool) -> Option<CommandSpec>;
}

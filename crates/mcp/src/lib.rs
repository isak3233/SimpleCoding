//! MCP-server över stdio (en JSON-RPC-rad per meddelande) som ger ledaren
//! verktyg för att delegera till andra agenter. Startas av appen eller daemonen
//! som `simplecoding mcp` / `simplecoding-daemon mcp` / `simplecoding-mcp`.
//!
//! Sessionen beskrivs med miljövariabler (se [`Context`]). Uppgifterna sparas i
//! samma SQLite-databas som appen läser, så att de syns som kort i chatten.

use anyhow::Result;
use sc_core::chat_link::{
    BridgeOp, BridgeRequest, BridgeResponse, DEFAULT_READ_LIMIT, MAX_READ_LIMIT,
    MAX_WAIT_SECS as BRIDGE_MAX_WAIT_SECS,
};
use sc_core::protocol::RunSpec;
use sc_core::{McpServer, Provider, RunMode, RunStatus, Task};
use sc_store::{Store, TaskRequest};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub mod host;
mod shared_target;

pub const ENV_DB: &str = "SIMPLECODING_DB";
pub const ENV_SESSION: &str = "SIMPLECODING_SESSION";
pub const ENV_WORKDIR: &str = "SIMPLECODING_WORKDIR";
pub const ENV_YOLO: &str = "SIMPLECODING_YOLO";
pub const ENV_MODE: &str = "SIMPLECODING_MODE";
pub const ENV_TRUSTED: &str = "SIMPLECODING_TRUSTED";
pub const ENV_DEPTH: &str = "SIMPLECODING_DEPTH";
pub const ENV_PROVIDER: &str = "SIMPLECODING_PROVIDER";
pub const ENV_DISABLED_PROVIDERS: &str = "SIMPLECODING_DISABLED_PROVIDERS";
pub const ENV_BRIDGE_ADDR: &str = "SIMPLECODING_BRIDGE_ADDR";
pub const ENV_BRIDGE_TOKEN: &str = "SIMPLECODING_BRIDGE_TOKEN";

/// Högst så många hjälpagenter samtidigt per ledare.
pub const MAX_CONCURRENT: usize = 3;
/// Codex avbryter MCP-anrop efter 60 s, så vi svarar alltid inom 50 s.
const DEFAULT_WAIT_SECS: u64 = 50;
const MAX_WAIT_SECS: u64 = 50;
/// Så länge får appen eller daemonen dröja innan den tar en beställning.
const CLAIM_TIMEOUT: Duration = Duration::from_secs(15);
const STEP: Duration = Duration::from_millis(100);
/// Så länge återanvänds en lyckad kvotavläsning i `list_agents`.
const QUOTA_CACHE_TTL: Duration = Duration::from_secs(60);
/// Kort timeout för inloggningskontroll så att `list_agents` håller sig långt under 50 s.
const LOGIN_CHECK_TIMEOUT_SECS: u64 = 5;

/// Status för en leverantör i `list_agents`.
#[derive(Debug, Clone)]
pub struct AgentStatus {
    pub installed: bool,
    /// `Some(true)` = inloggad, `Some(false)` = inte inloggad, `None` = okänd.
    pub logged_in: Option<bool>,
    pub reading: sc_adapters::usage::Reading,
}

pub type AgentProbe = Arc<dyn Fn(&[Provider]) -> Vec<AgentStatus> + Send + Sync>;
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Sessionen som MCP-servern arbetar åt.
#[derive(Debug, Clone)]
pub struct Context {
    pub db: PathBuf,
    pub session_id: Uuid,
    pub workdir: String,
    /// Ärvs från sessionen. Hjälpagenter får aldrig mer än ledaren.
    pub yolo: bool,
    /// `Auto` ärvs. Plan-läge blir `Manual`: före godkännandet måste användaren ändå
    /// godkänna varje delegering.
    pub mode: RunMode,
    /// Mappens egna Claude-inställningar får användas. Ärvs på samma sätt.
    pub trusted: bool,
    /// 0 för ledarens MCP-server. Hjälpagenter får ingen MCP-server alls.
    pub depth: u32,
    /// Längsta tid en hjälpagent får köra.
    pub timeout: Duration,
    /// Ledarens egen leverantör (för att markera "you" i `list_agents`).
    pub provider: Option<Provider>,
    /// Leverantörer som användaren stängt av och inte vill se eller köra.
    pub disabled_providers: Vec<Provider>,
    /// Loopback TCP address (`127.0.0.1:<port>`) for the chat-to-chat bridge.
    pub bridge_addr: Option<String>,
    /// Per-turn capability token for the chat-to-chat bridge.
    pub bridge_token: Option<String>,
}

impl Context {
    pub fn from_env() -> Result<Context> {
        let var = |k: &str| std::env::var(k).map_err(|_| anyhow::anyhow!("Missing {k}"));
        let opt = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Ok(Context {
            db: var(ENV_DB)?.into(),
            session_id: Uuid::parse_str(&var(ENV_SESSION)?)?,
            workdir: var(ENV_WORKDIR)?,
            yolo: std::env::var(ENV_YOLO).is_ok_and(|v| v == "1"),
            mode: helper_mode(RunMode::from_id(
                &std::env::var(ENV_MODE).unwrap_or_default(),
            )),
            trusted: std::env::var(ENV_TRUSTED).is_ok_and(|v| v == "1"),
            depth: std::env::var(ENV_DEPTH)
                .ok()
                .and_then(|d| d.parse().ok())
                .unwrap_or(0),
            timeout: Duration::from_secs(
                std::env::var("SIMPLECODING_TASK_TIMEOUT")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(2 * 60 * 60),
            ),
            provider: std::env::var(ENV_PROVIDER)
                .ok()
                .and_then(|v| Provider::from_id(&v)),
            disabled_providers: std::env::var(ENV_DISABLED_PROVIDERS)
                .ok()
                .map(|raw| {
                    raw.split(',')
                        .filter_map(|id| Provider::from_id(id.trim()))
                        .collect()
                })
                .unwrap_or_default(),
            bridge_addr: opt(ENV_BRIDGE_ADDR),
            bridge_token: opt(ENV_BRIDGE_TOKEN),
        })
    }

    /// Miljön som ledaren ska ge MCP-servern.
    pub fn env(&self) -> Vec<(String, String)> {
        let mut env = vec![
            (ENV_DB.into(), self.db.display().to_string()),
            (ENV_SESSION.into(), self.session_id.to_string()),
            (ENV_WORKDIR.into(), self.workdir.clone()),
            (ENV_YOLO.into(), if self.yolo { "1" } else { "0" }.into()),
            (ENV_MODE.into(), self.mode.id().into()),
            (
                ENV_TRUSTED.into(),
                if self.trusted { "1" } else { "0" }.into(),
            ),
            (ENV_DEPTH.into(), self.depth.to_string()),
        ];
        if let Some(p) = self.provider {
            env.push((ENV_PROVIDER.into(), p.id().into()));
        }
        if !self.disabled_providers.is_empty() {
            let list = self
                .disabled_providers
                .iter()
                .map(|p| p.id())
                .collect::<Vec<_>>()
                .join(",");
            env.push((ENV_DISABLED_PROVIDERS.into(), list));
        }
        if let Some(addr) = &self.bridge_addr {
            env.push((ENV_BRIDGE_ADDR.into(), addr.clone()));
        }
        if let Some(token) = &self.bridge_token {
            env.push((ENV_BRIDGE_TOKEN.into(), token.clone()));
        }
        env
    }
}

/// Hjälpagenter planerar inte: bara `Auto` ärvs.
fn helper_mode(mode: RunMode) -> RunMode {
    match mode {
        RunMode::Auto => RunMode::Auto,
        _ => RunMode::Manual,
    }
}

/// Bygger MCP-serverkonfigurationen för en tur och skriver Claudes JSON-fil.
pub fn server_for(
    run: &RunSpec,
    trusted: bool,
    exe: &Path,
    exe_args: &[&str],
    db: &Path,
) -> Result<McpServer> {
    server_for_with_bridge(run, trusted, exe, exe_args, db, None)
}

/// Bygger MCP-serverkonfigurationen för en tur, med valfri chat-till-chat-brygga.
pub fn server_for_with_bridge(
    run: &RunSpec,
    trusted: bool,
    exe: &Path,
    exe_args: &[&str],
    db: &Path,
    bridge: Option<(&str, &str)>,
) -> Result<McpServer> {
    let ctx = Context {
        db: db.to_path_buf(),
        session_id: run.session_id,
        workdir: run.workdir.clone(),
        yolo: run.yolo,
        mode: helper_mode(run.mode),
        trusted,
        depth: 0,
        timeout: Duration::ZERO,
        provider: Some(run.provider),
        disabled_providers: Vec::new(),
        bridge_addr: bridge.map(|(addr, _)| addr.to_string()),
        bridge_token: bridge.map(|(_, token)| token.to_string()),
    };
    let mut server = McpServer {
        command: exe.display().to_string(),
        args: exe_args.iter().map(|s| s.to_string()).collect(),
        env: ctx.env(),
        config_file: None,
    };
    if run.provider == Provider::Claude {
        let dir = sc_core::data_dir().join("mcp");
        sc_core::private::own_dir(&dir)?;
        let file = dir.join(format!("{}.json", run.session_id));
        sc_core::private::write(&file, server.claude_config_json())?;
        server.config_file = Some(file);
    }
    Ok(server)
}

/// Tillståndet för en MCP-server. Hjälpagenterna körs av appen eller daemonen (värden):
/// servern lägger en beställning i databasen och väntar på uppgiftsraden.
pub struct Server {
    ctx: Context,
    /// Reservationer som ännu inte har blivit en rad i `task_requests`.
    mine: Mutex<HashSet<Uuid>>,
    claim_timeout: Duration,
    /// Kvot- och inloggningsläsare (utbytbar i tester så att riktiga CLI:er aldrig körs).
    probe: AgentProbe,
    /// Senaste lyckade kvotavläsning per leverantör.
    quota_cache: Mutex<HashMap<Provider, (Instant, AgentStatus)>>,
    /// Klocka i Unix-sekunder (utbytbar i tester).
    clock: Clock,
}

fn text_result(text: impl Into<String>, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text.into()}], "isError": is_error})
}

fn tools(disabled: &[Provider]) -> Value {
    let mut tools: Vec<Value> = Provider::ALL
        .iter()
        .filter(|p| !disabled.contains(p))
        .map(|p| {
            json!({
                "name": format!("delegate_to_{}", p.id()),
                "description": format!(
                    "Delegate a specific task to {}. Include all context in `task` because the agent cannot see this conversation. \
                     Returns the result within `wait_seconds` (maximum 50) or a task_id if still running. \
                     Helpers keep running after your turn ends; SimpleCoding starts a new turn in this chat with the results \
                     when all have finished or as soon as one fails. When there is nothing else to do, end your turn instead of \
                     polling get_task_result so the user can write to you meanwhile. \
                     Write tasks in Git repositories use a separate worktree and branch for you to review and merge.",
                    p.label()
                ),
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "task": {"type": "string", "description": "Task with all required context"},
                        "model": {"type": "string", "description": "Optional model ID, including specific versions (e.g. opus, sonnet, claude-opus-5-5, gpt-6.3-astra)"},
                        "effort": {"type": "string", "description": "Optional reasoning effort: low, medium, high, xhigh or max"},
                        "workdir": {"type": "string", "description": "Working folder inside the project (defaults to the project folder)"},
                        "readonly": {"type": "boolean", "description": "True for read-only tasks (no separate worktree)"},
                        "wait_seconds": {"type": "integer", "description": "Seconds to wait for the result, 0-50"}
                    },
                    "required": ["task"]
                }
            })
        })
        .collect();
    tools.push(json!({
        "name": "list_agents",
        "description": "List available agents with login state, current quota usage and reset times \
            (marking your own provider as \"you\"), current local time, any pending wake-up for this chat, \
            and your active tasks.",
        "inputSchema": {"type": "object", "properties": {}}
    }));
    tools.push(json!({
        "name": "get_task_result",
        "description": "Get the status and full result of a delegated task, waiting up to wait_seconds (maximum 50) if still running. \
            Helpers keep running after your turn ends; SimpleCoding starts a new turn in this chat with the results \
            when all have finished or as soon as one fails. When there is nothing else to do, end your turn instead of \
            polling get_task_result so the user can write to you meanwhile.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task_id": {"type": "string"},
                "wait_seconds": {"type": "integer"}
            },
            "required": ["task_id"]
        }
    }));
    tools.push(json!({
        "name": "resume_later",
        "description": "Schedule SimpleCoding to automatically start a new turn in this chat at a future time \
            (up to 8 days ahead), or cancel a pending wake-up with `cancel: true`. After scheduling, end your \
            turn immediately instead of sleeping or polling. A new call replaces any previous wake-up for this chat.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "at": {
                    "type": "string",
                    "description": "When to resume: RFC3339 timestamp with timezone/Z (e.g. 2026-12-25T22:47:00+01:00) or Unix seconds. Provide either `at` or `delay_minutes`, not both."
                },
                "delay_minutes": {
                    "type": "number",
                    "description": "Minutes from now to resume (> 0, max 8 days). Provide either `at` or `delay_minutes`, not both."
                },
                "note": {
                    "type": "string",
                    "description": "Required when scheduling: handover note describing current state and what to do next when resumed."
                },
                "cancel": {
                    "type": "boolean",
                    "description": "Set to true to cancel any pending wake-up for this chat."
                }
            }
        }
    }));
    tools.push(json!({
        "name": "list_projects",
        "description": "List projects where you can create a chat, with their IDs, paths and locations.",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
    }));
    tools.push(json!({
        "name": "create_chat",
        "description": "Start a chat the user can see. Use it when asked or when work clearly belongs to another project. For helper tasks, use delegate_to_*.",
        "inputSchema": {"type": "object", "additionalProperties": false, "required": ["project_id", "message"], "properties": {
            "project_id": {"type":"string", "description":"Project ID from list_projects"},
            "message": {"type":"string"}, "agent":{"type":"string","enum":["claude","codex","antigravity"]},
            "model":{"type":"string"}, "effort":{"type":"string"}, "workflow":{"type":"string"},
            "title":{"type":"string"}, "wait_seconds":{"type":"integer","minimum":0,"maximum":50,"default":0}
        }}
    }));
    tools.push(json!({
        "name": "list_chats",
        "description": "List other SimpleCoding chats (both local and on connected VMs) with their chat_id, location, title, project, full_access status, running status, and whether this chat is allowed to talk to them.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "include_archived": {
                    "type": "boolean",
                    "description": "Include archived chats (default false)"
                }
            }
        }
    }));
    tools.push(json!({
        "name": "send_to_chat",
        "description": "Send a message to another SimpleCoding chat (local or on a VM) by its chat_id and optionally wait up to wait_seconds (0-50, default 50) for its reply. A chat without Full access cannot talk to a chat with Full access. If another chat sent you a message and is waiting for your reply, answer in your normal response instead of calling send_to_chat back.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "chat_id": {"type": "string", "description": "Target chat_id (UUID from list_chats)"},
                "message": {"type": "string", "description": "Message to send to the target chat"},
                "wait_seconds": {"type": "integer", "description": "Seconds to wait for a reply, 0-50 (default 50)"}
            },
            "required": ["chat_id", "message"]
        }
    }));
    tools.push(json!({
        "name": "read_chat",
        "description": "Read recent messages and status from another SimpleCoding chat by its chat_id, optionally waiting up to wait_seconds (0-50, default 0) if it is currently running. A chat without Full access cannot read a chat with Full access.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "chat_id": {"type": "string", "description": "Target chat_id (UUID from list_chats)"},
                "limit": {"type": "integer", "description": "Maximum number of recent messages to return, 1-50 (default 10)"},
                "wait_seconds": {"type": "integer", "description": "Seconds to wait if the chat is currently running, 0-50 (default 0)"}
            },
            "required": ["chat_id"]
        }
    }));
    tools.push(json!({
        "name": "send_image",
        "description": "Send a local screenshot or image file (png, jpg, webp, gif, max 8 MB) directly into this SimpleCoding chat so it is displayed inline on desktop and mobile.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path to the image file (absolute or relative to the project workdir)"},
                "caption": {"type": "string", "description": "Optional short caption displayed with the image"}
            },
            "required": ["path"]
        }
    }));
    json!({ "tools": tools })
}

const NO_HOOKS: &str = if cfg!(windows) {
    "core.hooksPath=NUL"
} else {
    "core.hooksPath=/dev/null"
};

/// Kör `git` och returnerar stdout om det lyckas. Repots egna hooks och hjälpprogram
/// körs inte: användaren har inte godkänt något av dem.
fn git(dir: &str, args: &[&str]) -> Option<String> {
    let mut cmd = std::process::Command::new("git");
    sc_adapters::process::clean_env(&mut cmd)
        .args(["-c", NO_HOOKS])
        .args(["-c", "safe.bareRepository=explicit"])
        .args(["-c", "core.fsmonitor=false"])
        // En hämtning av saknade objekt kan köra kommandon ur repots inställningar.
        .env("GIT_NO_LAZY_FETCH", "1")
        .arg("-C")
        .arg(dir)
        .args(args);
    sc_adapters::process::hide_console(&mut cmd);
    let out = cmd.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Repots egna filterkommandon (`filter.*.smudge` m.fl.), som git kör när filer checkas ut.
/// Användarens globala filter, som Git LFS, räknas inte. Inkluderade filer räknas som repots.
fn repo_filter(dir: &str) -> Result<Option<String>> {
    let list = git(dir, &["config", "--show-scope", "--name-only", "--list"])
        .ok_or_else(|| anyhow::anyhow!("Cannot read the Git settings in {dir}."))?;
    Ok(list
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(scope, _)| matches!(*scope, "local" | "worktree"))
        .map(|(_, key)| key)
        .find(|key| {
            key.starts_with("filter.")
                && [".smudge", ".process", ".clean"]
                    .iter()
                    .any(|end| key.ends_with(end))
        })
        .map(str::to_string))
}

/// Skapar ett eget worktree på grenen `simplecoding/<kort id>` om `dir` är ett git-repo.
/// `allowed`: användaren litar på mappen eller har slagit på Full access.
pub fn create_worktree(
    dir: &str,
    task_id: Uuid,
    allowed: bool,
) -> Result<Option<(String, String)>> {
    let Some(top) = git(dir, &["rev-parse", "--show-toplevel"]) else {
        return Ok(None);
    };
    // Ett repo utan commits kan inte få ett worktree.
    if git(&top, &["rev-parse", "--verify", "HEAD"]).is_none() {
        return Ok(None);
    }
    let check = |dir: &str| match repo_filter(dir)? {
        Some(key) if !allowed => anyhow::bail!(
            "No worktree was created: the repository's own Git settings define {key}, a command \
             that would run without asking, and this folder is not trusted. Use a readonly task, \
             or ask the user to trust the folder in SimpleCoding."
        ),
        _ => Ok(()),
    };
    check(&top)?;
    let short = &task_id.simple().to_string()[..8];
    let branch = format!("simplecoding/{short}");
    // En mapp per repo, så att dess worktrees kan dela byggkonfiguration.
    let Some(common) = git(
        &top,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ) else {
        return Ok(None);
    };
    let key = shared_target::repo_key(&common);
    let root = sc_core::data_dir().join("worktrees");
    sc_core::private::create_dir(&root)?;
    let repo_dir = root.join(&key);
    sc_core::private::create_dir(&repo_dir)?;
    // Bara snabbare byggen; utan filen går det ändå att arbeta.
    if let Err(e) = shared_target::write_config(&repo_dir, &common, &key) {
        eprintln!("Could not write the shared Cargo config: {e}");
    }
    let path = repo_dir.join(short);
    let path_s = path.display().to_string();
    let add = ["worktree", "add", "--no-checkout", "-b"];
    if git(&top, &[&add[..], &[&branch, &path_s, "HEAD"]].concat()).is_none() {
        return Ok(None);
    }
    // `includeIf` kan ge andra inställningar i det nya worktree:t, så fråga igen där.
    let done = check(&path_s).and_then(|()| {
        git(&path_s, &["reset", "--hard", "--no-recurse-submodules"])
            .map(|_| ())
            .ok_or_else(|| anyhow::anyhow!("Git could not check out the files in {path_s}."))
    });
    if let Err(e) = done {
        remove_worktree(&top, &path_s, &branch);
        return Err(e);
    }
    Ok(Some((path_s, branch)))
}

/// Bara för ett worktree som ingen agent hunnit arbeta i.
fn remove_worktree(top: &str, path: &str, branch: &str) {
    git(top, &["worktree", "remove", "--force", path]);
    git(top, &["branch", "-D", branch]);
}

fn clamp_wait(v: &Value) -> Duration {
    Duration::from_secs(v.as_u64().unwrap_or(DEFAULT_WAIT_SECS).min(MAX_WAIT_SECS))
}

fn clamp_bridge_wait(v: &Value, default: u64) -> u64 {
    if let Some(n) = v.as_u64() {
        n.min(BRIDGE_MAX_WAIT_SECS)
    } else if let Some(n) = v.as_i64() {
        n.clamp(0, BRIDGE_MAX_WAIT_SECS as i64) as u64
    } else {
        default
    }
}

fn clamp_read_limit(v: &Value) -> usize {
    if let Some(n) = v.as_u64() {
        usize::try_from(n)
            .unwrap_or(usize::MAX)
            .clamp(1, MAX_READ_LIMIT)
    } else if let Some(n) = v.as_i64() {
        usize::try_from(n.max(1))
            .unwrap_or(usize::MAX)
            .clamp(1, MAX_READ_LIMIT)
    } else {
        DEFAULT_READ_LIMIT
    }
}

/// Förklarar tidsgränsen först, och behåller det som hjälpagenten hann svara.
fn with_time_limit(limit: Duration, worktree: Option<&str>, answer: &str) -> String {
    let mut s = format!(
        "Stopped after the time limit of {} minutes.",
        limit.as_secs().div_ceil(60)
    );
    if let Some(path) = worktree {
        s.push_str(&format!(" Work so far is kept in the worktree: {path}"));
    }
    if !answer.is_empty() {
        s.push_str(&format!("\n\nLast message:\n{answer}"));
    }
    s
}

fn describe(t: &Task) -> String {
    let mut s = format!(
        "task_id: {}\nagent: {}\nstatus: {}",
        t.id,
        t.provider.label(),
        t.status.id()
    );
    if let Some(w) = &t.worktree {
        s.push_str(&format!("\nworktree: {w}"));
    }
    if !t.result.is_empty() {
        s.push_str(&format!("\n\nresult:\n{}", t.result));
    } else if t.status == RunStatus::Running {
        s.push_str(
            "\n\nStill running; helpers keep running after your turn ends and SimpleCoding starts a new turn with the results when all finish or one fails, so end your turn if there is nothing else to do.",
        );
    }
    s
}

/// Snabb inloggningskontroll med kort timeout (motsvarar `discover::status`).
fn check_login(provider: Provider, program: &sc_adapters::discover::Program) -> Option<bool> {
    match provider {
        Provider::Claude => {
            let out = sc_adapters::discover::output(
                program,
                &["auth", "status"],
                LOGIN_CHECK_TIMEOUT_SECS,
            )?;
            Some(out.contains("\"loggedIn\": true") || out.contains("\"loggedIn\":true"))
        }
        Provider::Codex => {
            let out = sc_adapters::discover::output(
                program,
                &["login", "status"],
                LOGIN_CHECK_TIMEOUT_SECS,
            )?
            .to_lowercase();
            if out.contains("not logged in") {
                Some(false)
            } else if out.contains("logged in") {
                Some(true)
            } else {
                None
            }
        }
        Provider::Antigravity => None,
    }
}

/// Läser kvot parallellt via `sc_adapters::usage::probe` samt billig inloggningsstatus.
fn default_probe(providers: &[Provider]) -> Vec<AgentStatus> {
    let now = sc_core::now();
    let mut found: Vec<(Provider, sc_adapters::discover::Program)> = Vec::new();
    let mut statuses: HashMap<Provider, AgentStatus> = HashMap::new();
    for &p in providers {
        match sc_adapters::discover::find(p.program()) {
            Some(program) => found.push((p, program)),
            None => {
                statuses.insert(
                    p,
                    AgentStatus {
                        installed: false,
                        logged_in: None,
                        reading: sc_adapters::usage::not_installed(p, now),
                    },
                );
            }
        }
    }
    if !found.is_empty() {
        let installed_providers: Vec<Provider> = found.iter().map(|(p, _)| *p).collect();
        let readings: Mutex<HashMap<Provider, sc_adapters::usage::Reading>> = Default::default();
        let logins: Mutex<HashMap<Provider, Option<bool>>> = Default::default();
        std::thread::scope(|scope| {
            let readings = &readings;
            let logins = &logins;
            scope.spawn(|| {
                sc_adapters::usage::probe(&installed_providers, |reading| {
                    readings.lock().unwrap().insert(reading.provider, reading);
                });
            });
            for (p, prog) in &found {
                let p = *p;
                scope.spawn(move || {
                    let state = check_login(p, prog);
                    logins.lock().unwrap().insert(p, state);
                });
            }
        });
        let mut readings = readings.into_inner().unwrap();
        let mut logins = logins.into_inner().unwrap();
        for (p, _) in found {
            let reading = readings
                .remove(&p)
                .unwrap_or_else(|| sc_adapters::usage::failed(p, sc_core::now()));
            let logged_in = logins.remove(&p).flatten();
            statuses.insert(
                p,
                AgentStatus {
                    installed: true,
                    logged_in,
                    reading,
                },
            );
        }
    }
    providers
        .iter()
        .filter_map(|p| statuses.remove(p))
        .collect()
}

impl Server {
    pub fn new(ctx: Context) -> Server {
        Server {
            ctx,
            mine: Default::default(),
            claim_timeout: CLAIM_TIMEOUT,
            probe: Arc::new(default_probe),
            quota_cache: Default::default(),
            clock: Arc::new(sc_core::now),
        }
    }

    pub fn with_probe(mut self, probe: AgentProbe) -> Server {
        self.probe = probe;
        self
    }

    pub fn with_clock(mut self, clock: Clock) -> Server {
        self.clock = clock;
        self
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    fn store(&self) -> Result<Store> {
        Ok(Store::open(&self.ctx.db)?)
    }

    /// Svarar på ett JSON-RPC-anrop. `None` för notifieringar.
    pub fn handle(&self, request: &Value) -> Option<Value> {
        let id = request.get("id")?;
        let params = &request["params"];
        let result = match request["method"].as_str().unwrap_or_default() {
            "initialize" => json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "simplecoding", "version": env!("CARGO_PKG_VERSION")}
            }),
            "ping" => json!({}),
            "tools/list" => tools(&self.ctx.disabled_providers),
            "tools/call" => self.call(
                params["name"].as_str().unwrap_or_default(),
                &params["arguments"],
            ),
            _ => {
                return Some(json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": "method not found"}}));
            }
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn call(&self, name: &str, args: &Value) -> Value {
        let outcome = if let Some(p) = name
            .strip_prefix("delegate_to_")
            .and_then(Provider::from_id)
        {
            if self.ctx.disabled_providers.contains(&p) {
                Err(anyhow::anyhow!(
                    "{} is disabled in SimpleCoding. Re-enable it from the agent selector to delegate to it.",
                    p.label()
                ))
            } else {
                self.delegate(p, args)
            }
        } else {
            match name {
                "list_agents" => self.list_agents(),
                "get_task_result" => self.get_task_result(args),
                "resume_later" => self.resume_later(args),
                "list_projects" | "create_chat" if self.ctx.depth > 0 => {
                    Err(anyhow::anyhow!("Helpers cannot talk to other chats."))
                }
                "list_projects" => self.call_bridge(BridgeOp::ListProjects, 0),
                "create_chat" => self.create_chat(args),
                "list_chats" => self.list_chats(args),
                "send_to_chat" => self.send_to_chat(args),
                "read_chat" => self.read_chat(args),
                "send_image" => self.send_image(args),
                _ => Err(anyhow::anyhow!("unknown tool {name}")),
            }
        };
        match outcome {
            Ok(text) => text_result(text, false),
            Err(e) => text_result(format!("{e:#}"), true),
        }
    }

    fn agent_statuses(&self) -> HashMap<Provider, AgentStatus> {
        let mut statuses = HashMap::new();
        let mut needed = Vec::new();
        {
            let cache = self.quota_cache.lock().unwrap();
            for p in Provider::ALL {
                if self.ctx.disabled_providers.contains(&p) {
                    continue;
                }
                if let Some((at, status)) = cache.get(&p)
                    && at.elapsed() < QUOTA_CACHE_TTL
                {
                    statuses.insert(p, status.clone());
                } else {
                    needed.push(p);
                }
            }
        }
        if !needed.is_empty() {
            let fresh = (self.probe)(&needed);
            let mut cache = self.quota_cache.lock().unwrap();
            for status in fresh {
                let p = status.reading.provider;
                let cacheable = status.installed
                    && status.logged_in != Some(false)
                    && matches!(&status.reading.result, Ok(w) if !w.is_empty());
                if cacheable {
                    cache.insert(p, (Instant::now(), status.clone()));
                }
                statuses.insert(p, status);
            }
        }
        statuses
    }

    fn list_agents(&self) -> Result<String> {
        let now = self.now();
        let mut lines = vec![format!(
            "Current time: {}",
            sc_core::wakeup::format_local_datetime(now)
        )];
        let statuses = self.agent_statuses();
        for p in Provider::ALL {
            if self.ctx.disabled_providers.contains(&p) {
                continue;
            }
            let you = if self.ctx.provider == Some(p) {
                " [you]"
            } else {
                ""
            };
            let line = match statuses.get(&p) {
                Some(status) if status.installed => {
                    let login = match status.logged_in {
                        Some(true) => ", signed in",
                        Some(false) => ", not signed in",
                        None => "",
                    };
                    let quota = match &status.reading.result {
                        Ok(windows) if !windows.is_empty() => windows
                            .iter()
                            .map(|w| {
                                let used = w.used_percent.clamp(0.0, 100.0).round() as u32;
                                let left = 100u32.saturating_sub(used);
                                match w.resets_at {
                                    Some(ts) => format!(
                                        "{}: {used}% used ({left}% left, {})",
                                        w.name,
                                        sc_core::wakeup::format_reset(ts, now)
                                    ),
                                    None => format!("{}: {used}% used ({left}% left)", w.name),
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("; "),
                        Ok(_) => "quota unknown: no quota data returned".into(),
                        Err(err) => format!("quota unknown: {err}"),
                    };
                    format!(
                        "{} (delegate_to_{}){you}: installed{login} | {quota}",
                        p.label(),
                        p.id()
                    )
                }
                _ => format!("{} (delegate_to_{}){you}: missing", p.label(), p.id()),
            };
            lines.push(line);
        }
        let store = self.store()?;
        match store.wakeup(self.ctx.session_id)? {
            Some(w) => lines.push(format!(
                "\nPending wake-up: {} ({}) — {}",
                sc_core::wakeup::format_local_datetime(w.wake_at),
                sc_core::wakeup::format_relative(w.wake_at, now),
                first_line(&w.note)
            )),
            None => lines.push("\nPending wake-up: none".into()),
        }
        let tasks = store.tasks(self.ctx.session_id)?;
        let running: Vec<_> = tasks
            .iter()
            .filter(|t| t.status == RunStatus::Running)
            .map(|t| {
                format!(
                    "{} {} – {}",
                    t.id,
                    t.provider.label(),
                    first_line(&t.prompt)
                )
            })
            .collect();
        lines.push(format!(
            "\nActive tasks ({}/{MAX_CONCURRENT}):{}",
            running.len(),
            if running.is_empty() {
                " none".to_string()
            } else {
                format!("\n{}", running.join("\n"))
            }
        ));
        Ok(lines.join("\n"))
    }

    fn resume_later(&self, args: &Value) -> Result<String> {
        if self.ctx.depth > 0 {
            anyhow::bail!("Helpers cannot schedule wake-ups.");
        }
        let cancel = match args.get("cancel") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => anyhow::bail!("`cancel` must be a boolean."),
        };
        let has_at = args.get("at").is_some_and(|v| !v.is_null());
        let has_delay = args.get("delay_minutes").is_some_and(|v| !v.is_null());
        if cancel {
            if has_at || has_delay {
                anyhow::bail!("Do not pass `at` or `delay_minutes` when cancelling a wake-up.");
            }
            let removed = self.store()?.cancel_wakeup(self.ctx.session_id)?;
            return Ok(if removed {
                "Cancelled the pending wake-up for this chat.".into()
            } else {
                "No pending wake-up was scheduled for this chat.".into()
            });
        }
        let now = self.now();
        let wake_at = match (has_at, has_delay) {
            (false, false) => anyhow::bail!(
                "Provide either `at` (RFC3339 or Unix seconds) or `delay_minutes` (or `cancel: true`)."
            ),
            (true, true) => {
                anyhow::bail!("Provide either `at` or `delay_minutes`, not both.")
            }
            (true, false) => parse_at_arg(&args["at"])?,
            (false, true) => {
                let Some(mins) = args["delay_minutes"].as_f64() else {
                    anyhow::bail!("`delay_minutes` must be a positive number.");
                };
                if !mins.is_finite() || mins <= 0.0 {
                    anyhow::bail!("`delay_minutes` must be greater than 0.");
                }
                let max_mins = sc_core::wakeup::MAX_WAKEUP_SECS as f64 / 60.0;
                if mins > max_mins {
                    anyhow::bail!("Wake-up time cannot be more than 8 days ahead.");
                }
                let secs = (mins * 60.0).round().max(1.0) as i64;
                now.saturating_add(secs)
            }
        };
        let note = args["note"].as_str().unwrap_or_default().trim();
        if note.is_empty() {
            anyhow::bail!(
                "Missing `note`: include a handover explaining the state of the work and what to do next."
            );
        }
        if wake_at <= now {
            anyhow::bail!(
                "Wake-up time {} is in the past (current time: {}).",
                sc_core::wakeup::format_local_datetime(wake_at),
                sc_core::wakeup::format_local_datetime(now)
            );
        }
        if wake_at > now.saturating_add(sc_core::wakeup::MAX_WAKEUP_SECS) {
            anyhow::bail!("Wake-up time cannot be more than 8 days ahead.");
        }
        self.store()?
            .set_wakeup(self.ctx.session_id, wake_at, note, "agent", now)?;
        Ok(format!(
            "Wake-up scheduled for {} ({}). End your turn now — do not sleep, poll, or wait for the timer. \
             SimpleCoding will automatically start a new turn in this chat with your handover note when it is due.",
            sc_core::wakeup::format_local_datetime(wake_at),
            sc_core::wakeup::format_relative(wake_at, now)
        ))
    }

    /// Mappen för en hjälpagent. Utan Full access måste den ligga i chattens mapp eller
    /// dess git-repo, annars skulle ledaren kunna nå mappar som användaren inte valt.
    fn helper_dir(&self, requested: Option<&str>) -> Result<String> {
        let own = Path::new(&self.ctx.workdir);
        let Some(requested) = requested.filter(|w| !w.trim().is_empty()) else {
            return Ok(self.ctx.workdir.clone());
        };
        let dir = own.join(requested);
        if self.ctx.yolo {
            return Ok(dir.display().to_string());
        }
        let real = dir
            .canonicalize()
            .map_err(|e| anyhow::anyhow!("Cannot use workdir {requested}: {e}"))?;
        let allowed = match sc_adapters::git_root(own) {
            Some(root) => root,
            None => own.canonicalize()?,
        };
        if !real.starts_with(&allowed) {
            anyhow::bail!(
                "workdir {requested} is outside this chat's project ({}). Use a folder inside it, \
                 or leave out workdir. Only the user can allow other folders, by turning on Full access.",
                allowed.display()
            );
        }
        // Windows-sökvägar med `\\?\` fungerar inte i alla CLI:er.
        Ok(if cfg!(windows) { dir } else { real }.display().to_string())
    }

    fn delegate(&self, provider: Provider, args: &Value) -> Result<String> {
        if self.ctx.depth > 0 {
            anyhow::bail!("Helpers cannot delegate further.");
        }
        let task_text = args["task"].as_str().unwrap_or_default().trim();
        if task_text.is_empty() {
            anyhow::bail!("Missing `task`.");
        }
        let task_id = Uuid::new_v4();
        self.reserve(task_id)?;
        let ordered = self.order(task_id, provider, task_text, args);
        if ordered.is_err() {
            self.mine.lock().unwrap().remove(&task_id);
        }
        ordered?;
        self.wait_claimed(task_id)?;
        self.wait_for(task_id, clamp_wait(&args["wait_seconds"]))
    }

    /// Räknar den nya hjälpagenten mot `MAX_CONCURRENT`, både över turer och parallella anrop.
    fn reserve(&self, task_id: Uuid) -> Result<()> {
        let store = self.store()?;
        let mut mine = self.mine.lock().unwrap();
        let active = store.active_task_requests(self.ctx.session_id)?;
        if active + mine.len() >= MAX_CONCURRENT {
            anyhow::bail!("Already running {MAX_CONCURRENT} helpers. Wait for one to finish.");
        }
        mine.insert(task_id);
        Ok(())
    }

    fn order(
        &self,
        task_id: Uuid,
        provider: Provider,
        task_text: &str,
        args: &Value,
    ) -> Result<()> {
        let workdir = self.helper_dir(args["workdir"].as_str())?;
        let readonly = args["readonly"].as_bool().unwrap_or(false);
        let worktree = if readonly {
            None
        } else {
            create_worktree(&workdir, task_id, self.ctx.trusted || self.ctx.yolo)?
        };
        let run_dir = worktree
            .as_ref()
            .map(|(p, _)| p.clone())
            .unwrap_or_else(|| workdir.clone());
        let model = args["model"]
            .as_str()
            .map(str::to_string)
            .filter(|m| !m.trim().is_empty());
        let now = sc_core::now_millis();
        let mut task = Task {
            id: task_id,
            session_id: self.ctx.session_id,
            provider,
            model: model.clone(),
            prompt: task_text.to_string(),
            workdir: workdir.clone(),
            worktree: worktree.as_ref().map(|(p, b)| format!("{p} (branch {b})")),
            status: RunStatus::Running,
            result: String::new(),
            log: String::new(),
            created_at: now,
            updated_at: now,
        };
        self.store()?.upsert_task(&task)?;

        let mut prompt = task_text.to_string();
        if let Some((path, branch)) = &worktree {
            prompt.push_str(&format!(
                "\n\n(You are working in a separate Git worktree: {path}, branch {branch}. \
                 Commit your changes there when done.)"
            ));
        }
        let spec = RunSpec {
            continue_on_reset: None,
            session_id: self.ctx.session_id,
            provider,
            model,
            workdir: run_dir,
            prompt,
            resume: None,
            yolo: self.ctx.yolo,
            delegation: false,
            effort: args["effort"]
                .as_str()
                .map(str::to_string)
                .filter(|e| !e.trim().is_empty()),
            instructions: None,
            edits_only: false,
            hidden: true,
            images: Vec::new(),
            attachments: Vec::new(),
            account: None,
            mode: self.ctx.mode,
        };
        // Samma kontroller som körningen gör, så att ledaren får felet direkt.
        if let Err(e) = sc_adapters::prepare_helper(&spec, self.ctx.trusted) {
            if let Some((path, branch)) = &worktree
                && let Some(top) = git(&workdir, &["rev-parse", "--show-toplevel"])
            {
                remove_worktree(&top, path, branch);
                task.worktree = None;
            }
            task.status = RunStatus::Error;
            task.result = e.clone();
            task.updated_at = sc_core::now_millis();
            self.store()?.upsert_task(&task)?;
            anyhow::bail!(e);
        }
        {
            let mut mine = self.mine.lock().unwrap();
            let res = self.store()?.add_task_request(&TaskRequest {
                task_id,
                spec,
                trusted: self.ctx.trusted,
                timeout: self.ctx.timeout,
            });
            mine.remove(&task_id);
            res?;
        }
        Ok(())
    }

    /// Väntar tills värden har tagit beställningen, annars misslyckas uppgiften.
    fn wait_claimed(&self, id: Uuid) -> Result<()> {
        let store = self.store()?;
        let deadline = Instant::now() + self.claim_timeout;
        while store.task_request_state(id)?.as_deref() == Some("new") {
            if Instant::now() >= deadline && store.withdraw_task_request(id)? {
                let message = "SimpleCoding did not start the helper. Is the app still running?";
                if let Some(mut task) = store.task(id)? {
                    task.status = RunStatus::Error;
                    task.result = message.into();
                    task.updated_at = sc_core::now_millis().max(task.updated_at + 1);
                    store.upsert_task(&task)?;
                }
                anyhow::bail!(message);
            }
            std::thread::sleep(STEP);
        }
        Ok(())
    }

    fn get_task_result(&self, args: &Value) -> Result<String> {
        let id = Uuid::parse_str(args["task_id"].as_str().unwrap_or_default())
            .map_err(|_| anyhow::anyhow!("invalid task_id"))?;
        self.wait_for(id, clamp_wait(&args["wait_seconds"]))
    }

    fn create_chat(&self, args: &Value) -> Result<String> {
        Uuid::parse_str(args["project_id"].as_str().unwrap_or_default())
            .map_err(|_| anyhow::anyhow!(sc_core::chat_link::UNKNOWN_PROJECT))?;
        let chat: sc_core::chat_link::CreateChat = serde_json::from_value(args.clone())?;
        if chat.message.trim().is_empty() {
            anyhow::bail!("Missing message.");
        }
        let wait = chat.wait_seconds.min(BRIDGE_MAX_WAIT_SECS);
        self.call_bridge(BridgeOp::CreateChat(chat), wait)
    }

    fn list_chats(&self, args: &Value) -> Result<String> {
        if self.ctx.depth > 0 {
            anyhow::bail!("Helpers cannot talk to other chats.");
        }
        let include_archived = args["include_archived"].as_bool().unwrap_or(false);
        self.call_bridge(BridgeOp::ListChats { include_archived }, 0)
    }

    fn send_to_chat(&self, args: &Value) -> Result<String> {
        if self.ctx.depth > 0 {
            anyhow::bail!("Helpers cannot talk to other chats.");
        }
        let target_session_id =
            Uuid::parse_str(args["chat_id"].as_str().unwrap_or_default().trim())
                .map_err(|_| anyhow::anyhow!("Invalid chat_id (expected UUID)."))?;
        let message = args["message"].as_str().unwrap_or_default().trim();
        if message.is_empty() {
            anyhow::bail!("Missing `message`.");
        }
        let wait_seconds = clamp_bridge_wait(&args["wait_seconds"], BRIDGE_MAX_WAIT_SECS);
        self.call_bridge(
            BridgeOp::SendToChat {
                target_session_id,
                message: message.to_string(),
                wait_seconds,
            },
            wait_seconds,
        )
    }

    fn read_chat(&self, args: &Value) -> Result<String> {
        if self.ctx.depth > 0 {
            anyhow::bail!("Helpers cannot talk to other chats.");
        }
        let target_session_id =
            Uuid::parse_str(args["chat_id"].as_str().unwrap_or_default().trim())
                .map_err(|_| anyhow::anyhow!("Invalid chat_id (expected UUID)."))?;
        let limit = clamp_read_limit(&args["limit"]);
        let wait_seconds = clamp_bridge_wait(&args["wait_seconds"], 0);
        self.call_bridge(
            BridgeOp::ReadChat {
                target_session_id,
                limit,
                wait_seconds,
            },
            wait_seconds,
        )
    }

    fn send_image(&self, args: &Value) -> Result<String> {
        let raw_path = args["path"].as_str().unwrap_or_default().trim();
        if raw_path.is_empty() {
            anyhow::bail!("Missing required `path` argument.");
        }
        let path = Path::new(raw_path);
        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            Path::new(&self.ctx.workdir).join(path)
        };
        // Fast local validation before forwarding over the bridge.
        let _ =
            sc_core::attachments::read_image_file(&resolved).map_err(|e| anyhow::anyhow!("{e}"))?;
        let caption = args["caption"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.call_bridge(
            BridgeOp::SendImage {
                path: resolved.display().to_string(),
                caption,
            },
            0,
        )
    }

    fn call_bridge(&self, op: BridgeOp, wait_secs: u64) -> Result<String> {
        let (Some(addr_str), Some(token)) = (
            self.ctx.bridge_addr.as_deref().filter(|s| !s.is_empty()),
            self.ctx.bridge_token.as_deref().filter(|s| !s.is_empty()),
        ) else {
            anyhow::bail!("Chat-to-chat bridge is not available in this session.");
        };
        let addr: SocketAddr = addr_str
            .parse()
            .map_err(|_| anyhow::anyhow!("Invalid chat-to-chat bridge address."))?;
        if !addr.ip().is_loopback() {
            anyhow::bail!("Refusing to connect to non-loopback bridge address.");
        }
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| anyhow::anyhow!("Could not connect to chat-to-chat bridge: {e}"))?;
        let io_timeout = Duration::from_secs(wait_secs.saturating_add(25));
        stream.set_read_timeout(Some(io_timeout))?;
        stream.set_write_timeout(Some(io_timeout))?;

        let req = BridgeRequest {
            token: token.to_string(),
            op,
        };
        let mut payload = serde_json::to_string(&req)?;
        payload.push('\n');
        stream.write_all(payload.as_bytes())?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            anyhow::bail!("Chat-to-chat bridge closed the connection without a response.");
        }
        let resp: BridgeResponse = serde_json::from_str(&line)?;
        if resp.ok {
            Ok(resp.text)
        } else {
            anyhow::bail!("{}", resp.text)
        }
    }

    /// Väntar tills uppgiften är klar eller tiden gått, och beskriver läget.
    fn wait_for(&self, id: Uuid, wait: Duration) -> Result<String> {
        let deadline = Instant::now() + wait;
        let store = self.store()?;
        loop {
            let mut task = store
                .task(id)?
                .filter(|t| t.session_id == self.ctx.session_id)
                .ok_or_else(|| anyhow::anyhow!("task {id} not found in this chat"))?;
            if let Some((status, result)) = store.task_report_snapshot(id)? {
                task.status = status;
                task.result = result;
                store.mark_task_reported(id)?;
                return Ok(describe(&task));
            }
            if task.status != RunStatus::Running {
                store.mark_task_reported(id)?;
                return Ok(describe(&task));
            }
            if Instant::now() >= deadline {
                return Ok(describe(&task));
            }
            std::thread::sleep(STEP);
        }
    }
}

/// Högst så många byte logg per uppgift; äldsta posterna tas bort först.
const MAX_LOG: usize = 100_000;

/// Lägger till en post i uppgiftens logg: `Typ: rad`, följande rader indragna två steg.
/// Appen visar loggen som hjälpagentens förlopp.
pub fn push_log(log: &mut String, kind: &str, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let mut lines = text.lines();
    log.push_str(&format!("{kind}: {}\n", lines.next().unwrap_or_default()));
    for line in lines.take(80) {
        log.push_str(&format!("  {line}\n"));
    }
    if log.len() > MAX_LOG {
        let mut cut = log.len() - MAX_LOG;
        while !log.is_char_boundary(cut) {
            cut += 1;
        }
        // Börja på en hel post.
        let start = log[cut..].find("\n").map(|i| cut + i + 1).unwrap_or(cut);
        log.replace_range(..start, "");
    }
}

fn parse_at_arg(v: &Value) -> Result<i64> {
    if let Some(ts) = v.as_i64() {
        return Ok(ts);
    }
    if let Some(s) = v.as_str() {
        let s = s.trim();
        if s.is_empty() {
            anyhow::bail!("`at` cannot be empty.");
        }
        if let Ok(ts) = s.parse::<i64>() {
            return Ok(ts);
        }
        return sc_core::wakeup::parse_rfc3339(s).map_err(|_| {
            anyhow::anyhow!(
                "Invalid `at` value {s:?}: use an RFC3339 timestamp (e.g. 2026-12-25T22:47:00+01:00) or Unix seconds."
            )
        });
    }
    anyhow::bail!("`at` must be an RFC3339 timestamp or integer Unix seconds.")
}

fn first_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or_default();
    line.chars().take(120).collect()
}

/// Läser JSON-RPC från stdin och svarar på stdout. Varje verktygsanrop körs i en
/// egen tråd så att ledaren kan vänta på flera hjälpagenter samtidigt.
pub fn serve_stdio() -> Result<()> {
    let ctx = Context::from_env()?;
    let server = Arc::new(Server::new(ctx));
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let write = |out: &Mutex<std::io::Stdout>, v: Value| {
        let mut o = out.lock().unwrap();
        let _ = writeln!(o, "{v}");
        let _ = o.flush();
    };
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let request = match serde_json::from_str::<Value>(&line) {
            Ok(r) => r,
            Err(_) => {
                write(
                    &out,
                    json!({"jsonrpc": "2.0", "id": null,
                    "error": {"code": -32700, "message": "parse error"}}),
                );
                continue;
            }
        };
        if request["method"] == "tools/call" {
            let (server, out) = (server.clone(), out.clone());
            std::thread::spawn(move || {
                if let Some(r) = server.handle(&request) {
                    write(&out, r);
                }
            });
        } else if let Some(r) = server.handle(&request) {
            write(&out, r);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

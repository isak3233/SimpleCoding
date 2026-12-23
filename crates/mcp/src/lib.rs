//! MCP-server över stdio (en JSON-RPC-rad per meddelande) som ger ledaren
//! verktyg för att delegera till andra agenter. Startas av appen eller daemonen
//! som `simplecoding mcp` / `simplecoding-daemon mcp` / `simplecoding-mcp`.
//!
//! Sessionen beskrivs med miljövariabler (se [`Context`]). Uppgifterna sparas i
//! samma SQLite-databas som appen läser, så att de syns som kort i chatten.

use anyhow::Result;
use sc_core::protocol::RunSpec;
use sc_core::{AgentEvent, McpServer, Provider, RunMode, RunStatus, Task};
use sc_store::Store;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const ENV_DB: &str = "SIMPLECODING_DB";
pub const ENV_SESSION: &str = "SIMPLECODING_SESSION";
pub const ENV_WORKDIR: &str = "SIMPLECODING_WORKDIR";
pub const ENV_YOLO: &str = "SIMPLECODING_YOLO";
pub const ENV_MODE: &str = "SIMPLECODING_MODE";
pub const ENV_TRUSTED: &str = "SIMPLECODING_TRUSTED";
pub const ENV_DEPTH: &str = "SIMPLECODING_DEPTH";

/// Högst så många hjälpagenter samtidigt per ledare.
pub const MAX_CONCURRENT: usize = 3;
/// Codex avbryter MCP-anrop efter 60 s, så vi svarar alltid inom 50 s.
const DEFAULT_WAIT_SECS: u64 = 50;
const MAX_WAIT_SECS: u64 = 50;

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
}

impl Context {
    pub fn from_env() -> Result<Context> {
        let var = |k: &str| std::env::var(k).map_err(|_| anyhow::anyhow!("Missing {k}"));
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
        })
    }

    /// Miljön som ledaren ska ge MCP-servern.
    pub fn env(&self) -> Vec<(String, String)> {
        vec![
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
        ]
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
    let ctx = Context {
        db: db.to_path_buf(),
        session_id: run.session_id,
        workdir: run.workdir.clone(),
        yolo: run.yolo,
        mode: helper_mode(run.mode),
        trusted,
        depth: 0,
        timeout: Duration::ZERO,
    };
    let mut server = McpServer {
        command: exe.display().to_string(),
        args: exe_args.iter().map(|s| s.to_string()).collect(),
        env: ctx.env(),
        config_file: None,
    };
    let dir = sc_core::data_dir().join("mcp");
    sc_core::private::own_dir(&dir)?;
    let file = dir.join(format!("{}.json", run.session_id));
    sc_core::private::write(&file, server.claude_config_json())?;
    server.config_file = Some(file);
    Ok(server)
}

#[derive(Default)]
struct Shared {
    /// Pågående hjälpagenter: task-id → handtag.
    running: HashMap<Uuid, sc_adapters::process::RunHandle>,
    /// Uppgifter vars slutstatus är sparad.
    finished: std::collections::HashSet<Uuid>,
}

/// Tillståndet för en MCP-server.
pub struct Server {
    ctx: Context,
    shared: Arc<(Mutex<Shared>, Condvar)>,
}

fn text_result(text: impl Into<String>, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text.into()}], "isError": is_error})
}

fn tools() -> Value {
    let mut tools: Vec<Value> = Provider::ALL
        .iter()
        .map(|p| {
            json!({
                "name": format!("delegate_to_{}", p.id()),
                "description": format!(
                    "Delegate a specific task to {}. Include all context in `task` because the agent cannot see this conversation. \
                     Returns the result within `wait_seconds` (maximum 50) or a task_id for get_task_result. \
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
        "description": "List available agents and your active tasks",
        "inputSchema": {"type": "object", "properties": {}}
    }));
    tools.push(json!({
        "name": "get_task_result",
        "description": "Get the status and result of a delegated task. Wait up to wait_seconds (maximum 50) if still running.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task_id": {"type": "string"},
                "wait_seconds": {"type": "integer"}
            },
            "required": ["task_id"]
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
    let path = sc_core::data_dir().join("worktrees").join(short);
    if let Some(parent) = path.parent() {
        sc_core::private::create_dir(parent)?;
    }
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
        s.push_str("\n\nStill running. Call get_task_result again later.");
    }
    s
}

impl Server {
    pub fn new(ctx: Context) -> Server {
        Server {
            ctx,
            shared: Arc::new((Mutex::new(Shared::default()), Condvar::new())),
        }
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
            "tools/list" => tools(),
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
            self.delegate(p, args)
        } else {
            match name {
                "list_agents" => self.list_agents(),
                "get_task_result" => self.get_task_result(args),
                _ => Err(anyhow::anyhow!("unknown tool {name}")),
            }
        };
        match outcome {
            Ok(text) => text_result(text, false),
            Err(e) => text_result(format!("{e:#}"), true),
        }
    }

    fn list_agents(&self) -> Result<String> {
        let mut lines = Vec::new();
        for p in Provider::ALL {
            let found = sc_adapters::discover::find(p.program()).is_some();
            lines.push(format!(
                "{} (delegate_to_{}): {}",
                p.label(),
                p.id(),
                if found { "installed" } else { "missing" }
            ));
        }
        let tasks = self.store()?.tasks(self.ctx.session_id)?;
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
        {
            let shared = self.shared.0.lock().unwrap();
            if shared.running.len() >= MAX_CONCURRENT {
                anyhow::bail!("Already running {MAX_CONCURRENT} helpers. Wait for one to finish.");
            }
        }
        let workdir = self.helper_dir(args["workdir"].as_str())?;
        let task_id = Uuid::new_v4();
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
            mode: self.ctx.mode,
        };
        let (cmd, parser) = match sc_adapters::prepare_helper(&spec, self.ctx.trusted) {
            Ok(x) => x,
            Err(e) => {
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
        };

        let db = self.ctx.db.clone();
        let shared = self.shared.clone();
        let state = Arc::new(Mutex::new(task.clone()));
        let text = Arc::new(Mutex::new(String::new()));
        let (st, tx) = (state.clone(), text.clone());
        let timeout = self.ctx.timeout;
        let timed_out = Arc::new(AtomicBool::new(false));
        let stopped = timed_out.clone();
        let kept = worktree.map(|(path, _)| path);
        let logged = Arc::new(Mutex::new(false));
        let handle = sc_adapters::process::spawn(cmd, parser, move |out| {
            use sc_adapters::process::RunOutput;
            let mut t = st.lock().unwrap();
            let mut save = false;
            match out {
                RunOutput::Event(AgentEvent::TextDelta { text }) => {
                    tx.lock().unwrap().push_str(&text)
                }
                RunOutput::Event(AgentEvent::Text { text }) => {
                    push_log(&mut t.log, "Text", &text);
                    *tx.lock().unwrap() = text;
                    *logged.lock().unwrap() = true;
                    save = true;
                }
                RunOutput::Event(AgentEvent::ToolCall { name, input, .. }) => {
                    // agy strömmar bara delar; logga texten innan verktyget.
                    let mut text = tx.lock().unwrap();
                    if !*logged.lock().unwrap() && !text.trim().is_empty() {
                        push_log(&mut t.log, "Text", &text);
                    }
                    push_log(
                        &mut t.log,
                        "Tool",
                        &format!("{name} {}", first_line(&input)),
                    );
                    text.clear();
                    *logged.lock().unwrap() = false;
                    save = true;
                }
                RunOutput::Event(AgentEvent::ToolResult {
                    output,
                    is_error: true,
                    ..
                }) => {
                    push_log(&mut t.log, "Failed", &first_line(&output));
                    save = true;
                }
                RunOutput::Event(AgentEvent::Error { message, .. }) => {
                    push_log(&mut t.log, "Error", &first_line(&message));
                    if t.result.is_empty() {
                        t.result = message;
                    }
                    save = true;
                }
                RunOutput::Event(_) | RunOutput::Delivered(_) => {}
                RunOutput::Exit(status) => {
                    t.status = status;
                    let final_text = tx.lock().unwrap().trim().to_string();
                    if !final_text.is_empty() {
                        t.result = final_text;
                    }
                    if status == RunStatus::Cancelled && stopped.load(Ordering::SeqCst) {
                        t.result = with_time_limit(timeout, kept.as_deref(), &t.result);
                    } else if t.result.is_empty() {
                        t.result = format!("(no response, status {})", status.id());
                    }
                    save = true;
                }
            }
            if save {
                t.updated_at = sc_core::now_millis();
                if let Ok(store) = Store::open(&db) {
                    let _ = if t.status == RunStatus::Running {
                        store.save_task_progress(&t)
                    } else {
                        store.upsert_task(&t)
                    };
                }
            }
            // Först när slutstatusen är sparad får väntande anrop veta att den är klar.
            if t.status != RunStatus::Running {
                let id = t.id;
                drop(t);
                let (lock, cvar) = &*shared;
                let mut s = lock.lock().unwrap();
                s.running.remove(&id);
                s.finished.insert(id);
                cvar.notify_all();
            }
        })?;
        {
            let (lock, _) = &*self.shared;
            let mut s = lock.lock().unwrap();
            // Processen kan redan vara klar; lägg bara till den om den fortfarande kör.
            if !s.finished.contains(&task_id) {
                s.running.insert(task_id, handle.clone());
            }
        }
        // Tidsgräns.
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let (lock, cvar) = &*shared;
            let guard = lock.lock().unwrap();
            let (guard, result) = cvar
                .wait_timeout_while(guard, timeout, |s| s.running.contains_key(&task_id))
                .unwrap();
            drop(guard);
            if result.timed_out() {
                timed_out.store(true, Ordering::SeqCst);
                handle.cancel();
            }
        });
        self.wait_for(task_id, clamp_wait(&args["wait_seconds"]))
    }

    fn get_task_result(&self, args: &Value) -> Result<String> {
        let id = Uuid::parse_str(args["task_id"].as_str().unwrap_or_default())
            .map_err(|_| anyhow::anyhow!("invalid task_id"))?;
        self.wait_for(id, clamp_wait(&args["wait_seconds"]))
    }

    /// Väntar tills uppgiften är klar eller tiden gått, och beskriver läget.
    fn wait_for(&self, id: Uuid, wait: Duration) -> Result<String> {
        let deadline = Instant::now() + wait;
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().unwrap();
        while guard.running.contains_key(&id) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            guard = cvar.wait_timeout(guard, left).unwrap().0;
        }
        drop(guard);
        let task = self
            .store()?
            .task(id)?
            .filter(|t| t.session_id == self.ctx.session_id)
            .ok_or_else(|| anyhow::anyhow!("task {id} not found in this chat"))?;
        Ok(describe(&task))
    }

    /// Stoppar alla hjälpagenter (när ledaren avslutas).
    pub fn shutdown(&self) {
        let running: Vec<_> = {
            let (lock, _) = &*self.shared;
            lock.lock().unwrap().running.values().cloned().collect()
        };
        for h in &running {
            h.cancel();
        }
        // Låt `Exit` hinna sparas.
        let (lock, cvar) = &*self.shared;
        let guard = lock.lock().unwrap();
        let _ = cvar
            .wait_timeout_while(guard, Duration::from_secs(5), |s| !s.running.is_empty())
            .unwrap();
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
    server.shutdown();
    Ok(())
}

#[cfg(test)]
mod tests;

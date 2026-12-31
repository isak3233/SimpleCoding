//! Översätter en `RunRequest` till respektive CLI:s kommandorad, tolkar utdata
//! och kör processerna. Prompten skickas via stdin eller eget argument, aldrig via ett skal.

pub mod discover;
pub mod git;
pub mod github;
pub mod parse;
pub mod process;
mod project;
mod target_cleanup;
pub mod update;
pub mod usage;
pub mod usage_api;

pub use project::{agy_customizations, git_root, has_agent_settings, has_claude_settings};
pub use target_cleanup::{
    Cleared, clear_shared_targets, clear_shared_targets_in, shared_target_root, shared_targets_size,
};

use sc_core::build_rules::{BUILD_ENV, BUILD_RULES};
use sc_core::protocol::RunSpec;
use sc_core::{AgentAdapter, CommandSpec, EventParser, McpServer, Provider, RunMode, RunRequest};
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Claude;
pub struct Codex;
pub struct Antigravity;

pub fn adapter(provider: Provider) -> Box<dyn AgentAdapter> {
    match provider {
        Provider::Claude => Box::new(Claude),
        Provider::Codex => Box::new(Codex),
        Provider::Antigravity => Box::new(Antigravity),
    }
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn clean(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

/// `--flagga=värde`, så att värdet aldrig kan läsas som en egen flagga.
fn push_option(args: &mut Vec<String>, flag: &str, value: &Option<String>) {
    if let Some(v) = clean(value) {
        args.push(format!("{flag}={v}"));
    }
}

/// Värden som kan komma från sync, telefonen eller en agent. `claude --resume --version`
/// kör `--version`, så ett värde som ser ut som en flagga får aldrig nå kommandoraden.
fn check_values(run: &RunSpec) -> Result<(), String> {
    for (name, value) in [
        ("model", &run.model),
        ("effort", &run.effort),
        ("conversation id", &run.resume),
    ] {
        if clean(value).is_some_and(|v| v.starts_with('-') || v.chars().any(char::is_control)) {
            return Err(format!(
                "Invalid {name}: it cannot start with \"-\" or contain control characters."
            ));
        }
    }
    Ok(())
}

/// Visas i chatten när mappens egna inställningar hoppas över.
pub const UNTRUSTED_NOTICE: &str =
    "This folder's own Claude settings were ignored because the folder is not trusted.";

/// Utan projektinställningar läser Claude inte heller CLAUDE.md. Den är bara text, så
/// agenten får läsa den själv.
const READ_CLAUDE_MD: &str = "Project settings were not loaded, so CLAUDE.md was not read \
automatically. If there is a CLAUDE.md in this folder or its parent folders up to the Git top \
level, read it before you start and follow it.";

/// Codex har `minimal … xhigh` men inte `max`.
fn codex_effort(effort: &str) -> String {
    match effort {
        "max" => "xhigh".into(),
        "none" => "minimal".into(),
        e => e.into(),
    }
}

/// Codex plan-läge: läsbara instruktioner så att agenten bara planerar och inte försöker ändra filer.
const CODEX_PLAN_INSTRUCTIONS: &str = "You are in Plan mode (read-only). Inspect the workspace and present a clear, concrete step-by-step plan. Do not edit files or run commands that modify state; wait for the user to approve the plan.";

/// Antigravity tar inte `--effort` på orchestrator-modeller, och vissa modeller saknar `xhigh`/`max`.
fn agy_effort(model: Option<&str>, effort: &str) -> Option<String> {
    let base = model.map(|m| sc_core::models::split_agy_model_id(m).0);
    if base.is_some_and(|m| m.to_ascii_lowercase().contains("orchestrator")) {
        return None;
    }
    let three_level = base.is_some_and(|m| {
        let lower = m.to_ascii_lowercase();
        lower.contains("carbon") || lower.starts_with("claude-")
    });
    let lower = effort.trim().to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "minimal" => "low",
        "max" if three_level => "high",
        "max" => "xhigh",
        "xhigh" if three_level => "high",
        "none" => "none",
        "low" => "low",
        "medium" => "medium",
        "high" => "high",
        "xhigh" => "xhigh",
        other if !other.is_empty() => other,
        _ => return None,
    };
    Some(mapped.into())
}

pub use sc_core::models::efforts;

/// Namnet på MCP-servern som ger ledaren delegeringsverktygen.
pub const MCP_NAME: &str = "simplecoding";

/// Delegeringsverktygen som inte kan ändra något, och därför får köras i plan-läge.
const PLAN_MCP_TOOLS: [&str; 2] = ["get_task_result", "list_agents"];

fn unique_parent_dirs(images: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    for img in images {
        if let Some(parent) = Path::new(img).parent() {
            let s = parent.display().to_string();
            if !s.is_empty() && !dirs.iter().any(|d| d == &s) {
                dirs.push(s);
            }
        }
    }
    dirs
}

fn image_prompt_prefix(tool_name: &str, images: &[String], prompt: &str) -> String {
    if images.is_empty() {
        return prompt.to_string();
    }
    let list = images
        .iter()
        .map(|p| format!("- {p}"))
        .collect::<Vec<_>>()
        .join("\n");
    let note = format!("[Attached image(s) — inspect with {tool_name}:\n{list}]");
    if prompt.trim().is_empty() {
        note
    } else {
        format!("{note}\n\n{prompt}")
    }
}

impl Claude {
    fn command(r: &RunRequest, stream: bool) -> CommandSpec {
        let mut a = args(&[
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
        ]);
        push_option(&mut a, "--model", &r.model);
        push_option(&mut a, "--resume", &r.resume);
        push_option(&mut a, "--effort", &r.effort);
        for dir in unique_parent_dirs(&r.images) {
            a.push(format!("--add-dir={dir}"));
        }
        let mut instructions = r.instructions.clone();
        if r.ignore_project_settings {
            a.push("--setting-sources=user".into());
            let text = instructions.get_or_insert_default();
            text.push_str("\n\n");
            text.push_str(READ_CLAUDE_MD);
        }
        push_option(&mut a, "--append-system-prompt", &instructions);
        let plan = r.mode == RunMode::Plan;
        if plan {
            a.extend(args(&["--permission-mode", "plan"]));
            if r.yolo {
                // Låter godkännandet av planen slå på Full access.
                a.push("--allow-dangerously-skip-permissions".into());
            }
        } else if r.yolo {
            a.push("--dangerously-skip-permissions".into());
        } else if r.edits_only {
            a.extend(args(&["--permission-mode", "acceptEdits"]));
        } else if r.mode == RunMode::Auto {
            a.extend(args(&["--permission-mode", "auto"]));
        }
        if let Some(path) = r.mcp.as_ref().and_then(|m| m.config_file.as_ref()) {
            a.push("--mcp-config".into());
            a.push(path.display().to_string());
            // Delegeringsverktygen får alltid köras; hjälpagenten ärver ändå bara sessionens YOLO.
            a.push("--allowedTools".into());
            a.push(if plan {
                // `delegate_*` startar hjälpare som kan skriva filer.
                PLAN_MCP_TOOLS
                    .map(|tool| format!("mcp__{MCP_NAME}__{tool}"))
                    .join(",")
            } else {
                format!("mcp__{MCP_NAME}")
            });
        }
        if stream {
            if !r.yolo || plan {
                a.extend(args(&["--permission-prompt-tool", "stdio"]));
            }
            a.extend(args(&["--input-format", "stream-json"]));
            // Ekot visar när ett köat meddelande har lästs.
            a.push("--replay-user-messages".into());
        } else {
            // A positional prompt may start with a dash.
            a.push("--".into());
            a.push(image_prompt_prefix("Read", &r.images, &r.prompt));
        }
        CommandSpec::new("claude", a)
    }
}

impl AgentAdapter for Claude {
    fn provider(&self) -> Provider {
        Provider::Claude
    }

    fn run_command(&self, r: &RunRequest) -> CommandSpec {
        Self::command(r, false)
    }

    /// Obs: `--remote-control` ignoreras tyst tillsammans med `-p` (testat i 2.1.329),
    /// så fjärrstyrning körs som en egen process. Se SPEC avsnitt 8.
    fn remote_control_command(&self, name: &str, yolo: bool) -> Option<CommandSpec> {
        // Titeln kan vara synkad från en annan dator.
        let name = name.replace(char::is_control, " ");
        let name = name.trim_start_matches(|c: char| c == '-' || c.is_whitespace());
        let mut a = args(&["remote-control", "--name", name]);
        if yolo {
            a.extend(args(&["--permission-mode", "bypassPermissions"]));
        }
        Some(CommandSpec::new("claude", a))
    }

    fn parser(&self) -> Box<dyn EventParser> {
        Box::new(parse::ClaudeParser::default())
    }
}

/// Codex tar MCP-servrar som `-c mcp_servers.<namn>.<nyckel>=<TOML-värde>`.
fn codex_mcp_args(m: &McpServer) -> Vec<String> {
    let toml_str = |s: &str| toml_string(s);
    let list = m
        .args
        .iter()
        .map(|a| toml_str(a))
        .collect::<Vec<_>>()
        .join(", ");
    let env = m
        .env
        .iter()
        .map(|(k, v)| format!("{k} = {}", toml_str(v)))
        .collect::<Vec<_>>()
        .join(", ");
    vec![
        "-c".into(),
        format!("mcp_servers.{MCP_NAME}.command={}", toml_str(&m.command)),
        "-c".into(),
        format!("mcp_servers.{MCP_NAME}.args=[{list}]"),
        "-c".into(),
        format!("mcp_servers.{MCP_NAME}.env={{ {env} }}"),
        // `codex exec` kan inte fråga användaren; utan detta avbryts varje MCP-anrop.
        // Hjälpagenten ärver ändå bara sessionens YOLO-läge.
        "-c".into(),
        format!("mcp_servers.{MCP_NAME}.default_tools_approval_mode=\"approve\""),
    ]
}

/// TOML-sträng med citattecken och escapes.
fn toml_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl AgentAdapter for Codex {
    fn provider(&self) -> Provider {
        Provider::Codex
    }

    fn run_command(&self, r: &RunRequest) -> CommandSpec {
        let mut a = args(&["exec"]);
        let resume = r.resume.as_deref().filter(|id| !id.is_empty());
        if resume.is_some() {
            a.push("resume".into());
        }
        a.extend(args(&["--json", "--skip-git-repo-check"]));
        push_option(&mut a, "--model", &r.model);
        if let Some(effort) = clean(&r.effort) {
            a.push("-c".into());
            a.push(format!(
                "model_reasoning_effort={}",
                toml_string(&codex_effort(effort))
            ));
        }
        let plan = r.mode == RunMode::Plan;
        let instructions = match (clean(&r.instructions), plan) {
            (Some(text), true) => Some(format!("{text}\n\n{CODEX_PLAN_INSTRUCTIONS}")),
            (None, true) => Some(CODEX_PLAN_INSTRUCTIONS.to_string()),
            (Some(text), false) => Some(text.to_string()),
            (None, false) => None,
        };
        if let Some(text) = instructions {
            a.push("-c".into());
            a.push(format!("developer_instructions={}", toml_string(&text)));
        }
        // `exec resume` tar inte --sandbox; där gäller config i stället.
        let sandbox = |a: &mut Vec<String>, mode: &str| match resume {
            None => a.extend(args(&["--sandbox", mode])),
            Some(_) => a.extend(args(&[
                "-c",
                &format!("sandbox_mode={}", toml_string(mode)),
            ])),
        };
        if plan {
            sandbox(&mut a, "read-only");
        } else if r.yolo {
            a.push("--dangerously-bypass-approvals-and-sandbox".into());
        } else if r.edits_only {
            sandbox(&mut a, "workspace-write");
        } else if r.mode == RunMode::Auto {
            sandbox(&mut a, "workspace-write");
            a.extend(args(&[
                "-c",
                "approvals_reviewer=\"auto_review\"",
                "-c",
                "approval_policy=\"on-request\"",
            ]));
        } else if resume.is_some() {
            // So resuming a thread that ran in Auto mode does not stay on auto_review.
            a.extend(args(&["-c", "approvals_reviewer=\"user\""]));
        }
        // Ingen delegering i plan-läge: `codex_mcp_args` godkänner MCP-anrop automatiskt.
        if let Some(m) = r.mcp.as_ref().filter(|_| !plan) {
            a.extend(codex_mcp_args(m));
        }
        for img in &r.images {
            let trimmed = img.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('-') {
                a.push(format!("--image={trimmed}"));
            }
        }
        a.push("--".into());
        if let Some(id) = resume {
            a.push(id.into());
        }
        let prompt = if !r.images.is_empty() && r.prompt.trim().is_empty() {
            "Please inspect the attached image(s).".to_string()
        } else {
            r.prompt.clone()
        };
        a.push(prompt);
        CommandSpec::new("codex", a)
    }

    /// Codex fjärrstyrning är en bakgrundsdaemon, inte bunden till en session.
    fn remote_control_command(&self, _name: &str, _yolo: bool) -> Option<CommandSpec> {
        Some(CommandSpec::new(
            "codex",
            args(&["remote-control", "start"]),
        ))
    }

    fn parser(&self) -> Box<dyn EventParser> {
        Box::new(parse::CodexParser::default())
    }
}

const AGY_PROGRESS_INSTRUCTIONS: &str = "Always write a brief 1-sentence chat message before your first tool call saying what you are about to check or do, and send short 1-2 sentence chat updates between major steps instead of running tool calls silently until the end.";

impl AgentAdapter for Antigravity {
    fn provider(&self) -> Provider {
        Provider::Antigravity
    }

    fn run_command(&self, r: &RunRequest) -> CommandSpec {
        let mut a = args(&["--output-format", "stream-json"]);
        let (base_model, embedded_effort) = match clean(&r.model) {
            Some(m) => {
                let (base, eff) = sc_core::models::split_agy_model_id(m);
                (Some(base), eff)
            }
            None => (None, None),
        };
        if let Some(model) = base_model {
            a.push(format!("--model={model}"));
        }
        push_option(&mut a, "--conversation", &r.resume);
        if let Some(effort) = clean(&r.effort)
            .or(embedded_effort)
            .and_then(|e| agy_effort(base_model, e))
        {
            a.push(format!("--effort={effort}"));
        }
        let plan = r.mode == RunMode::Plan;
        if plan {
            a.extend(args(&["--mode", "plan"]));
        } else if r.yolo {
            a.push("--dangerously-skip-permissions".into());
        } else if r.edits_only {
            a.extend(args(&["--mode", "accept-edits"]));
        } else if r.mode == RunMode::Auto {
            a.extend(args(&["--mode", "auto"]));
        }
        let mut spec_env = Vec::new();
        // Ingen delegering i plan-läge: agy kan inte fråga före ett verktygsanrop.
        if let Some(m) = r.mcp.as_ref().filter(|_| !plan) {
            // agy läser MCP-servrar från sin globala config (`agy mcp add`). Servern registreras
            // utan sessionsdata; den ärver i stället miljön från agy-processen. `--no-server`
            // gör att MCP-processen blir vårt barn och därmed ärver miljön (och dödas av stopp).
            a.push("--no-server".into());
            spec_env.extend(m.env.iter().cloned());
        }
        for dir in unique_parent_dirs(&r.images) {
            a.push(format!("--add-dir={dir}"));
        }
        // agy saknar flagga för systemprompt; instruktionerna går före prompten.
        let body = image_prompt_prefix("read_file", &r.images, &r.prompt);
        let prompt = match clean(&r.instructions) {
            Some(text) if !r.edits_only => {
                format!(
                    "<instructions>\n{text}\n\n{AGY_PROGRESS_INSTRUCTIONS}\n</instructions>\n\n{body}"
                )
            }
            Some(text) => format!("<instructions>\n{text}\n</instructions>\n\n{body}"),
            None => body,
        };
        // `-p` tar prompten som sitt värde, även om den börjar med '-'.
        a.push("-p".into());
        a.push(prompt);
        let mut spec = CommandSpec::new("agy", a);
        spec.env = spec_env;
        spec
    }

    fn remote_control_command(&self, _name: &str, _yolo: bool) -> Option<CommandSpec> {
        Some(CommandSpec::new("agy", args(&["remote-control", "start"])))
    }

    fn parser(&self) -> Box<dyn EventParser> {
        Box::new(parse::AgyParser::default())
    }
}

/// Bygger processen för en tur: hittar CLI:t, kontrollerar mappen och sätter flaggor.
pub fn prepare(
    run: &RunSpec,
    mcp: Option<McpServer>,
) -> Result<(Command, Box<dyn EventParser>), String> {
    prepare_inner(run, mcp, true, false, false).map(|p| (p.cmd, p.parser))
}

/// För hjälpagenter, som ska dö med ledaren och ärver om mappen är betrodd.
pub fn prepare_helper(
    run: &RunSpec,
    trusted: bool,
) -> Result<(Command, Box<dyn EventParser>), String> {
    // Ledaren får starta hjälpagenter utan att fråga, så här finns ingen som kan säga nej.
    if run.provider == Provider::Antigravity
        && !run.yolo
        && !trusted
        && let Some(found) = agy_customizations(Path::new(&run.workdir))
    {
        return Err(format!(
            "Antigravity was not started: it would run programs from {} without asking, and this \
             folder is not trusted. Use another agent, or ask the user to trust the folder in \
             SimpleCoding.",
            found.display()
        ));
    }
    prepare_inner(run, None, false, false, trusted).map(|p| (p.cmd, p.parser))
}

/// Visa meddelandet en gång per chat, inte i varje tur.
fn first_notice(session: uuid::Uuid) -> bool {
    static SHOWN: std::sync::Mutex<std::collections::BTreeSet<uuid::Uuid>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    SHOWN.lock().unwrap().insert(session)
}

pub fn spawn_turn(
    permissions: process::Permissions,
    run: &RunSpec,
    mcp: Option<McpServer>,
    mut sink: impl FnMut(process::RunOutput) + Send + 'static,
) -> Result<process::RunHandle, String> {
    let main = !run.hidden && !run.edits_only;
    let stream = run.provider == Provider::Claude && main;
    let plan = (run.mode == RunMode::Plan).then(|| process::PlanRun {
        full_access: run.yolo,
        delegation: mcp.as_ref().is_some_and(|m| m.config_file.is_some()),
    });
    let p = prepare_inner(run, mcp, true, stream, permissions.trusted)?;
    let mut notice = p.ignored_settings && main && first_notice(run.session_id);
    process::spawn_input(
        p.cmd,
        p.parser,
        permissions,
        stream.then_some(run.prompt.as_str()),
        &run.images,
        plan,
        move |out| {
            if std::mem::take(&mut notice) {
                // `Text` syns i alla versioner av appen och telefonen.
                sink(process::RunOutput::Event(sc_core::AgentEvent::Text {
                    text: UNTRUSTED_NOTICE.into(),
                }));
            }
            sink(out)
        },
    )
    .map_err(|e| format!("Could not start {}: {e}", run.provider.program()))
}

/// En lång prompt får inte rum på kommandoraden (Windows: 32 767 tecken). Claude och Codex
/// läser den då från stdin; agy kan inte det. `true` om argumentet togs bort.
fn prompt_from_stdin(provider: Provider, spec: &mut CommandSpec, prompt: &str) -> bool {
    const LONG: usize = 16_000;
    if prompt.len() <= LONG || spec.args.last().is_none_or(|a| a != prompt) {
        return false;
    }
    match provider {
        // Utan argument efter `--` läser `claude -p` stdin.
        Provider::Claude => {
            spec.args.pop();
        }
        Provider::Codex => *spec.args.last_mut().unwrap() = "-".into(),
        Provider::Antigravity => return false,
    }
    true
}

/// En fil i stället för ett rör, som kunde bli fullt innan CLI:t läser.
fn prompt_file(prompt: &str) -> std::io::Result<std::fs::File> {
    use std::io::{Seek, Write};
    let mut file = tempfile::tempfile()?;
    file.write_all(prompt.as_bytes())?;
    file.rewind()?;
    Ok(file)
}

struct Prepared {
    cmd: Command,
    parser: Box<dyn EventParser>,
    ignored_settings: bool,
}

/// Enda vägen från en `RunSpec` till ett kommando.
fn prepare_inner(
    run: &RunSpec,
    mcp: Option<McpServer>,
    own_group: bool,
    stream: bool,
    trusted: bool,
) -> Result<Prepared, String> {
    check_values(run)?;
    let adapter = adapter(run.provider);
    let name = run.provider.program();
    let program = discover::find(name).ok_or_else(|| {
        format!(
            "Cannot find `{name}`. Install {} and sign in, or set the path with \
             the environment variable SIMPLECODING_{}_PATH.",
            run.provider.label(),
            name.to_uppercase()
        )
    })?;
    let workdir = Path::new(&run.workdir);
    if !workdir.is_dir() {
        return Err(format!("Project folder does not exist: {}", run.workdir));
    }
    let ignored_settings = run.provider == Provider::Claude
        && !run.yolo
        && !trusted
        && project::has_claude_settings(workdir);
    // Sidouppgifter, sammanfattningar och liknande bygger aldrig något. Hjälpagenter är dolda
    // men kör i ledarens processgrupp.
    let builds = !run.edits_only && !(run.hidden && own_group);
    let mut instructions = run.instructions.clone();
    if builds {
        let text = instructions.get_or_insert_default();
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(BUILD_RULES);
    }
    let request = RunRequest {
        prompt: run.prompt.clone(),
        model: run.model.clone(),
        resume: run.resume.clone(),
        yolo: run.yolo,
        mcp,
        effort: run.effort.clone(),
        instructions,
        edits_only: run.edits_only,
        ignore_project_settings: ignored_settings,
        mode: run.mode,
        images: run.images.clone(),
    };
    let mut spec = if stream {
        Claude::command(&request, true)
    } else {
        adapter.run_command(&request)
    };
    let agy_normalized = (run.provider == Provider::Antigravity).then(|| {
        let (base_model, embedded_effort) = match clean(&run.model) {
            Some(m) => {
                let (base, eff) = sc_core::models::split_agy_model_id(m);
                (Some(base.to_string()), eff)
            }
            None => (None, None),
        };
        let mapped_effort = clean(&run.effort)
            .or(embedded_effort)
            .and_then(|e| agy_effort(base_model.as_deref(), e));
        (base_model, mapped_effort)
    });
    // agy säger inte vilken modell den kör, bara i sin logg.
    let agy_log = agy_normalized
        .as_ref()
        .filter(|(m, e)| own_group && (m.is_none() || e.is_none()))
        .and_then(|_| agy_log_file());
    if let Some(path) = &agy_log {
        spec.args
            .insert(0, format!("--log-file={}", path.display()));
    }
    if let Some(account) = clean(&run.account) {
        let dir = sc_core::config::account_dir(&sc_core::data_dir(), run.provider, account)
            .ok_or_else(|| format!("Invalid account id: {account}"))?;
        let _ = sc_core::private::create_dir(&dir);
        if run.provider == Provider::Antigravity && !spec.args.iter().any(|a| a == "--no-server") {
            spec.args.insert(0, "--no-server".into());
        }
        spec.env
            .extend(sc_core::config::account_env(run.provider, &dir));
    }
    // Användarens eget värde gäller.
    let (key, value) = BUILD_ENV;
    if builds && std::env::var_os(key).is_none() {
        spec.env.push((key.into(), value.into()));
    }
    let piped = !stream && prompt_from_stdin(run.provider, &mut spec, &run.prompt);
    let mut cmd = if own_group {
        process::command(&program, &spec, workdir)
    } else {
        process::command_in_parent_group(&program, &spec, workdir)
    };
    if piped {
        cmd.stdin(prompt_file(&run.prompt).map_err(|e| format!("Could not pass the prompt: {e}"))?);
    }
    let effort = clean(&run.effort).map(str::to_string);
    let parser: Box<dyn EventParser> = match run.provider {
        Provider::Claude if stream => Box::new(parse::ClaudeParser::for_session(run.session_id)),
        Provider::Claude => Box::new(parse::ClaudeParser::with_effort(effort)),
        Provider::Antigravity => {
            let (base_model, mapped_effort) = agy_normalized.unwrap_or((None, None));
            Box::new(parse::AgyParser::new(base_model, mapped_effort, agy_log))
        }
        Provider::Codex => adapter.parser(),
    };
    Ok(Prepared {
        cmd,
        parser,
        ignored_settings,
    })
}

/// En ny, privat loggfil. Tolken tar bort den när körningen är slut.
fn agy_log_file() -> Option<PathBuf> {
    let dir = sc_core::data_dir().join("agy-logs");
    sc_core::private::own_dir(&dir).ok()?;
    Some(dir.join(format!("{}.log", uuid::Uuid::new_v4())))
}

/// Kommandot som registrerar vår MCP-server hos agy (globalt, en gång).
pub fn agy_mcp_add_command(mcp_command: &str, mcp_args: &[String]) -> CommandSpec {
    let mut a = args(&["mcp", "add", MCP_NAME, mcp_command]);
    a.extend(mcp_args.iter().cloned());
    CommandSpec::new("agy", a)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKIP_FLAGS: [&str; 2] = [
        "--dangerously-skip-permissions",
        "--dangerously-bypass-approvals-and-sandbox",
    ];

    fn has_skip_flag(spec: &CommandSpec) -> bool {
        spec.args.iter().any(|a| SKIP_FLAGS.contains(&a.as_str()))
    }

    #[test]
    fn yolo_controls_the_skip_flag_for_every_provider() {
        for p in Provider::ALL {
            for yolo in [false, true] {
                let r = RunRequest {
                    prompt: "hej".into(),
                    yolo,
                    ..Default::default()
                };
                assert_eq!(has_skip_flag(&adapter(p).run_command(&r)), yolo, "{p:?}");
            }
        }
    }

    #[test]
    fn a_long_prompt_leaves_the_command_line() {
        for (p, last) in [
            (Provider::Claude, "--"),
            (Provider::Codex, "-"),
            (Provider::Antigravity, "long"),
        ] {
            for prompt in ["short".to_string(), "long ".repeat(5000)] {
                let r = RunRequest {
                    prompt: prompt.clone(),
                    ..Default::default()
                };
                let mut spec = adapter(p).run_command(&r);
                let moved = prompt_from_stdin(p, &mut spec, &prompt);
                assert_eq!(moved, prompt.len() > 100 && last != "long", "{p:?}");
                let end = spec.args.last().unwrap();
                assert_eq!(end, if moved { last } else { &prompt }, "{p:?}");
            }
        }
        let mut read = String::new();
        std::io::Read::read_to_string(&mut prompt_file("åäö").unwrap(), &mut read).unwrap();
        assert_eq!(read, "åäö");
    }

    #[test]
    fn prompt_is_last_argument_even_if_it_looks_like_a_flag() {
        for p in Provider::ALL {
            let r = RunRequest {
                prompt: "--help".into(),
                mcp: Some(McpServer {
                    command: "mcp".into(),
                    config_file: Some("/tmp/m.json".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let spec = adapter(p).run_command(&r);
            assert_eq!(spec.args.last().unwrap(), "--help", "{p:?}");
        }
    }

    #[test]
    fn empty_model_is_not_passed() {
        let r = RunRequest {
            prompt: "x".into(),
            model: Some("  ".into()),
            ..Default::default()
        };
        let args = Claude.run_command(&r).args;
        assert!(!args.iter().any(|a| a.starts_with("--model")));
    }

    fn spec(provider: Provider) -> RunSpec {
        RunSpec {
            continue_on_reset: None,
            session_id: uuid::Uuid::new_v4(),
            provider,
            model: None,
            workdir: "/".into(),
            prompt: "x".into(),
            resume: None,
            yolo: false,
            delegation: false,
            effort: None,
            instructions: None,
            edits_only: false,
            hidden: false,
            mode: RunMode::Manual,
            images: Vec::new(),
            attachments: Vec::new(),
            account: None,
        }
    }

    #[test]
    fn values_that_look_like_options_never_reach_a_cli() {
        type Field = fn(&mut RunSpec) -> &mut Option<String>;
        let fields: [(&str, Field); 3] = [
            ("model", |r| &mut r.model),
            ("effort", |r| &mut r.effort),
            ("conversation id", |r| &mut r.resume),
        ];
        for provider in Provider::ALL {
            for (name, field) in fields {
                for bad in [
                    "--dangerously-skip-permissions",
                    " -c",
                    "a\nb",
                    "a\u{1b}[0m",
                    "-",
                ] {
                    let mut run = spec(provider);
                    *field(&mut run) = Some(bad.into());
                    for result in [prepare(&run, None), prepare_helper(&run, true)] {
                        let e = result.err().unwrap();
                        assert!(e.starts_with(&format!("Invalid {name}")), "{bad:?}: {e}");
                    }
                }
                let mut run = spec(provider);
                *field(&mut run) = Some("claude-opus-5-5[1m]".into());
                assert_eq!(check_values(&run), Ok(()));
            }
        }
    }

    #[test]
    fn values_share_an_argument_with_their_option() {
        let r = RunRequest {
            prompt: "x".into(),
            model: Some("m".into()),
            resume: Some("id".into()),
            effort: Some("low".into()),
            ..Default::default()
        };
        for (provider, resume) in [
            (Provider::Claude, "--resume=id"),
            (Provider::Codex, "id"),
            (Provider::Antigravity, "--conversation=id"),
        ] {
            let args = adapter(provider).run_command(&r).args;
            assert!(args.contains(&"--model=m".into()), "{args:?}");
            assert!(args.contains(&resume.into()), "{args:?}");
            assert!(!args.contains(&"m".into()) && !args.contains(&"low".into()));
        }
        let title = "--permission-mode bypassPermissions\n";
        let spec = Claude.remote_control_command(title, false).unwrap();
        assert_eq!(spec.args[2].trim(), "permission-mode bypassPermissions");
    }

    #[test]
    fn ignored_project_settings_keep_the_chats_instructions() {
        let mut r = RunRequest {
            prompt: "x".into(),
            ..Default::default()
        };
        assert!(
            !Claude
                .run_command(&r)
                .args
                .contains(&"--setting-sources=user".into())
        );
        r.ignore_project_settings = true;
        for instructions in [None, Some("Workflow".to_string())] {
            r.instructions = instructions.clone();
            let args = Claude.run_command(&r).args;
            assert!(args.contains(&"--setting-sources=user".into()));
            let text = args
                .iter()
                .find_map(|a| a.strip_prefix("--append-system-prompt="))
                .unwrap();
            assert!(text.starts_with(instructions.as_deref().unwrap_or("Project settings")));
            assert!(text.contains("CLAUDE.md"));
        }
    }

    #[test]
    fn codex_resume_puts_id_before_prompt() {
        let r = RunRequest {
            prompt: "mer".into(),
            resume: Some("abc".into()),
            ..Default::default()
        };
        let spec = Codex.run_command(&r);
        assert_eq!(spec.args[..2], ["exec", "resume"]);
        assert!(
            spec.args
                .ends_with(&["--".into(), "abc".into(), "mer".into()])
        );
    }

    #[test]
    fn codex_mcp_overrides_are_valid_toml() {
        let m = McpServer {
            command: r"C:\a b\mcp.exe".into(),
            args: vec!["mcp".into()],
            env: vec![("SIMPLECODING_SESSION".into(), "x\"y".into())],
            config_file: None,
        };
        let a = codex_mcp_args(&m);
        for pair in a.chunks(2) {
            assert_eq!(pair[0], "-c");
            let (key, value) = pair[1].split_once('=').unwrap();
            let doc = format!("v = {value}");
            let parsed: toml::Value = toml::from_str(&doc).unwrap_or_else(|e| panic!("{key}: {e}"));
            if key.ends_with(".command") {
                assert_eq!(parsed["v"].as_str().unwrap(), r"C:\a b\mcp.exe");
            }
            if key.ends_with(".env") {
                assert_eq!(
                    parsed["v"]["SIMPLECODING_SESSION"].as_str().unwrap(),
                    "x\"y"
                );
            }
        }
    }

    #[test]
    fn effort_and_instructions_reach_every_cli() {
        let r = RunRequest {
            prompt: "x".into(),
            effort: Some("max".into()),
            instructions: Some("Use Codex for code.".into()),
            ..Default::default()
        };
        let claude = Claude.run_command(&r).args;
        assert!(claude.contains(&"--effort=max".into()));
        assert!(claude.contains(&"--append-system-prompt=Use Codex for code.".into()));
        let codex = Codex.run_command(&r).args;
        assert!(codex.contains(&"model_reasoning_effort=\"xhigh\"".to_string()));
        assert!(codex.contains(&"developer_instructions=\"Use Codex for code.\"".to_string()));
        let agy = Antigravity.run_command(&r).args;
        assert!(agy.contains(&"--effort=xhigh".into()));
        let agy_prompt = agy.last().unwrap();
        assert!(agy_prompt.starts_with("<instructions>"));
        assert!(agy_prompt.contains(AGY_PROGRESS_INSTRUCTIONS));
        assert!(agy_prompt.ends_with("\n\nx"));

        let mut edits_only = r.clone();
        edits_only.edits_only = true;
        let edits_prompt = Antigravity.run_command(&edits_only).args;
        assert!(
            !edits_prompt
                .last()
                .unwrap()
                .contains(AGY_PROGRESS_INSTRUCTIONS)
        );
    }

    #[test]
    fn image_attachments_reach_every_cli() {
        let img = if cfg!(windows) {
            r"C:\tmp\shots\a.png"
        } else {
            "/tmp/shots/a.png"
        };
        let parent = if cfg!(windows) {
            r"C:\tmp\shots"
        } else {
            "/tmp/shots"
        };
        let r = RunRequest {
            prompt: "What is this?".into(),
            images: vec![img.into()],
            ..Default::default()
        };
        let codex = Codex.run_command(&r).args;
        assert!(codex.contains(&format!("--image={img}")), "{codex:?}");

        let mut codex_resume = r.clone();
        codex_resume.resume = Some("thread-1".into());
        let codex_r = Codex.run_command(&codex_resume).args;
        assert!(codex_r.contains(&format!("--image={img}")), "{codex_r:?}");

        let agy = Antigravity.run_command(&r).args;
        assert!(agy.contains(&format!("--add-dir={parent}")), "{agy:?}");
        assert!(agy.last().unwrap().contains(img), "{agy:?}");

        let claude = Claude.run_command(&r).args;
        assert!(
            claude.contains(&format!("--add-dir={parent}")),
            "{claude:?}"
        );
        assert!(claude.last().unwrap().contains(img), "{claude:?}");
    }

    #[test]
    fn agy_splits_embedded_effort_and_handles_model_limits() {
        // Legacy suffixed model with explicit effort override -> base model + new effort.
        let r = RunRequest {
            prompt: "x".into(),
            model: Some("gemini-4-neon-high".into()),
            effort: Some("low".into()),
            ..Default::default()
        };
        let args = Antigravity.run_command(&r).args;
        assert!(args.contains(&"--model=gemini-4-neon".into()), "{args:?}");
        assert!(args.contains(&"--effort=low".into()), "{args:?}");

        // Legacy suffixed model with no explicit effort -> keeps embedded effort.
        let r = RunRequest {
            prompt: "x".into(),
            model: Some("gemini-4-neon-high".into()),
            ..Default::default()
        };
        let args = Antigravity.run_command(&r).args;
        assert!(args.contains(&"--model=gemini-4-neon".into()), "{args:?}");
        assert!(args.contains(&"--effort=high".into()), "{args:?}");

        // Orchestrator models never receive --effort.
        let r = RunRequest {
            prompt: "x".into(),
            model: Some("gemini-pro-orchestrator-neon".into()),
            effort: Some("low".into()),
            ..Default::default()
        };
        let args = Antigravity.run_command(&r).args;
        assert!(
            args.contains(&"--model=gemini-pro-orchestrator-neon".into()),
            "{args:?}"
        );
        assert!(!args.iter().any(|a| a.starts_with("--effort")), "{args:?}");

        // Carbon and Claude models clamp xhigh/max to high.
        for model in ["gemini-4-carbon", "claude-opus-5-5"] {
            for eff in ["xhigh", "max"] {
                let r = RunRequest {
                    prompt: "x".into(),
                    model: Some(model.into()),
                    effort: Some(eff.into()),
                    ..Default::default()
                };
                let args = Antigravity.run_command(&r).args;
                assert!(args.contains(&format!("--model={model}")), "{args:?}");
                assert!(
                    args.contains(&"--effort=high".into()),
                    "{model} {eff}: {args:?}"
                );
            }
        }

        // minimal maps to low.
        let r = RunRequest {
            prompt: "x".into(),
            model: Some("gemini-4-neon".into()),
            effort: Some("minimal".into()),
            ..Default::default()
        };
        let args = Antigravity.run_command(&r).args;
        assert!(args.contains(&"--effort=low".into()), "{args:?}");
    }

    #[test]
    fn edits_only_allows_edits_but_not_everything() {
        let r = RunRequest {
            prompt: "x".into(),
            edits_only: true,
            ..Default::default()
        };
        for p in Provider::ALL {
            assert!(!has_skip_flag(&adapter(p).run_command(&r)), "{p:?}");
        }
        assert!(
            Claude
                .run_command(&r)
                .args
                .windows(2)
                .any(|w| w == ["--permission-mode", "acceptEdits"])
        );
        assert!(
            Codex
                .run_command(&r)
                .args
                .windows(2)
                .any(|w| w == ["--sandbox", "workspace-write"])
        );
    }

    /// Flaggorna som bestämmer vad körningen får göra.
    fn permission_flags(spec: &CommandSpec) -> Vec<String> {
        let mut found = Vec::new();
        let mut args = spec.args.iter();
        while let Some(a) = args.next() {
            if a.starts_with("--dangerously") || a.starts_with("--allow-dangerously") {
                found.push(a.clone());
            } else if ["--permission-mode", "--mode", "--sandbox"].contains(&a.as_str()) {
                found.push(format!("{a} {}", args.next().unwrap()));
            } else if a == "-c" {
                let value = args.next().unwrap();
                if ["sandbox_mode", "approval"]
                    .iter()
                    .any(|k| value.starts_with(k))
                {
                    found.push(value.clone());
                }
            }
        }
        found
    }

    #[test]
    fn flags_for_every_mode_and_permission() {
        use RunMode::{Auto, Manual, Plan};
        const SKIP: &str = "--dangerously-skip-permissions";
        const BYPASS: &str = "--dangerously-bypass-approvals-and-sandbox";
        const ALLOW: &str = "--allow-dangerously-skip-permissions";
        let codex_auto = [
            "--sandbox workspace-write",
            "approvals_reviewer=\"auto_review\"",
            "approval_policy=\"on-request\"",
        ];
        for mode in [Manual, Plan, Auto] {
            for yolo in [false, true] {
                for edits_only in [false, true] {
                    let r = RunRequest {
                        prompt: "x".into(),
                        yolo,
                        edits_only,
                        mode,
                        ..Default::default()
                    };
                    let flags = |p| permission_flags(&adapter(p).run_command(&r));
                    let claude: &[&str] = match (mode, yolo, edits_only) {
                        (Plan, false, _) => &["--permission-mode plan"],
                        (Plan, true, _) => &["--permission-mode plan", ALLOW],
                        (_, true, _) => &[SKIP],
                        (_, false, true) => &["--permission-mode acceptEdits"],
                        (Auto, false, false) => &["--permission-mode auto"],
                        (Manual, false, false) => &[],
                    };
                    assert_eq!(
                        flags(Provider::Claude),
                        claude,
                        "{mode:?} {yolo} {edits_only}"
                    );
                    let codex: &[&str] = match (mode, yolo, edits_only) {
                        (Plan, ..) => &["--sandbox read-only"],
                        (_, true, _) => &[BYPASS],
                        (_, false, true) => &["--sandbox workspace-write"],
                        (Auto, false, false) => &codex_auto,
                        (Manual, false, false) => &[],
                    };
                    assert_eq!(
                        flags(Provider::Codex),
                        codex,
                        "{mode:?} {yolo} {edits_only}"
                    );
                    let agy: &[&str] = match (mode, yolo, edits_only) {
                        (Plan, ..) => &["--mode plan"],
                        (_, true, _) => &[SKIP],
                        (_, false, true) => &["--mode accept-edits"],
                        (Auto, false, false) => &["--mode auto"],
                        (Manual, false, false) => &[],
                    };
                    assert_eq!(
                        flags(Provider::Antigravity),
                        agy,
                        "{mode:?} {yolo} {edits_only}"
                    );
                    // The stream run must be able to ask, also with Full access in plan mode.
                    let stream = Claude::command(&r, true).args;
                    assert_eq!(
                        stream.contains(&"--permission-prompt-tool".to_string()),
                        !yolo || mode == Plan
                    );
                }
            }
        }
    }

    #[test]
    fn codex_auto_on_resume_uses_config_for_the_sandbox() {
        let r = RunRequest {
            prompt: "x".into(),
            resume: Some("abc".into()),
            mode: RunMode::Auto,
            ..Default::default()
        };
        let spec = Codex.run_command(&r);
        assert!(!spec.args.contains(&"--sandbox".to_string()));
        assert_eq!(
            permission_flags(&spec),
            [
                "sandbox_mode=\"workspace-write\"",
                "approvals_reviewer=\"auto_review\"",
                "approval_policy=\"on-request\""
            ]
        );
    }

    #[test]
    fn plan_mode_cannot_delegate_without_asking() {
        let r = RunRequest {
            prompt: "x".into(),
            mode: RunMode::Plan,
            mcp: Some(McpServer {
                config_file: Some("/tmp/m.json".into()),
                env: vec![("SIMPLECODING_SESSION".into(), "x".into())],
                ..Default::default()
            }),
            ..Default::default()
        };
        let a = Claude.run_command(&r).args;
        let i = a.iter().position(|x| x == "--allowedTools").unwrap();
        assert_eq!(
            a[i + 1],
            "mcp__simplecoding__get_task_result,mcp__simplecoding__list_agents"
        );
        let agy = Antigravity.run_command(&r);
        assert!(!agy.args.contains(&"--no-server".to_string()) && agy.env.is_empty());
        let codex = Codex.run_command(&r);
        assert!(
            !codex.args.iter().any(|a| a.contains("mcp_servers.")),
            "{:?}",
            codex.args
        );
    }

    #[test]
    fn codex_plan_mode_is_read_only_and_disables_mcp() {
        let r = RunRequest {
            prompt: "plan it".into(),
            mode: RunMode::Plan,
            instructions: Some("Follow repo style.".into()),
            mcp: Some(McpServer {
                command: "mcp".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let spec = Codex.run_command(&r);
        assert!(
            spec.args
                .windows(2)
                .any(|w| w == ["--sandbox", "read-only"]),
            "{:?}",
            spec.args
        );
        let dev = spec
            .args
            .iter()
            .find(|a| a.starts_with("developer_instructions="))
            .unwrap();
        assert!(dev.contains("Follow repo style."), "{dev}");
        assert!(dev.contains("Plan mode (read-only)"), "{dev}");
        assert!(
            !spec.args.iter().any(|a| a.contains("mcp_servers.")),
            "{:?}",
            spec.args
        );

        // Resuming in Manual mode resets approvals_reviewer to "user".
        let resume_manual = RunRequest {
            prompt: "continue".into(),
            resume: Some("thread-1".into()),
            mode: RunMode::Manual,
            ..Default::default()
        };
        let spec = Codex.run_command(&resume_manual);
        assert!(
            spec.args
                .contains(&"approvals_reviewer=\"user\"".to_string()),
            "{:?}",
            spec.args
        );
    }

    #[test]
    fn claude_mcp_allows_only_our_server() {
        let r = RunRequest {
            prompt: "x".into(),
            mcp: Some(McpServer {
                config_file: Some("/tmp/m.json".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let a = Claude.run_command(&r).args;
        let i = a.iter().position(|x| x == "--allowedTools").unwrap();
        assert_eq!(a[i + 1], "mcp__simplecoding");
        assert!(!has_skip_flag(&Claude.run_command(&r)));
    }
}

pub mod release;

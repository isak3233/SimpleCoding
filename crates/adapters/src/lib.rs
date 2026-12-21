//! Översätter en `RunRequest` till respektive CLI:s kommandorad, tolkar utdata
//! och kör processerna. Prompten skickas via stdin eller eget argument, aldrig via ett skal.

pub mod discover;
pub mod parse;
pub mod process;
pub mod usage;

use sc_core::protocol::RunSpec;
use sc_core::{AgentAdapter, CommandSpec, EventParser, McpServer, Provider, RunRequest};
use std::path::Path;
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

fn push_option(args: &mut Vec<String>, flag: &str, value: &Option<String>) {
    if let Some(v) = clean(value) {
        args.push(flag.into());
        args.push(v.to_string());
    }
}

/// Codex har `minimal … xhigh` men inte `max`.
fn codex_effort(effort: &str) -> String {
    match effort {
        "max" => "xhigh".into(),
        "none" => "minimal".into(),
        e => e.into(),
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

/// Namnet på MCP-servern som ger ledaren delegeringsverktygen.
pub const MCP_NAME: &str = "simplecoding";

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
        push_option(&mut a, "--append-system-prompt", &r.instructions);
        if r.yolo {
            a.push("--dangerously-skip-permissions".into());
        } else if r.edits_only {
            a.extend(args(&["--permission-mode", "acceptEdits"]));
        }
        if let Some(path) = r.mcp.as_ref().and_then(|m| m.config_file.as_ref()) {
            a.push("--mcp-config".into());
            a.push(path.display().to_string());
            // Delegeringsverktygen får alltid köras; hjälpagenten ärver ändå bara sessionens YOLO.
            a.push("--allowedTools".into());
            a.push(format!("mcp__{MCP_NAME}"));
        }
        if stream {
            if !r.yolo {
                a.extend(args(&["--permission-prompt-tool", "stdio"]));
            }
            a.extend(args(&["--input-format", "stream-json"]));
        } else {
            // A positional prompt may start with a dash.
            a.push("--".into());
            a.push(r.prompt.clone());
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
        if let Some(text) = clean(&r.instructions) {
            a.push("-c".into());
            a.push(format!("developer_instructions={}", toml_string(text)));
        }
        if r.yolo {
            a.push("--dangerously-bypass-approvals-and-sandbox".into());
        } else if r.edits_only && resume.is_none() {
            // `exec resume` tar inte --sandbox; där gäller config i stället.
            a.extend(args(&["--sandbox", "workspace-write"]));
        } else if r.edits_only {
            a.extend(args(&["-c", "sandbox_mode=\"workspace-write\""]));
        }
        if let Some(m) = &r.mcp {
            a.extend(codex_mcp_args(m));
        }
        a.push("--".into());
        if let Some(id) = resume {
            a.push(id.into());
        }
        a.push(r.prompt.clone());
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

impl AgentAdapter for Antigravity {
    fn provider(&self) -> Provider {
        Provider::Antigravity
    }

    fn run_command(&self, r: &RunRequest) -> CommandSpec {
        let mut a = args(&["--output-format", "stream-json"]);
        push_option(&mut a, "--model", &r.model);
        push_option(&mut a, "--conversation", &r.resume);
        push_option(&mut a, "--effort", &r.effort);
        if r.yolo {
            a.push("--dangerously-skip-permissions".into());
        } else if r.edits_only {
            a.extend(args(&["--mode", "accept-edits"]));
        }
        let mut spec_env = Vec::new();
        if let Some(m) = &r.mcp {
            // agy läser MCP-servrar från sin globala config (`agy mcp add`). Servern registreras
            // utan sessionsdata; den ärver i stället miljön från agy-processen. `--no-server`
            // gör att MCP-processen blir vårt barn och därmed ärver miljön (och dödas av stopp).
            a.push("--no-server".into());
            spec_env.extend(m.env.iter().cloned());
        }
        // agy saknar flagga för systemprompt; instruktionerna går före prompten.
        let prompt = match clean(&r.instructions) {
            Some(text) => format!("<instructions>\n{text}\n</instructions>\n\n{}", r.prompt),
            None => r.prompt.clone(),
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
    prepare_with(run, mcp, true)
}

/// `own_group = false` för hjälpagenter som ska dö med ledaren.
pub fn prepare_with(
    run: &RunSpec,
    mcp: Option<McpServer>,
    own_group: bool,
) -> Result<(Command, Box<dyn EventParser>), String> {
    prepare_inner(run, mcp, own_group, false)
}

pub fn spawn_turn(
    permissions: process::Permissions,
    run: &RunSpec,
    mcp: Option<McpServer>,
    sink: impl FnMut(process::RunOutput) + Send + 'static,
) -> Result<process::RunHandle, String> {
    let stream = run.provider == Provider::Claude && !run.hidden && !run.edits_only;
    let (cmd, mut parser) = prepare_inner(run, mcp, true, stream)?;
    if stream {
        let mut claude = parse::ClaudeParser::default();
        claude.session_id = run.session_id;
        parser = Box::new(claude);
    }
    process::spawn_input(
        cmd,
        parser,
        permissions,
        stream.then_some(run.prompt.as_str()),
        sink,
    )
    .map_err(|e| format!("Could not start {}: {e}", run.provider.program()))
}
fn prepare_inner(
    run: &RunSpec,
    mcp: Option<McpServer>,
    own_group: bool,
    stream: bool,
) -> Result<(Command, Box<dyn EventParser>), String> {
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
    let request = RunRequest {
        prompt: run.prompt.clone(),
        model: run.model.clone(),
        resume: run.resume.clone(),
        yolo: run.yolo,
        mcp,
        effort: run.effort.clone(),
        instructions: run.instructions.clone(),
        edits_only: run.edits_only,
    };
    let spec = if stream {
        Claude::command(&request, true)
    } else {
        adapter.run_command(&request)
    };
    let cmd = if own_group {
        process::command(&program, &spec, workdir)
    } else {
        process::command_in_parent_group(&program, &spec, workdir)
    };
    Ok((cmd, adapter.parser()))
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
        assert!(!Claude.run_command(&r).args.contains(&"--model".into()));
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
        assert!(claude.windows(2).any(|w| w == ["--effort", "max"]));
        assert!(
            claude
                .windows(2)
                .any(|w| w == ["--append-system-prompt", "Use Codex for code."])
        );
        let codex = Codex.run_command(&r).args;
        assert!(codex.contains(&"model_reasoning_effort=\"xhigh\"".to_string()));
        assert!(codex.contains(&"developer_instructions=\"Use Codex for code.\"".to_string()));
        let agy = Antigravity.run_command(&r).args;
        assert!(agy.windows(2).any(|w| w == ["--effort", "max"]));
        assert!(agy.last().unwrap().starts_with("<instructions>"));
        assert!(agy.last().unwrap().ends_with("\n\nx"));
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

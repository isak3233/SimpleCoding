#![cfg(unix)]
//! Agenter får inte ärva tjänsternas token, och ett främmande repo får inte starta egna
//! program genom Claudes projektinställningar.

use sc_adapters::process::{Permissions, RunOutput};
use sc_core::protocol::RunSpec;
use sc_core::{AgentEvent, McpServer, Provider};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command, sync::mpsc};

fn spec(provider: Provider, workdir: &Path) -> RunSpec {
    RunSpec {
        continue_on_reset: None,
        session_id: uuid::Uuid::new_v4(),
        provider,
        model: None,
        workdir: workdir.display().to_string(),
        prompt: "x".into(),
        resume: None,
        yolo: false,
        delegation: false,
        effort: None,
        instructions: None,
        edits_only: false,
        hidden: false,
        mode: Default::default(),
        images: Vec::new(),
        attachments: Vec::new(),
        account: None,
    }
}

/// Kör en tur och returnerar (texterna i chatten, det den falska agenten skrev ner).
fn turn(run: &RunSpec, mcp: Option<McpServer>, trusted: bool) -> (Vec<String>, String) {
    let log = std::env::var("SC_ENV_FIXTURE").unwrap();
    let (tx, rx) = mpsc::channel();
    let permissions = Permissions {
        trusted,
        ..Default::default()
    };
    sc_adapters::spawn_turn(permissions, run, mcp, move |out| {
        let _ = tx.send(out);
    })
    .unwrap();
    let mut texts = Vec::new();
    for out in rx {
        match out {
            RunOutput::Event(AgentEvent::Text { text }) => texts.push(text),
            RunOutput::Exit(_) => break,
            _ => {}
        }
    }
    (texts, fs::read_to_string(log).unwrap())
}

#[test]
fn agents_get_no_service_secrets_and_no_untrusted_settings() {
    // Körs i ett barn så att miljön aldrig läcker till andra tester.
    let Some(log) = std::env::var_os("SC_ENV_FIXTURE") else {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("agent");
        fs::write(
            &fake,
            r#"#!/bin/sh
{ env; echo "ARGS $*"; } > "$SC_ENV_FIXTURE"
case "$*" in *--input-format*) read -r prompt;; esac
echo 1.0
"#,
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap());
        for name in ["CLAUDE", "CODEX", "AGY"] {
            child.env(format!("SIMPLECODING_{name}_PATH"), &fake);
        }
        let status = child
            .env("SC_ENV_FIXTURE", dir.path().join("log"))
            .env("SIMPLECODING_TOKEN", "service-secret")
            .env("SIMPLECODING_LISTEN", "service-listen")
            .env("SIMPLECODING_DB", "service-db")
            .env("SIMPLECODING_BRIDGE_ADDR", "service-bridge-addr")
            .env("SIMPLECODING_BRIDGE_TOKEN", "service-bridge-token")
            .env("SIMPLECODING_SESSION", "service-session")
            .env("SIMPLECODING_WORKDIR", "service-workdir")
            .env("SIMPLECODING_YOLO", "service-yolo")
            .env("SIMPLECODING_TRUSTED", "service-trusted")
            .env("SIMPLECODING_DEPTH", "service-depth")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let clean = |env: &str| {
        assert!(env.contains("SC_ENV_FIXTURE="), "{env}");
        assert!(!env.contains("service-"), "{env}");
    };
    for provider in Provider::ALL {
        let mut run = spec(provider, dir.path());
        clean(&turn(&run, None, false).1);
        run.hidden = true;
        clean(&turn(&run, None, false).1);
        let (cmd, parser) = sc_adapters::prepare_helper(&run, false).unwrap();
        sc_adapters::process::run_to_end(cmd, parser).unwrap();
        clean(&fs::read_to_string(&log).unwrap());
    }
    let program = sc_adapters::discover::find("claude").unwrap();
    sc_adapters::discover::version(&program).unwrap();
    clean(&fs::read_to_string(&log).unwrap());
    sc_adapters::discover::output(&program, &["models"], 5).unwrap();
    clean(&fs::read_to_string(&log).unwrap());
    sc_adapters::discover::succeeds(&program, &["login"], 5).unwrap();
    clean(&fs::read_to_string(&log).unwrap());
    let _ = sc_adapters::usage::probe_local();
    clean(&fs::read_to_string(&log).unwrap());

    // agy:s MCP-server ärver miljön och behöver chattens databas och brygga, inte tjänstens.
    let mcp = McpServer {
        env: vec![
            ("SIMPLECODING_DB".into(), "chat-db".into()),
            ("SIMPLECODING_BRIDGE_ADDR".into(), "127.0.0.1:45678".into()),
            ("SIMPLECODING_BRIDGE_TOKEN".into(), "chat-bridge-tok".into()),
        ],
        ..Default::default()
    };
    let (_, env) = turn(&spec(Provider::Antigravity, dir.path()), Some(mcp), false);
    clean(&env);
    assert!(env.contains("SIMPLECODING_DB=chat-db"), "{env}");
    assert!(
        env.contains("SIMPLECODING_BRIDGE_ADDR=127.0.0.1:45678"),
        "{env}"
    );
    assert!(
        env.contains("SIMPLECODING_BRIDGE_TOKEN=chat-bridge-tok"),
        "{env}"
    );

    let ignored = |args: &str| args.contains("--setting-sources=user");
    let mut run = spec(Provider::Claude, dir.path());
    let (texts, args) = turn(&run, None, false);
    assert!(texts.is_empty() && !ignored(&args));
    fs::create_dir(dir.path().join(".claude")).unwrap();
    fs::write(dir.path().join(".claude/settings.json"), "{}").unwrap();
    let (texts, args) = turn(&run, None, false);
    assert_eq!(texts, [sc_adapters::UNTRUSTED_NOTICE]);
    assert!(ignored(&args));
    // Skyddet gäller varje tur, men meddelandet räcker en gång per chat.
    let (texts, args) = turn(&run, None, false);
    assert!(texts.is_empty() && ignored(&args));
    assert!(!ignored(&turn(&run, None, true).1));
    run.yolo = true;
    assert!(!ignored(&turn(&run, None, false).1));
    run.yolo = false;
    run.hidden = true;
    run.session_id = uuid::Uuid::new_v4();
    let (texts, args) = turn(&run, None, false);
    assert!(texts.is_empty() && ignored(&args));
}

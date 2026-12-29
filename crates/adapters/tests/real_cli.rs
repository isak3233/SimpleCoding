//! Riktiga CLI-körningar med minimala prompter. Körs bara manuellt:
//! `cargo test -p sc-adapters --test real_cli -- --ignored --nocapture`
//! Kräver inloggade CLI:er. Varje körning sker i en tom tillfällig mapp.

use sc_adapters::process::RunOutput;
use sc_core::protocol::RunSpec;
use sc_core::{AgentEvent, ApprovalAnswer, Provider, RunMode, RunStatus};
use std::sync::mpsc;

fn run(
    provider: Provider,
    model: Option<&str>,
    effort: &str,
    prompt: &str,
    edits_only: bool,
    dir: &std::path::Path,
) -> (Vec<AgentEvent>, RunStatus) {
    let spec = RunSpec {
        continue_on_reset: None,
        session_id: uuid::Uuid::new_v4(),
        provider,
        model: model.map(str::to_string),
        workdir: dir.display().to_string(),
        prompt: prompt.into(),
        resume: None,
        yolo: false,
        delegation: false,
        effort: Some(effort.into()),
        instructions: Some("Always end every reply with the word BANANA.".into()),
        edits_only,
        hidden: false,
        mode: RunMode::Manual,
        images: Vec::new(),
        attachments: Vec::new(),
        account: None,
    };
    let (cmd, parser) = sc_adapters::prepare(&spec, None).unwrap();
    let (tx, rx) = mpsc::channel();
    let _h = sc_adapters::process::spawn(cmd, parser, move |o| {
        let _ = tx.send(o);
    })
    .unwrap();
    let mut events = Vec::new();
    loop {
        match rx
            .recv_timeout(std::time::Duration::from_secs(240))
            .unwrap()
        {
            RunOutput::Event(e) => events.push(e),
            RunOutput::Delivered(_) => {}
            RunOutput::Exit(s) => return (events, s),
        }
    }
}

fn text(events: &[AgentEvent]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn report(name: &str, events: &[AgentEvent], status: RunStatus) {
    println!("== {name}: {status:?}");
    for e in events {
        match e {
            AgentEvent::TextDelta { .. } | AgentEvent::Log { .. } => {}
            e => println!("   {e:?}"),
        }
    }
}

#[test]
#[ignore]
fn claude_effort_instructions_and_edits() {
    let dir = tempfile::tempdir().unwrap();
    let (e, s) = run(
        Provider::Claude,
        Some("haiku"),
        "low",
        "Create the file FIXES.md containing the line `- [ ] test` and nothing else. Then reply done.",
        true,
        dir.path(),
    );
    report("claude", &e, s);
    assert_eq!(s, RunStatus::Done);
    assert!(text(&e).contains("BANANA"));
    assert!(
        std::fs::read_to_string(dir.path().join("FIXES.md"))
            .unwrap()
            .contains("- [ ] test")
    );
    assert!(
        e.iter()
            .any(|e| matches!(e, AgentEvent::Context { window, .. } if *window > 0))
    );
    assert!(e.iter().any(|e| matches!(e, AgentEvent::Limits { .. })));
}

#[test]
#[ignore]
fn claude_plan_is_approved_and_carried_out() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hello.txt");
    std::fs::write(&file, "old\n").unwrap();
    let spec = RunSpec {
        continue_on_reset: None,
        session_id: uuid::Uuid::new_v4(),
        provider: Provider::Claude,
        model: Some("sonnet".into()),
        workdir: dir.path().display().to_string(),
        prompt: "Replace the word `old` in hello.txt with `new`. Keep the plan to one line.".into(),
        resume: None,
        yolo: false,
        delegation: false,
        effort: Some("low".into()),
        instructions: None,
        edits_only: false,
        hidden: false,
        mode: RunMode::Plan,
        images: Vec::new(),
        attachments: Vec::new(),
        account: None,
    };
    let (tx, rx) = mpsc::channel();
    let handle = sc_adapters::spawn_turn(Default::default(), &spec, None, move |o| {
        let _ = tx.send(o);
    })
    .unwrap();
    let mut events = Vec::new();
    let mut planned = false;
    let status = loop {
        match rx
            .recv_timeout(std::time::Duration::from_secs(240))
            .unwrap()
        {
            RunOutput::Event(AgentEvent::ApprovalRequested { request }) => {
                println!("   asks: {} — {}", request.tool, request.summary);
                if request.is_plan() {
                    assert_eq!(std::fs::read_to_string(&file).unwrap(), "old\n");
                    println!("   plan:\n{}", request.shown().summary);
                    planned = true;
                }
                // Only the plan and then the edit of our own file.
                let ok = request.is_plan() || request.summary.ends_with("hello.txt");
                assert!(handle.answer(ApprovalAnswer::new(request.id, ok, false), "User"));
            }
            RunOutput::Event(e) => events.push(e),
            RunOutput::Delivered(_) => {}
            RunOutput::Exit(s) => break s,
        }
    };
    report("claude plan", &events, status);
    assert_eq!(status, RunStatus::Done);
    assert!(planned);
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "new");
    assert!(events.iter().any(|e| matches!(e,
        AgentEvent::Model { model, effort }
            if model.contains("sonnet") && effort.as_deref() == Some("low"))));
}

#[test]
#[ignore]
fn claude_reads_queued_messages_between_steps() {
    let dir = tempfile::tempdir().unwrap();
    let spec = RunSpec {
        continue_on_reset: None,
        session_id: uuid::Uuid::new_v4(),
        provider: Provider::Claude,
        model: Some("haiku".into()),
        workdir: dir.path().display().to_string(),
        prompt: "Run these three commands with the Bash tool, one call at a time, waiting for \
each: `sleep 8; echo one`, then `sleep 8; echo two`, then `sleep 8; echo three`. Then reply DONE. \
If I send more instructions meanwhile, follow them as well."
            .into(),
        resume: None,
        yolo: true,
        delegation: false,
        effort: None,
        instructions: None,
        edits_only: false,
        hidden: false,
        mode: RunMode::Manual,
        images: Vec::new(),
        attachments: Vec::new(),
        account: None,
    };
    let (tx, rx) = mpsc::channel();
    let handle = sc_adapters::spawn_turn(Default::default(), &spec, None, move |o| {
        let _ = tx.send(o);
    })
    .unwrap();
    let ids = [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()];
    let start = std::time::Instant::now();
    // Vad som hände och i vilken ordning.
    let mut log = Vec::new();
    let status = loop {
        let out = rx
            .recv_timeout(std::time::Duration::from_secs(240))
            .unwrap();
        let line = match out {
            RunOutput::Exit(s) => break s,
            RunOutput::Delivered(id) => {
                format!(
                    "delivered {}",
                    ids.iter().position(|i| *i == id).unwrap() + 1
                )
            }
            RunOutput::Event(AgentEvent::ToolCall { input, .. }) => {
                if !log.iter().any(|l: &String| l.starts_with("call")) {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    assert!(handle.inject_queued(ids[0], "Also end your reply with BANANA."));
                    assert!(handle.inject_queued(ids[1], "Also end your reply with KIWI."));
                }
                format!("call {input}")
            }
            RunOutput::Event(AgentEvent::Text { text }) => format!("text {text}"),
            RunOutput::Event(AgentEvent::Finished { ok }) => format!("result {ok}"),
            RunOutput::Event(e @ AgentEvent::User { .. }) => format!("{e:?}"),
            RunOutput::Event(_) => continue,
        };
        println!("{:6.1}s {line}", start.elapsed().as_secs_f32());
        log.push(line);
    };
    assert_eq!(status, RunStatus::Done);
    let at = |what: &str| log.iter().position(|l| l.contains(what)).expect(what);
    // Lästa i samma tur, före det andra steget.
    assert!(at("delivered 1") < at("echo two"), "{log:?}");
    assert!(at("delivered 2") < at("echo two"), "{log:?}");
    assert_eq!(log.iter().filter(|l| l.starts_with("result")).count(), 1);
    let replies = log.join("\n");
    assert!(
        replies.contains("BANANA") && replies.contains("KIWI"),
        "{log:?}"
    );
}

#[test]
#[ignore]
fn codex_effort_instructions_and_edits() {
    let dir = tempfile::tempdir().unwrap();
    let (e, s) = run(
        Provider::Codex,
        None,
        "low",
        "Create the file FIXES.md containing the line `- [ ] test` and nothing else. Then reply done.",
        true,
        dir.path(),
    );
    report("codex", &e, s);
    assert_eq!(s, RunStatus::Done);
    assert!(text(&e).contains("BANANA"));
    assert!(
        std::fs::read_to_string(dir.path().join("FIXES.md"))
            .unwrap()
            .contains("- [ ] test")
    );
    assert!(
        e.iter()
            .any(|e| matches!(e, AgentEvent::Context { window, .. } if *window > 0))
    );
    assert!(e.iter().any(|e| matches!(e, AgentEvent::Limits { .. })));
}

#[test]
#[ignore]
fn antigravity_effort_and_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let (e, s) = run(
        Provider::Antigravity,
        Some("claude-sonnet-5-5-low"),
        "low",
        "Reply with one word: hello.",
        false,
        dir.path(),
    );
    report("agy", &e, s);
    assert_eq!(s, RunStatus::Done);
}

#[test]
#[ignore]
fn usage_probe_local_reads_all_three_clis() {
    let readings = sc_adapters::usage::probe_local();
    assert_eq!(readings.len(), 3);
    for r in &readings {
        println!("== {} (at {}): {:?}", r.provider.label(), r.at, r.result);
    }
    for r in readings {
        let windows = r
            .result
            .unwrap_or_else(|e| panic!("{} failed: {e}", r.provider.label()));
        assert!(
            !windows.is_empty(),
            "{} returned no windows",
            r.provider.label()
        );
    }
}

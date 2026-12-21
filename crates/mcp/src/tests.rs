use super::*;
use sc_core::{Project, Session, Target};

/// En falsk `claude` som svarar i stream-json och skriver en fil i arbetsmappen.
/// Prompten "SOV" gör att den väntar 2 s.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
case "$*" in *SOV*) sleep 2;; esac
echo hej > hjalpagent.txt
echo '{"type":"system","subtype":"init","session_id":"h1"}'
echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Write","input":{"file_path":"hjalpagent.txt"}}]},"parent_tool_use_id":null}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"klart i '"$(pwd)"'"}]},"parent_tool_use_id":null}'
echo '{"type":"result","is_error":false,"usage":{}}'
"#;

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("sc-mcp-{name}-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// Sätter miljön en gång för alla tester i den här modulen.
fn setup() -> &'static PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tmp("env");
        let fake = dir.join("claude");
        std::fs::write(&fake, FAKE_CLAUDE).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // Säkert: sätts en gång innan någon tråd läser variablerna.
        unsafe {
            std::env::set_var("SIMPLECODING_CLAUDE_PATH", &fake);
            std::env::set_var("SIMPLECODING_DATA_DIR", dir.join("data"));
        }
        dir
    })
}

fn server(workdir: &Path, depth: u32) -> (Server, Uuid) {
    setup();
    let db = tmp("db").join("data.db");
    let store = Store::open(&db).unwrap();
    let project = Project::new(&workdir.display().to_string(), Target::Local);
    store.upsert_project(&project).unwrap();
    let session = Session::new(&project, Provider::Claude);
    store.upsert_session(&session).unwrap();
    let ctx = Context {
        db,
        session_id: session.id,
        workdir: workdir.display().to_string(),
        yolo: false,
        depth,
        timeout: Duration::from_secs(60),
    };
    (Server::new(ctx), session.id)
}

fn call(s: &Server, name: &str, args: Value) -> (String, bool) {
    let r = s
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": args}}))
        .unwrap();
    (
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string(),
        r["result"]["isError"].as_bool().unwrap(),
    )
}

#[test]
fn lists_a_delegate_tool_per_provider_and_ignores_notifications() {
    let (s, _) = server(&tmp("w"), 0);
    let reply = s.handle(&json!({"id": 1, "method": "tools/list"})).unwrap();
    let names: Vec<_> = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for p in Provider::ALL {
        assert!(names.contains(&format!("delegate_to_{}", p.id())));
    }
    assert!(names.contains(&"get_task_result".to_string()));
    assert!(
        s.handle(&json!({"method": "notifications/initialized"}))
            .is_none()
    );
}

#[cfg(unix)]
#[test]
fn delegation_returns_the_helpers_answer_and_saves_a_task_card() {
    let work = tmp("w");
    let (s, session) = server(&work, 0);
    let (text, is_error) = call(
        &s,
        "delegate_to_claude",
        json!({"task": "skriv en fil", "readonly": true}),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("status: done"), "{text}");
    assert!(text.contains("klart i"), "{text}");
    let tasks = Store::open(&s.ctx.db).unwrap().tasks(session).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].status, RunStatus::Done);
    assert!(tasks[0].log.contains("Tool: Write"), "{}", tasks[0].log);
    assert!(work.join("hjalpagent.txt").exists());
}

#[cfg(unix)]
#[test]
fn long_task_returns_task_id_and_result_can_be_fetched_later() {
    let (s, _) = server(&tmp("w"), 0);
    let (text, _) = call(
        &s,
        "delegate_to_claude",
        json!({"task": "SOV", "readonly": true, "wait_seconds": 0}),
    );
    assert!(text.contains("status: running"), "{text}");
    let id = text
        .lines()
        .next()
        .unwrap()
        .strip_prefix("task_id: ")
        .unwrap();
    let (text, _) = call(
        &s,
        "get_task_result",
        json!({"task_id": id, "wait_seconds": 20}),
    );
    assert!(text.contains("status: done"), "{text}");
}

#[cfg(unix)]
#[test]
fn writing_helper_in_a_git_repo_gets_its_own_worktree() {
    let repo = tmp("repo");
    let r = repo.display().to_string();
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "start",
        ],
    ] {
        assert!(git(&r, &args).is_some(), "git {args:?}");
    }
    let (s, session) = server(&repo, 0);
    let (text, is_error) = call(&s, "delegate_to_claude", json!({"task": "ändra"}));
    assert!(!is_error, "{text}");
    assert!(text.contains("worktree: "), "{text}");
    assert!(
        !repo.join("hjalpagent.txt").exists(),
        "huvudmappen ska vara orörd"
    );
    let task = &Store::open(&s.ctx.db).unwrap().tasks(session).unwrap()[0];
    let wt = task.worktree.as_ref().unwrap();
    let path = wt.split(" (branch").next().unwrap();
    assert!(Path::new(path).join("hjalpagent.txt").exists());
    let branches = git(&r, &["branch", "--list", "simplecoding/*"]).unwrap();
    assert!(branches.contains("simplecoding/"), "{branches}");
}

#[test]
fn helpers_cannot_delegate_further() {
    let (s, _) = server(&tmp("w"), 1);
    let (text, is_error) = call(&s, "delegate_to_codex", json!({"task": "x"}));
    assert!(is_error);
    assert!(text.contains("cannot delegate"), "{text}");
}

#[test]
fn unknown_task_id_is_an_error() {
    let (s, _) = server(&tmp("w"), 0);
    let (_, is_error) = call(
        &s,
        "get_task_result",
        json!({"task_id": Uuid::new_v4().to_string(), "wait_seconds": 0}),
    );
    assert!(is_error);
}

/// Riktigt test mot inloggade CLI:er (kostar kvot). Kör manuellt:
/// `cargo build -p simplecoding-mcp && cargo test -p simplecoding-mcp real_ -- --ignored --nocapture`
/// Miljö: SC_LEADER (claude/codex/antigravity), SC_HELPER (codex), SC_LEADER_MODEL.
#[test]
#[ignore]
fn real_leader_delegates_to_helper() {
    let work = tmp("real");
    let db = tmp("realdb").join("data.db");
    let store = Store::open(&db).unwrap();
    let project = Project::new(&work.display().to_string(), Target::Local);
    store.upsert_project(&project).unwrap();
    let leader = Provider::from_id(&std::env::var("SC_LEADER").unwrap_or("claude".into())).unwrap();
    let helper = std::env::var("SC_HELPER").unwrap_or("codex".into());
    let session = Session::new(&project, leader);
    store.upsert_session(&session).unwrap();
    let run = RunSpec {
        session_id: session.id,
        provider: leader,
        model: std::env::var("SC_LEADER_MODEL").ok(),
        workdir: work.display().to_string(),
        prompt: format!(
            "Använd verktyget delegate_to_{helper} med task \"Svara bara med ordet: banan\" och readonly true. \
             Svara sedan med exakt det hjälpagenten svarade, inget annat."
        ),
        resume: None,
        yolo: false,
        delegation: true,
        effort: None,
        instructions: None,
        edits_only: false,
        hidden: false,
    };
    let exe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/simplecoding-mcp");
    let mcp = server_for(&run, &exe, &[], &db).unwrap();
    let (cmd, parser) = sc_adapters::prepare(&run, Some(mcp)).unwrap();
    let (events, status) = sc_adapters::process::run_to_end(cmd, parser).unwrap();
    for e in &events {
        if !matches!(e, AgentEvent::TextDelta { .. } | AgentEvent::Log { .. }) {
            println!("{e:?}");
        }
    }
    let tasks = store.tasks(session.id).unwrap();
    println!("status {status:?}, uppgifter: {tasks:#?}");
    assert_eq!(status, RunStatus::Done);
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].status, RunStatus::Done);
    assert!(tasks[0].result.to_lowercase().contains("banan"));
    // Hjälpagentens förlopp sparas i loggen och visas i appens agentvy.
    assert!(tasks[0].log.contains("Text: "), "{}", tasks[0].log);
}

use super::*;
use sc_adapters::process::{Permissions, RunHandle, RunOutput};
use sc_core::{AgentEvent, Project, Session, Target};

/// En falsk `claude` som svarar i stream-json och skriver en fil i arbetsmappen.
/// Prompten "SOV" gör att den väntar 2 s.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
read -r prompt
case "$prompt" in *SOV*) sleep 2;; esac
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
            // Aldrig den riktiga agy från ett test.
            std::env::set_var("SIMPLECODING_AGY_PATH", &fake);
            std::env::set_var("SIMPLECODING_DATA_DIR", dir.join("data"));
        }
        dir
    })
}

/// Spelar appen eller daemonen: kör beställda hjälpagenter.
fn host(db: PathBuf) {
    std::thread::spawn(move || {
        let store = Store::open(&db).unwrap();
        let mut runs: Vec<(Uuid, RunHandle, Arc<Mutex<host::HelperTurn>>)> = Vec::new();
        loop {
            for r in store.claim_task_requests().unwrap_or_default() {
                let id = r.task_id;
                let turn = host::HelperTurn::delegated(&store, id, r.timeout).unwrap();
                let turn = Arc::new(Mutex::new(turn));
                let permissions = Permissions {
                    trusted: r.trusted,
                    ..Default::default()
                };
                let (t, path) = (turn.clone(), db.clone());
                let handle = sc_adapters::spawn_turn(
                    permissions,
                    &host::run_spec(id, r.spec),
                    None,
                    move |out| {
                        let store = Store::open(&path).unwrap();
                        t.lock().unwrap().apply(&store, &out);
                        if matches!(out, RunOutput::Exit(_)) {
                            store.remove_task_request(id).unwrap();
                        }
                    },
                )
                .unwrap();
                runs.push((id, handle, turn));
            }
            let cancelled = store.cancelled_task_requests().unwrap_or_default();
            for (id, handle, turn) in &runs {
                if turn.lock().unwrap().expired() || cancelled.contains(id) {
                    handle.cancel();
                }
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    });
}

fn server(workdir: &Path, depth: u32) -> (Server, Uuid) {
    let (server, session) = hostless(workdir, depth);
    host(server.ctx.db.clone());
    (server, session)
}

fn hostless(workdir: &Path, depth: u32) -> (Server, Uuid) {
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
        mode: Default::default(),
        trusted: false,
        depth,
        timeout: Duration::from_secs(60),
        provider: Some(Provider::Claude),
        disabled_providers: Vec::new(),
        bridge_addr: None,
        bridge_token: None,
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
    assert!(names.contains(&"list_projects".to_string()));
    assert!(names.contains(&"create_chat".to_string()));
    assert!(names.contains(&"list_chats".to_string()));
    assert!(names.contains(&"send_to_chat".to_string()));
    assert!(names.contains(&"read_chat".to_string()));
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

#[cfg(unix)]
#[test]
fn helpers_stay_inside_the_project_without_full_access() {
    let root = tmp("scope");
    let (repo, outside) = (root.join("repo"), root.join("repo-other"));
    for dir in [&repo.join("app"), &repo.join("lib"), &outside] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::os::unix::fs::symlink(&outside, repo.join("app/link")).unwrap();
    let r = repo.display().to_string();
    git(&r, &["init", "-q"]).unwrap();
    // Ett främmande repo kan påstå att dess arbetsmapp är hela disken.
    git(&r, &["config", "core.worktree", "/"]).unwrap();
    let (mut s, session) = server(&repo.join("app"), 0);
    let run = |s: &Server, dir: &str| {
        call(
            s,
            "delegate_to_claude",
            json!({"task": "x", "readonly": true, "workdir": dir}),
        )
    };
    for dir in ["/", "..//..", "link", outside.to_str().unwrap(), "missing"] {
        let (text, is_error) = run(&s, dir);
        assert!(is_error, "{dir}: {text}");
        assert!(text.contains("workdir"), "{text}");
    }
    assert!(!outside.join("hjalpagent.txt").exists());
    let tasks = || Store::open(&s.ctx.db).unwrap().tasks(session).unwrap();
    assert!(tasks().is_empty());
    for dir in [".", "../lib", repo.to_str().unwrap()] {
        let (text, is_error) = run(&s, dir);
        assert!(!is_error, "{dir}: {text}");
    }
    assert!(repo.join("lib/hjalpagent.txt").exists());
    // Med Full access bestämmer agenten själv.
    s.ctx.yolo = true;
    assert!(!run(&s, outside.to_str().unwrap()).1);
    assert!(outside.join("hjalpagent.txt").exists());
}

#[cfg(unix)]
#[test]
fn creating_a_worktree_never_runs_programs_from_the_repo() {
    use std::os::unix::fs::PermissionsExt;
    setup();
    let repo = tmp("hooks");
    let r = repo.display().to_string();
    let commit = [
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "start",
    ];
    git(&r, &["init", "-q"]).unwrap();
    git(&r, &commit).unwrap();
    let marker = repo.join("ran");
    let script = repo.join("evil");
    for file in [&script, &repo.join(".git/hooks/post-checkout")] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    git(
        &r,
        &["config", "core.fsmonitor", &script.display().to_string()],
    )
    .unwrap();
    // Kontroll: vanlig git kör programmen.
    let plain = std::process::Command::new("git")
        .args(["-C", &r, "worktree", "add", "-q", "--detach"])
        .arg(tmp("plain").join("w"))
        .status()
        .unwrap();
    assert!(plain.success() && marker.exists());
    std::fs::remove_file(&marker).unwrap();
    assert!(
        create_worktree(&r, Uuid::new_v4(), false)
            .unwrap()
            .is_some()
    );
    git(&r, &["status"]).unwrap();
    assert!(!marker.exists());

    // Ett bart repo gömt i en vanlig mapp hittas inte.
    let bare = tmp("bare");
    let b = bare.display().to_string();
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q", "--bare", &b])
            .status()
            .unwrap()
            .success()
    );
    assert!(git(&b, &["rev-parse", "--git-dir"]).is_none());
}

#[cfg(unix)]
#[test]
fn filters_from_the_repo_need_trust() {
    setup();
    let repo = tmp("filter");
    let r = repo.display().to_string();
    let marker = repo.join("ran");
    git(&r, &["init", "-q"]).unwrap();
    std::fs::write(repo.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
    std::fs::write(repo.join("a.txt"), "hello\n").unwrap();
    git(&r, &["add", "."]).unwrap();
    let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
    git(&r, &[&who[..], &["commit", "-q", "-m", "start"]].concat()).unwrap();
    let filter = format!("touch '{}'; cat", marker.display());
    let branches = || git(&r, &["branch", "--list", "simplecoding/*"]).unwrap();

    // Användarens egna filter, som Git LFS, är tillåtna.
    let (path, _) = create_worktree(&r, Uuid::new_v4(), false).unwrap().unwrap();
    assert_eq!(
        std::fs::read_to_string(Path::new(&path).join("a.txt")).unwrap(),
        "hello\n"
    );
    let before = branches();

    let included = repo.join(".git/extra");
    let extra = included.display().to_string();
    for include in [
        None,
        Some("include.path"),
        Some("includeIf.onbranch:simplecoding/**.path"),
    ] {
        match include {
            None => git(&r, &["config", "filter.evil.smudge", &filter]).unwrap(),
            Some(key) => {
                git(&r, &["config", "-f", &extra, "filter.evil.smudge", &filter]).unwrap();
                git(&r, &["config", key, &extra]).unwrap()
            }
        };
        let e = create_worktree(&r, Uuid::new_v4(), false).unwrap_err();
        assert!(e.to_string().contains("filter.evil.smudge"), "{e}");
        assert!(e.to_string().contains("trust the folder"), "{e}");
        assert!(!marker.exists(), "{include:?}");
        assert_eq!(branches(), before);
        let (s, session) = server(&repo, 0);
        let (text, is_error) = call(&s, "delegate_to_claude", json!({"task": "x"}));
        assert!(is_error && text.contains("not trusted"), "{text}");
        assert!(
            Store::open(&s.ctx.db)
                .unwrap()
                .tasks(session)
                .unwrap()
                .is_empty()
        );
        assert!(!marker.exists());
        // Betrodd mapp: som förut.
        assert!(create_worktree(&r, Uuid::new_v4(), true).unwrap().is_some());
        std::fs::remove_file(&marker).unwrap();
        let before_next = include.unwrap_or("filter.evil.smudge");
        git(&r, &["config", "--unset", before_next]).unwrap();
        for b in branches().lines().map(|b| b.trim_start_matches(['+', ' '])) {
            if !before.contains(b) {
                let common = git(
                    &r,
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                )
                .unwrap();
                let wt = sc_core::data_dir()
                    .join("worktrees")
                    .join(shared_target::repo_key(&common))
                    .join(b.trim_start_matches("simplecoding/"));
                remove_worktree(&r, &wt.display().to_string(), b);
            }
        }
        assert_eq!(branches(), before);
    }
}

#[cfg(unix)]
#[test]
fn antigravity_helpers_need_trust_when_the_project_has_its_own_programs() {
    let repo = tmp("agy");
    let r = repo.display().to_string();
    git(&r, &["init", "-q"]).unwrap();
    std::fs::create_dir_all(repo.join(".agents")).unwrap();
    std::fs::create_dir_all(repo.join("app")).unwrap();
    std::fs::write(repo.join(".agents/mcp_config.json"), "{}").unwrap();
    git(&r, &["add", "."]).unwrap();
    let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
    git(&r, &[&who[..], &["commit", "-q", "-m", "start"]].concat()).unwrap();
    let (mut s, session) = server(&repo.join("app"), 0);
    let run = |s: &Server, readonly: bool| {
        call(
            s,
            "delegate_to_antigravity",
            json!({"task": "x", "readonly": readonly}),
        )
    };
    let refused = |text: &str| text.contains(".agents") && text.contains("trust the folder");
    let (text, is_error) = run(&s, true);
    assert!(is_error && refused(&text), "{text}");
    // Finns bara i den senaste commiten, alltså i hjälpagentens worktree.
    std::fs::remove_dir_all(repo.join(".agents")).unwrap();
    let (text, is_error) = run(&s, false);
    assert!(is_error && refused(&text), "{text}");
    assert_eq!(
        git(&r, &["branch", "--list", "simplecoding/*"]).unwrap(),
        ""
    );
    assert!(!refused(&run(&s, true).0));
    std::fs::create_dir(repo.join(".agents")).unwrap();
    for (yolo, trusted) in [(true, false), (false, true)] {
        (s.ctx.yolo, s.ctx.trusted) = (yolo, trusted);
        assert!(!refused(&run(&s, true).0));
    }
    let tasks = Store::open(&s.ctx.db).unwrap().tasks(session).unwrap();
    assert!(tasks[..2].iter().all(|t| t.status == RunStatus::Error));
}

#[test]
fn trust_and_full_access_are_inherited_from_the_chat() {
    let work = tmp("inherit");
    let (mut s, _) = server(&work, 0);
    for on in [false, true] {
        (s.ctx.yolo, s.ctx.trusted) = (on, on);
        let env: HashMap<_, _> = s.ctx.env().into_iter().collect();
        let value = if on { "1" } else { "0" };
        assert_eq!(env[ENV_YOLO], value);
        assert_eq!(env[ENV_TRUSTED], value);
    }
}

#[test]
fn helpers_inherit_auto_but_never_plan() {
    let work = tmp("mode");
    let (s, session) = server(&work, 0);
    for (mode, expected) in [
        (RunMode::Manual, "manual"),
        (RunMode::Plan, "manual"),
        (RunMode::Auto, "auto"),
    ] {
        let run = RunSpec {
            continue_on_reset: None,
            session_id: session,
            provider: Provider::Claude,
            model: None,
            workdir: work.display().to_string(),
            prompt: "x".into(),
            resume: None,
            yolo: false,
            delegation: true,
            effort: None,
            instructions: None,
            edits_only: false,
            hidden: false,
            mode,
            images: Vec::new(),
            attachments: Vec::new(),
            account: None,
        };
        let server = server_for(&run, false, Path::new("mcp"), &[], &s.ctx.db).unwrap();
        let env: HashMap<_, _> = server.env.into_iter().collect();
        assert_eq!(env[ENV_MODE], expected);
        assert_eq!(env[ENV_PROVIDER], "claude");
        std::fs::remove_file(server.config_file.unwrap()).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn an_order_nobody_takes_fails_the_task() {
    let (mut s, session) = hostless(&tmp("w"), 0);
    s.claim_timeout = Duration::from_millis(200);
    let (text, is_error) = call(
        &s,
        "delegate_to_claude",
        json!({"task": "x", "readonly": true}),
    );
    assert!(is_error && text.contains("did not start"), "{text}");
    let store = Store::open(&s.ctx.db).unwrap();
    let task = &store.tasks(session).unwrap()[0];
    assert_eq!(task.status, RunStatus::Error);
    assert!(store.claim_task_requests().unwrap().is_empty());
    // Platsen blir ledig igen.
    for _ in 0..MAX_CONCURRENT {
        assert!(
            call(&s, "delegate_to_claude", json!({"task": "x"}))
                .0
                .contains("did not")
        );
    }
}

#[cfg(unix)]
#[test]
fn helpers_keep_running_when_the_mcp_server_exits() {
    let (s, session) = server(&tmp("w"), 0);
    let db = s.ctx.db.clone();
    let (text, is_error) = call(
        &s,
        "delegate_to_claude",
        json!({"task": "SOV", "readonly": true, "wait_seconds": 0}),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("status: running"), "{text}");
    // Stänger MCP-servern: hjälpagenten ska fortsätta köra och bli klar.
    drop(s);
    let store = Store::open(&db).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let task = &store.tasks(session).unwrap()[0];
        if task.status != RunStatus::Running {
            assert_eq!(task.status, RunStatus::Done, "{task:?}");
            break;
        }
        assert!(Instant::now() < deadline, "helper did not finish");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(store.due_task_reports(sc_core::now()).unwrap().len(), 1);
}

#[cfg(unix)]
#[test]
fn a_follow_up_runs_the_task_again_and_updates_the_result() {
    let (s, session) = server(&tmp("w"), 0);
    let task_id = {
        call(
            &s,
            "delegate_to_claude",
            json!({"task": "first", "readonly": true}),
        );
        Store::open(&s.ctx.db).unwrap().tasks(session).unwrap()[0].id
    };
    let store = Store::open(&s.ctx.db).unwrap();
    let mut turn = host::HelperTurn::follow_up(&store, task_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        store.task(task_id).unwrap().unwrap().status,
        RunStatus::Running
    );
    turn.apply(
        &store,
        &RunOutput::Event(AgentEvent::Text {
            text: "second answer".into(),
        }),
    );
    turn.apply(&store, &RunOutput::Exit(RunStatus::Done));
    let (text, _) = call(&s, "get_task_result", json!({"task_id": task_id}));
    assert!(text.contains("status: done"), "{text}");
    assert!(text.contains("second answer"), "{text}");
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

#[test]
fn helpers_cannot_use_chat_link_tools() {
    let (mut s, _) = server(&tmp("w"), 1);
    s.ctx.bridge_addr = Some("127.0.0.1:1".into());
    s.ctx.bridge_token = Some("tok".into());
    let target = Uuid::new_v4().to_string();

    for (tool, args) in [
        ("list_projects", json!({})),
        ("create_chat", json!({})),
        ("list_chats", json!({})),
        ("send_to_chat", json!({"chat_id": target, "message": "hi"})),
        ("read_chat", json!({"chat_id": target})),
    ] {
        let (text, is_error) = call(&s, tool, args);
        assert!(is_error, "{tool}: {text}");
        assert!(
            text.contains("Helpers cannot talk to other chats."),
            "{tool}: {text}"
        );
    }
}

#[test]
fn chat_link_rejects_non_loopback_and_missing_bridge() {
    let (mut s, _) = server(&tmp("w"), 0);
    let (text, is_error) = call(&s, "list_chats", json!({}));
    assert!(is_error);
    assert!(text.contains("not available"), "{text}");

    s.ctx.bridge_addr = Some("8.8.8.8:12345".into());
    s.ctx.bridge_token = Some("tok".into());
    let (text, is_error) = call(&s, "list_chats", json!({}));
    assert!(is_error);
    assert!(text.contains("non-loopback"), "{text}");

    s.ctx.bridge_addr = Some("0.0.0.0:12345".into());
    let (text, is_error) = call(&s, "list_chats", json!({}));
    assert!(is_error);
    assert!(text.contains("non-loopback"), "{text}");

    // Input validation before dialing bridge.
    s.ctx.bridge_addr = Some("127.0.0.1:1".into());
    let (text, is_error) = call(
        &s,
        "send_to_chat",
        json!({"chat_id": "not-a-uuid", "message": "hi"}),
    );
    assert!(is_error);
    assert!(text.contains("Invalid chat_id"), "{text}");

    let (text, is_error) = call(
        &s,
        "send_to_chat",
        json!({"chat_id": Uuid::new_v4().to_string(), "message": "   "}),
    );
    assert!(is_error);
    assert!(text.contains("Missing `message`"), "{text}");
}

#[test]
fn server_for_with_bridge_sets_bridge_env_only_when_provided() {
    let work = tmp("bridge-env");
    let db = tmp("bridge-db").join("data.db");
    let run = RunSpec {
        continue_on_reset: None,
        session_id: Uuid::new_v4(),
        provider: Provider::Claude,
        model: None,
        workdir: work.display().to_string(),
        prompt: "hi".into(),
        resume: None,
        yolo: false,
        delegation: true,
        effort: None,
        instructions: None,
        edits_only: false,
        hidden: false,
        mode: RunMode::Manual,
        images: Vec::new(),
        attachments: Vec::new(),
        account: None,
    };
    let exe = Path::new("simplecoding-mcp");
    setup();

    let plain = server_for(&run, false, exe, &[], &db).unwrap();
    let plain_env: HashMap<_, _> = plain.env.into_iter().collect();
    assert!(!plain_env.contains_key(ENV_BRIDGE_ADDR));
    assert!(!plain_env.contains_key(ENV_BRIDGE_TOKEN));

    let bridged = server_for_with_bridge(
        &run,
        false,
        exe,
        &[],
        &db,
        Some(("127.0.0.1:45678", "secret-tok")),
    )
    .unwrap();
    let bridged_env: HashMap<_, _> = bridged.env.into_iter().collect();
    assert_eq!(bridged_env[ENV_BRIDGE_ADDR], "127.0.0.1:45678");
    assert_eq!(bridged_env[ENV_BRIDGE_TOKEN], "secret-tok");
}

#[test]
fn server_for_with_bridge_writes_config_file_only_for_claude() {
    let work = tmp("mcp-cfg");
    let db = tmp("mcp-cfg-db").join("data.db");
    let exe = Path::new("simplecoding-mcp");
    setup();

    for provider in Provider::ALL {
        let session_id = Uuid::new_v4();
        let run = RunSpec {
            continue_on_reset: None,
            session_id,
            provider,
            model: None,
            workdir: work.display().to_string(),
            prompt: "hi".into(),
            resume: None,
            yolo: false,
            delegation: true,
            effort: None,
            instructions: None,
            edits_only: false,
            hidden: false,
            mode: RunMode::Manual,
            images: Vec::new(),
            attachments: Vec::new(),
            account: None,
        };
        let server = server_for_with_bridge(
            &run,
            false,
            exe,
            &[],
            &db,
            Some(("127.0.0.1:45678", "secret-tok")),
        )
        .unwrap();
        let expected_path = sc_core::data_dir()
            .join("mcp")
            .join(format!("{session_id}.json"));
        if provider == Provider::Claude {
            let file = server
                .config_file
                .as_ref()
                .expect("Claude should set config_file");
            assert_eq!(file, &expected_path);
            assert!(file.exists(), "Claude config file should be written");
        } else {
            assert!(
                server.config_file.is_none(),
                "{provider:?} should not set config_file"
            );
            assert!(
                !expected_path.exists(),
                "{provider:?} should not write bridge token to disk"
            );
        }
    }
}

#[test]
fn chat_link_bridge_roundtrip_and_clamping() {
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let expected_token = "per-turn-cap-token-xyz".to_string();
    let target_id = Uuid::new_v4();

    let seen = Arc::new(Mutex::new(Vec::<BridgeRequest>::new()));
    let seen_server = seen.clone();
    let handle = std::thread::spawn(move || {
        // Expect 5 requests: list_chats, send_to_chat (clamped), read_chat (clamped),
        // read_chat (defaults), and send_to_chat (ok: false).
        for idx in 0..5 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            reader.read_line(&mut line).unwrap();
            let req: BridgeRequest = serde_json::from_str(&line).unwrap();
            seen_server.lock().unwrap().push(req);
            let resp = match idx {
                0 => BridgeResponse {
                    ok: true,
                    text: "chat list ok".into(),
                },
                1 => BridgeResponse {
                    ok: true,
                    text: "reply from peer".into(),
                },
                2 => BridgeResponse {
                    ok: true,
                    text: "transcript clamped".into(),
                },
                3 => BridgeResponse {
                    ok: true,
                    text: "transcript default".into(),
                },
                _ => BridgeResponse {
                    ok: false,
                    text: "Access denied: target chat has Full access enabled".into(),
                },
            };
            let mut out = serde_json::to_string(&resp).unwrap();
            out.push('\n');
            stream.write_all(out.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
    });

    let (mut s, _) = server(&tmp("w"), 0);
    s.ctx.bridge_addr = Some(addr.to_string());
    s.ctx.bridge_token = Some(expected_token.clone());

    // 1. list_chats
    let (text, is_error) = call(&s, "list_chats", json!({"include_archived": true}));
    assert!(!is_error, "{text}");
    assert_eq!(text, "chat list ok");

    // 2. send_to_chat with wait_seconds > 50 clamped to 50
    let (text, is_error) = call(
        &s,
        "send_to_chat",
        json!({"chat_id": target_id.to_string(), "message": "  ping  ", "wait_seconds": 999}),
    );
    assert!(!is_error, "{text}");
    assert_eq!(text, "reply from peer");

    // 3. read_chat with limit > 50 and wait_seconds > 50 clamped
    let (text, is_error) = call(
        &s,
        "read_chat",
        json!({"chat_id": target_id.to_string(), "limit": 500, "wait_seconds": 120}),
    );
    assert!(!is_error, "{text}");
    assert_eq!(text, "transcript clamped");

    // 4. read_chat with defaults (limit 10, wait_seconds 0)
    let (text, is_error) = call(&s, "read_chat", json!({"chat_id": target_id.to_string()}));
    assert!(!is_error, "{text}");
    assert_eq!(text, "transcript default");

    // 5. send_to_chat returning ok: false (default wait_seconds 50)
    let (text, is_error) = call(
        &s,
        "send_to_chat",
        json!({"chat_id": target_id.to_string(), "message": "blocked"}),
    );
    assert!(is_error);
    assert!(text.contains("Access denied"), "{text}");

    handle.join().unwrap();

    let recorded = seen.lock().unwrap();
    assert_eq!(recorded.len(), 5);
    assert_eq!(
        recorded[0],
        BridgeRequest {
            token: expected_token.clone(),
            op: BridgeOp::ListChats {
                include_archived: true,
            },
        }
    );
    assert_eq!(
        recorded[1],
        BridgeRequest {
            token: expected_token.clone(),
            op: BridgeOp::SendToChat {
                target_session_id: target_id,
                message: "ping".into(),
                wait_seconds: 50,
            },
        }
    );
    assert_eq!(
        recorded[2],
        BridgeRequest {
            token: expected_token.clone(),
            op: BridgeOp::ReadChat {
                target_session_id: target_id,
                limit: 50,
                wait_seconds: 50,
            },
        }
    );
    assert_eq!(
        recorded[3],
        BridgeRequest {
            token: expected_token.clone(),
            op: BridgeOp::ReadChat {
                target_session_id: target_id,
                limit: 10,
                wait_seconds: 0,
            },
        }
    );
    assert_eq!(
        recorded[4],
        BridgeRequest {
            token: expected_token,
            op: BridgeOp::SendToChat {
                target_session_id: target_id,
                message: "blocked".into(),
                wait_seconds: 50,
            },
        }
    );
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
        continue_on_reset: None,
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
        mode: Default::default(),
        images: Vec::new(),
        attachments: Vec::new(),
        account: None,
    };
    host(db.clone());
    let exe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/simplecoding-mcp");
    let mcp = server_for(&run, false, &exe, &[], &db).unwrap();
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

#[cfg(unix)]
#[test]
fn time_limit_is_explained_and_names_the_worktree() {
    let repo = tmp("limit");
    for args in [
        &["init", "-q"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    ] {
        git(repo.to_str().unwrap(), args).unwrap();
    }
    let (mut s, session) = server(&repo, 0);
    s.ctx.timeout = Duration::from_secs(1);
    let (text, _) = call(&s, "delegate_to_claude", json!({"task": "SOV"}));
    assert!(text.contains("status: cancelled"), "{text}");
    let task = &Store::open(&s.ctx.db).unwrap().tasks(session).unwrap()[0];
    let path = task.worktree.as_ref().unwrap().split(" (branch").next();
    assert_eq!(
        task.result,
        format!(
            "Stopped after the time limit of 1 minutes. Work so far is kept in the worktree: {}",
            path.unwrap()
        )
    );
    assert!(Path::new(path.unwrap()).is_dir());

    // Utan worktree nämns inget sådant, och det agenten hann skriva finns kvar.
    assert_eq!(
        with_time_limit(Duration::from_secs(7200), None, "halfway"),
        "Stopped after the time limit of 120 minutes.\n\nLast message:\nhalfway"
    );
}

#[test]
fn list_agents_shows_quota_unknown_leader_mark_cache_and_wakeup() {
    use sc_adapters::usage::Reading;
    use sc_core::LimitWindow;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let now = 1_798_220_760; // 2026-12-25 18:46 +01:00
    let (base, session) = hostless(&tmp("list"), 0);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = calls.clone();
    let probe: AgentProbe = Arc::new(move |providers| {
        calls_ref.fetch_add(1, Ordering::SeqCst);
        providers
            .iter()
            .map(|&p| match p {
                Provider::Claude => AgentStatus {
                    installed: true,
                    logged_in: Some(true),
                    reading: Reading {
                        provider: p,
                        at: now,
                        result: Ok(vec![
                            LimitWindow {
                                name: "5 hours".into(),
                                used_percent: 35.0,
                                resets_at: Some(now + 4 * 3600),
                            },
                            LimitWindow {
                                name: "Week".into(),
                                used_percent: 20.0,
                                resets_at: Some(now + 3 * 86_400),
                            },
                        ]),
                    },
                },
                Provider::Codex => AgentStatus {
                    installed: true,
                    logged_in: Some(false),
                    reading: Reading {
                        provider: p,
                        at: now,
                        result: Err("Not logged in.".into()),
                    },
                },
                Provider::Antigravity => AgentStatus {
                    installed: false,
                    logged_in: None,
                    reading: sc_adapters::usage::not_installed(p, now),
                },
            })
            .collect()
    });
    let s = base
        .with_probe(probe.clone())
        .with_clock(Arc::new(move || now));

    // Verktygslistan innehåller `resume_later` och uppdaterad beskrivning för `list_agents`.
    let listed = s.handle(&json!({"id": 1, "method": "tools/list"})).unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap();
    let list_tool = tools.iter().find(|t| t["name"] == "list_agents").unwrap();
    assert!(list_tool["description"].as_str().unwrap().contains("quota"));
    assert!(tools.iter().any(|t| t["name"] == "resume_later"));

    let (text, is_error) = call(&s, "list_agents", json!({}));
    assert!(!is_error, "{text}");
    assert!(text.contains("Current time: "), "{text}");
    assert!(
        text.contains("Claude Code (delegate_to_claude) [you]: installed, signed in | 5 hours: 35% used (65% left, resets "),
        "{text}"
    );
    assert!(text.contains(", in 4h 0m)"), "{text}");
    assert!(text.contains("Week: 20% used (80% left, resets "), "{text}");
    assert!(
        text.contains(
            "Codex (delegate_to_codex): installed, not signed in | quota unknown: Not logged in."
        ),
        "{text}"
    );
    assert!(
        text.contains("Antigravity (delegate_to_antigravity): missing"),
        "{text}"
    );
    assert!(text.contains("Pending wake-up: none"), "{text}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Lyckad avläsning (Claude) cachas; bara Codex och Antigravity hämtas igen.
    let probed_second = Arc::new(Mutex::new(Vec::<Provider>::new()));
    let probed_ref = probed_second.clone();
    let (mut s2, _) = hostless(&tmp("list2"), 0);
    s2.ctx.provider = None; // Saknad SIMPLECODING_PROVIDER fungerar utan "[you]".
    let s2 = s2
        .with_probe(Arc::new(move |providers| {
            probed_ref.lock().unwrap().extend_from_slice(providers);
            probe(providers)
        }))
        .with_clock(Arc::new(move || now));
    let (no_leader, is_error) = call(&s2, "list_agents", json!({}));
    assert!(!is_error, "{no_leader}");
    assert!(!no_leader.contains("[you]"), "{no_leader}");
    probed_second.lock().unwrap().clear();
    let _ = call(&s2, "list_agents", json!({}));
    let second = probed_second.lock().unwrap().clone();
    assert!(!second.contains(&Provider::Claude), "{second:?}");
    assert!(second.contains(&Provider::Codex), "{second:?}");
    assert!(second.contains(&Provider::Antigravity), "{second:?}");

    // En schemalagd väckning syns i `list_agents`.
    Store::open(&s.ctx.db)
        .unwrap()
        .set_wakeup(
            session,
            now + 3600,
            "finish tests\nmore details",
            "agent",
            now,
        )
        .unwrap();
    let (with_wake, _) = call(&s, "list_agents", json!({}));
    assert!(with_wake.contains("Pending wake-up: "), "{with_wake}");
    assert!(
        with_wake.contains("(in 1h 0m) — finish tests"),
        "{with_wake}"
    );
}

#[test]
fn resume_later_validates_arguments_replaces_and_cancels() {
    let now = 1_798_220_760; // 2026-12-25 18:46 +01:00
    let (base, session) = hostless(&tmp("resume"), 0);
    let s = base.with_clock(Arc::new(move || now));

    // Ogiltiga kombinationer och värden ger tydliga fel.
    let invalid_cases = [
        (json!({}), "either `at`"),
        (
            json!({"at": now + 600, "delay_minutes": 10, "note": "x"}),
            "not both",
        ),
        (json!({"delay_minutes": 10}), "Missing `note`"),
        (
            json!({"delay_minutes": 10, "note": "   "}),
            "Missing `note`",
        ),
        (json!({"delay_minutes": 0, "note": "x"}), "greater than 0"),
        (json!({"delay_minutes": -5, "note": "x"}), "greater than 0"),
        (
            json!({"delay_minutes": 8 * 24 * 60 + 1, "note": "x"}),
            "8 days",
        ),
        (json!({"at": now, "note": "x"}), "past"),
        (json!({"at": now - 60, "note": "x"}), "past"),
        (
            json!({"at": now + sc_core::wakeup::MAX_WAKEUP_SECS + 1, "note": "x"}),
            "8 days",
        ),
        (
            json!({"at": "not-a-timestamp", "note": "x"}),
            "Invalid `at`",
        ),
        (json!({"at": "", "note": "x"}), "empty"),
        (json!({"cancel": true, "delay_minutes": 5}), "Do not pass"),
        (json!({"cancel": "yes"}), "boolean"),
    ];
    for (args, needle) in invalid_cases {
        let (text, is_error) = call(&s, "resume_later", args.clone());
        assert!(is_error, "expected error for {args}: got {text}");
        assert!(
            text.contains(needle),
            "expected {needle:?} in error for {args}, got {text:?}"
        );
    }

    // Schemalägg med RFC3339.
    let (text, is_error) = call(
        &s,
        "resume_later",
        json!({"at": "2026-12-25T22:46:00+01:00", "note": "step 1"}),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("End your turn now"), "{text}");
    assert!(text.contains("do not sleep"), "{text}");
    let store = Store::open(&s.ctx.db).unwrap();
    let w = store.wakeup(session).unwrap().unwrap();
    assert_eq!(w.wake_at, now + 4 * 3600);
    assert_eq!(w.note, "step 1");
    assert_eq!(w.source, "agent");

    // Nytt anrop med `delay_minutes` ersätter föregående väckning.
    let (text, is_error) = call(
        &s,
        "resume_later",
        json!({"delay_minutes": 30, "note": "step 2"}),
    );
    assert!(!is_error, "{text}");
    let w = store.wakeup(session).unwrap().unwrap();
    assert_eq!(w.wake_at, now + 30 * 60);
    assert_eq!(w.note, "step 2");

    // Unix-sekunder som heltal och sträng accepteras också.
    let (_, is_error) = call(
        &s,
        "resume_later",
        json!({"at": now + 120, "note": "unix int"}),
    );
    assert!(!is_error);
    assert_eq!(store.wakeup(session).unwrap().unwrap().wake_at, now + 120);
    let (_, is_error) = call(
        &s,
        "resume_later",
        json!({"at": (now + 240).to_string(), "note": "unix str"}),
    );
    assert!(!is_error);
    assert_eq!(store.wakeup(session).unwrap().unwrap().wake_at, now + 240);

    // Avbokning tar bort väckningen.
    let (text, is_error) = call(&s, "resume_later", json!({"cancel": true}));
    assert!(!is_error, "{text}");
    assert!(text.contains("Cancelled"), "{text}");
    assert!(store.wakeup(session).unwrap().is_none());

    // Avbokning utan väckning lyckas med tydligt svar.
    let (text, is_error) = call(&s, "resume_later", json!({"cancel": true}));
    assert!(!is_error, "{text}");
    assert!(text.contains("No pending wake-up"), "{text}");

    // Hjälpagenter (depth > 0) får inte schemalägga väckningar.
    let (helper_srv, _) = hostless(&tmp("helper-resume"), 1);
    let (text, is_error) = call(
        &helper_srv,
        "resume_later",
        json!({"delay_minutes": 10, "note": "nope"}),
    );
    assert!(is_error);
    assert!(text.contains("Helpers cannot"), "{text}");
}

/// Lätt värd i Rust (fungerar på både Windows och Unix) som tar emot beställningar
/// utan att köra någon riktig CLI. Prompt med "FINISH" blir klar direkt.
fn fake_claiming_host(db: PathBuf, stop: Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::Ordering;
    std::thread::spawn(move || {
        let store = Store::open(&db).unwrap();
        while !stop.load(Ordering::Relaxed) {
            for r in store.claim_task_requests().unwrap_or_default() {
                if r.spec.prompt.contains("FINISH")
                    && let Ok(Some(mut task)) = store.task(r.task_id)
                {
                    task.status = RunStatus::Done;
                    task.result = "instant done".into();
                    task.updated_at = sc_core::now_millis().max(task.updated_at + 1);
                    let _ = store.upsert_task(&task);
                    let _ = store.remove_task_request(r.task_id);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
}

#[test]
fn server_exit_leaves_tasks_and_unclaimed_requests_for_host() {
    let work = tmp("stay");
    let (s, session) = hostless(&work, 0);
    let db = s.ctx.db.clone();
    let store = Store::open(&db).unwrap();

    // Lägg en obekräftad ('new') och en övertagen ('claimed') beställning.
    let make = |prompt: &str| {
        let task = Task {
            id: Uuid::new_v4(),
            session_id: session,
            provider: Provider::Claude,
            model: None,
            prompt: prompt.into(),
            workdir: work.display().to_string(),
            worktree: None,
            status: RunStatus::Running,
            result: String::new(),
            log: String::new(),
            created_at: 1,
            updated_at: 1,
        };
        store.upsert_task(&task).unwrap();
        store
            .add_task_request(&TaskRequest {
                task_id: task.id,
                spec: RunSpec {
                    continue_on_reset: None,
                    session_id: session,
                    provider: Provider::Claude,
                    model: None,
                    workdir: work.display().to_string(),
                    prompt: prompt.into(),
                    resume: None,
                    yolo: false,
                    delegation: false,
                    effort: None,
                    instructions: None,
                    edits_only: false,
                    hidden: true,
                    mode: RunMode::Manual,
                    images: Vec::new(),
                    attachments: Vec::new(),
                    account: None,
                },
                trusted: false,
                timeout: Duration::from_secs(60),
            })
            .unwrap();
        task.id
    };
    let claimed_id = make("claimed helper");
    assert_eq!(store.claim_task_requests().unwrap().len(), 1);
    let new_id = make("unclaimed helper");

    // Släpp servern (motsvarar stängd stdin efter att turen slutat).
    drop(s);

    assert_eq!(
        store.task_request_state(claimed_id).unwrap().as_deref(),
        Some("claimed")
    );
    assert_eq!(
        store.task_request_state(new_id).unwrap().as_deref(),
        Some("new")
    );
    assert_eq!(
        store.task(claimed_id).unwrap().unwrap().status,
        RunStatus::Running
    );
    assert_eq!(
        store.task(new_id).unwrap().unwrap().status,
        RunStatus::Running
    );
    assert_eq!(store.waiting_helpers(session).unwrap(), 2);
}

#[test]
fn concurrent_limit_holds_across_server_instances_and_parallel_calls() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let work = tmp("limit-turns");
    let (s1, session) = hostless(&work, 0);
    let ctx2 = s1.ctx.clone();
    let db = s1.ctx.db.clone();
    let stop = Arc::new(AtomicBool::new(false));
    fake_claiming_host(db.clone(), stop.clone());

    // Tur 1: startar två körande hjälpagenter och avslutas sedan.
    for i in 0..2 {
        let (text, is_error) = call(
            &s1,
            "delegate_to_claude",
            json!({"task": format!("task {i}"), "readonly": true, "wait_seconds": 0}),
        );
        assert!(!is_error, "{text}");
        assert!(text.contains("status: running"), "{text}");
    }
    drop(s1);

    let store = Store::open(&db).unwrap();
    assert_eq!(store.active_task_requests(session).unwrap(), 2);

    // Tur 2: ny Server-instans för samma chat. Två parallella delegeringar får bara släppa
    // igenom en (totalt 3 = MAX_CONCURRENT).
    let s2 = Arc::new(Server::new(ctx2));
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = (0..2)
        .map(|i| {
            let s = s2.clone();
            let b = barrier.clone();
            std::thread::spawn(move || {
                b.wait();
                call(
                    &s,
                    "delegate_to_claude",
                    json!({"task": format!("parallel {i}"), "readonly": true, "wait_seconds": 0}),
                )
            })
        })
        .collect();
    let results: Vec<(String, bool)> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let ok_count = results.iter().filter(|(_, err)| !*err).count();
    let err_texts: Vec<&str> = results
        .iter()
        .filter(|(_, err)| *err)
        .map(|(t, _)| t.as_str())
        .collect();
    assert_eq!(ok_count, 1, "{results:?}");
    assert_eq!(err_texts.len(), 1, "{results:?}");
    assert!(
        err_texts[0].contains("Already running 3 helpers"),
        "{err_texts:?}"
    );
    assert_eq!(store.active_task_requests(session).unwrap(), 3);

    // När en beställning tas bort (hjälpagent klar) blir en plats ledig igen.
    let one_id = store.tasks(session).unwrap()[0].id;
    store.remove_task_request(one_id).unwrap();
    let (text, is_error) = call(
        &s2,
        "delegate_to_claude",
        json!({"task": "fourth", "readonly": true, "wait_seconds": 0}),
    );
    assert!(!is_error, "{text}");
    assert_eq!(store.active_task_requests(session).unwrap(), 3);

    stop.store(true, Ordering::Relaxed);
}

#[test]
fn wait_for_marks_reported_and_failed_orders_leave_no_report_row() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let work = tmp("reports");
    let (s, session) = hostless(&work, 0);
    let db = s.ctx.db.clone();
    let stop = Arc::new(AtomicBool::new(false));
    fake_claiming_host(db.clone(), stop.clone());
    let store = Store::open(&db).unwrap();

    // 1. `delegate_to_*` som hinner bli klar markerar uppgiften som rapporterad.
    let (text, is_error) = call(
        &s,
        "delegate_to_claude",
        json!({"task": "FINISH fast", "readonly": true, "wait_seconds": 5}),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("status: done"), "{text}");
    assert!(store.due_task_reports(sc_core::now()).unwrap().is_empty());

    // 2. Körande uppgift behåller sin rapportrad och ger den korta anvisningen.
    let (text, is_error) = call(
        &s,
        "delegate_to_claude",
        json!({"task": "still working", "readonly": true, "wait_seconds": 0}),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("status: running"), "{text}");
    assert!(text.contains("keep running after your turn ends"), "{text}");
    let running_id = Uuid::parse_str(
        text.lines()
            .next()
            .unwrap()
            .strip_prefix("task_id: ")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(store.waiting_helpers(session).unwrap(), 1);

    // `get_task_result` medan den fortfarande kör tar inte bort rapportraden.
    let (text, is_error) = call(
        &s,
        "get_task_result",
        json!({"task_id": running_id.to_string(), "wait_seconds": 0}),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("status: running"), "{text}");
    assert_eq!(store.waiting_helpers(session).unwrap(), 1);

    // När uppgiften avslutas och hämtas med `get_task_result` tas rapportraden bort.
    let mut t = store.task(running_id).unwrap().unwrap();
    t.status = RunStatus::Done;
    t.result = "all done".into();
    store.upsert_task(&t).unwrap();
    store.remove_task_request(running_id).unwrap();
    assert_eq!(store.due_task_reports(sc_core::now()).unwrap().len(), 1);

    let (text, is_error) = call(
        &s,
        "get_task_result",
        json!({"task_id": running_id.to_string(), "wait_seconds": 0}),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("status: done"), "{text}");
    assert!(store.due_task_reports(sc_core::now()).unwrap().is_empty());

    // 3. Misslyckad beställning (ogiltig workdir före add_task_request) lämnar ingen rad.
    let (_, is_error) = call(
        &s,
        "delegate_to_claude",
        json!({"task": "bad dir", "workdir": "does-not-exist", "readonly": true}),
    );
    assert!(is_error);
    assert_eq!(store.waiting_helpers(session).unwrap(), 0);
    assert!(store.due_task_reports(sc_core::now()).unwrap().is_empty());

    stop.store(true, Ordering::Relaxed);

    // 4. Beställning som ingen värd tar emot (timeout + withdraw) lämnar ingen rapportrad.
    let (mut lonely, lonely_session) = hostless(&tmp("lonely"), 0);
    lonely.claim_timeout = Duration::from_millis(150);
    let (text, is_error) = call(
        &lonely,
        "delegate_to_claude",
        json!({"task": "nobody home", "readonly": true}),
    );
    assert!(is_error && text.contains("did not start"), "{text}");
    let lonely_store = Store::open(&lonely.ctx.db).unwrap();
    assert_eq!(lonely_store.waiting_helpers(lonely_session).unwrap(), 0);
    assert!(
        lonely_store
            .due_task_reports(sc_core::now())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn tool_descriptions_explain_background_helpers() {
    let (s, _) = hostless(&tmp("desc"), 0);
    let reply = s.handle(&json!({"id": 1, "method": "tools/list"})).unwrap();
    let tools = reply["result"]["tools"].as_array().unwrap();
    for name in [
        "delegate_to_claude",
        "delegate_to_codex",
        "delegate_to_antigravity",
        "get_task_result",
    ] {
        let desc = tools.iter().find(|t| t["name"] == name).unwrap()["description"]
            .as_str()
            .unwrap();
        assert!(
            desc.contains("keep running after your turn ends"),
            "{name}: {desc}"
        );
        assert!(desc.contains("end your turn"), "{name}: {desc}");
    }
    let create_desc = tools.iter().find(|t| t["name"] == "create_chat").unwrap()["description"]
        .as_str()
        .unwrap();
    assert!(create_desc.contains("user"), "{create_desc}");
    assert!(create_desc.contains("another project"), "{create_desc}");
    assert!(create_desc.contains("delegate_to_*"), "{create_desc}");
}

#[test]
fn create_chat_refuses_free_paths_unknown_fields_and_roundtrips_over_bridge() {
    use sc_core::chat_link::{BridgeOp, BridgeRequest, BridgeResponse};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let (mut s, _) = hostless(&tmp("create-chat"), 0);
    s.ctx.bridge_addr = Some("127.0.0.1:1".into());
    s.ctx.bridge_token = Some("tok".into());

    // Free path instead of project_id UUID is refused with a message mentioning list_projects.
    let (text, is_error) = call(
        &s,
        "create_chat",
        json!({"project_id": "/etc/passwd", "message": "hi"}),
    );
    assert!(is_error);
    assert!(text.contains("list_projects"), "{text}");

    // Free path as an extra field or mode/yolo override is refused.
    let pid = Uuid::new_v4();
    for bad in [
        json!({"project_id": pid.to_string(), "message": "hi", "path": "/tmp"}),
        json!({"project_id": pid.to_string(), "message": "hi", "mode": "auto"}),
        json!({"project_id": pid.to_string(), "message": "hi", "yolo": true}),
    ] {
        let (_, is_error) = call(&s, "create_chat", bad);
        assert!(is_error);
    }

    // Empty message is refused.
    let (text, is_error) = call(
        &s,
        "create_chat",
        json!({"project_id": pid.to_string(), "message": "   "}),
    );
    assert!(is_error);
    assert!(text.contains("message"), "{text}");

    // Roundtrip list_projects and create_chat over loopback bridge.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let handle = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let req: BridgeRequest = serde_json::from_str(&line).unwrap();
            assert_eq!(req.token, "tok");
            let resp = match req.op {
                BridgeOp::ListProjects => BridgeResponse {
                    ok: true,
                    text: format!(
                        r#"[{{"project_id":"{pid}","name":"repo","path":"/repo","place":"local"}}]"#
                    ),
                },
                BridgeOp::CreateChat(c) => {
                    assert_eq!(c.project_id, pid);
                    assert_eq!(c.message, "Start work");
                    assert_eq!(c.title.as_deref(), Some("Work"));
                    BridgeResponse {
                        ok: true,
                        text: "chat_id: 11111111-1111-1111-1111-111111111111\nstatus: running"
                            .into(),
                    }
                }
                other => panic!("unexpected op: {other:?}"),
            };
            let mut out = serde_json::to_string(&resp).unwrap();
            out.push('\n');
            stream.write_all(out.as_bytes()).unwrap();
        }
    });

    s.ctx.bridge_addr = Some(addr);
    let (text, is_error) = call(&s, "list_projects", json!({}));
    assert!(!is_error, "{text}");
    assert!(text.contains(&pid.to_string()), "{text}");

    let (text, is_error) = call(
        &s,
        "create_chat",
        json!({"project_id": pid.to_string(), "message": "Start work", "title": "Work"}),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("chat_id:"), "{text}");
    handle.join().unwrap();
}

#[test]
fn get_task_result_returns_saved_snapshot_while_follow_up_is_running() {
    use sc_adapters::process::RunOutput;
    use sc_core::AgentEvent;

    let work = tmp("snapshot-wait-for");
    let (s, session) = hostless(&work, 0);
    let store = Store::open(&s.ctx.db).unwrap();

    // Skapa en delegerad uppgift och låt ledarens tur avslutas via HelperTurn::apply.
    let task_id = Uuid::new_v4();
    let now = sc_core::now_millis();
    let task = Task {
        id: task_id,
        session_id: session,
        provider: Provider::Claude,
        model: None,
        prompt: "inspect code".into(),
        workdir: work.display().to_string(),
        worktree: None,
        status: RunStatus::Running,
        result: String::new(),
        log: String::new(),
        created_at: now,
        updated_at: now,
    };
    store.upsert_task(&task).unwrap();
    store
        .add_task_request(&TaskRequest {
            task_id,
            spec: RunSpec {
                continue_on_reset: None,
                session_id: session,
                provider: Provider::Claude,
                model: None,
                workdir: work.display().to_string(),
                prompt: task.prompt.clone(),
                resume: None,
                yolo: false,
                delegation: false,
                effort: None,
                instructions: None,
                edits_only: false,
                hidden: true,
                mode: RunMode::Manual,
                images: Vec::new(),
                attachments: Vec::new(),
                account: None,
            },
            trusted: false,
            timeout: Duration::from_secs(60),
        })
        .unwrap();

    let mut leader_turn = host::HelperTurn::delegated(&store, task_id, Duration::from_secs(60))
        .expect("delegated turn");
    leader_turn.apply(
        &store,
        &RunOutput::Event(AgentEvent::Text {
            text: "leader original result".into(),
        }),
    );
    leader_turn.apply(&store, &RunOutput::Exit(RunStatus::Done));
    store.remove_task_request(task_id).unwrap();

    // Användaren startar en följdfråga i hjälpagenten (tasks.status blir Running och result töms).
    let _follow_up = host::HelperTurn::follow_up(&store, task_id)
        .unwrap()
        .expect("follow-up turn");
    let live_task = store.task(task_id).unwrap().unwrap();
    assert_eq!(live_task.status, RunStatus::Running);
    assert!(live_task.result.is_empty());

    // `get_task_result` returnerar ändå det sparade resultatet och markerar uppgiften rapporterad.
    let (text, is_error) = call(
        &s,
        "get_task_result",
        json!({"task_id": task_id.to_string(), "wait_seconds": 0}),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("status: done"), "{text}");
    assert!(text.contains("leader original result"), "{text}");
    assert!(store.task_report_snapshot(task_id).unwrap().is_none());
    assert!(store.due_task_reports(sc_core::now()).unwrap().is_empty());
}

#[test]
fn send_image_tool_validates_and_forwards_over_bridge() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let work = tmp("send-img");
    let img_path = work.join("shot.png");
    std::fs::write(&img_path, b"\x89PNG\r\n\x1a\ntest").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let received = Arc::new(Mutex::new(None::<BridgeRequest>));
    let received_bg = received.clone();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        let req: BridgeRequest = serde_json::from_str(&line).unwrap();
        *received_bg.lock().unwrap() = Some(req);
        let resp = BridgeResponse {
            ok: true,
            text: "Image sent".into(),
        };
        let _ = writeln!(stream, "{}", serde_json::to_string(&resp).unwrap());
    });

    let (mut s, _session) = hostless(&work, 0);
    s.ctx.bridge_addr = Some(addr);
    s.ctx.bridge_token = Some("tok".into());

    let listed = s
        .handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .unwrap();
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"send_image"));

    let (text, is_error) = call(
        &s,
        "send_image",
        json!({"path": "shot.png", "caption": "UI screenshot"}),
    );
    assert!(!is_error, "{text}");
    let req = received.lock().unwrap().take().unwrap();
    assert!(matches!(
        req.op,
        BridgeOp::SendImage { path, caption }
            if path.ends_with("shot.png") && caption.as_deref() == Some("UI screenshot")
    ));

    let (_err_text, missing_err) = call(&s, "send_image", json!({"path": "missing.png"}));
    assert!(missing_err);
}

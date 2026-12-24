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
                let wt = sc_core::data_dir()
                    .join("worktrees")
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
        };
        let server = server_for(&run, false, Path::new("mcp"), &[], &s.ctx.db).unwrap();
        let env: HashMap<_, _> = server.env.into_iter().collect();
        assert_eq!(env[ENV_MODE], expected);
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
fn helpers_are_cancelled_when_the_leader_ends() {
    let (s, session) = server(&tmp("w"), 0);
    let (text, _) = call(
        &s,
        "delegate_to_claude",
        json!({"task": "SOV", "readonly": true, "wait_seconds": 0}),
    );
    assert!(text.contains("status: running"), "{text}");
    s.shutdown();
    let store = Store::open(&s.ctx.db).unwrap();
    assert_eq!(
        store.tasks(session).unwrap()[0].status,
        RunStatus::Cancelled
    );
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
        mode: Default::default(),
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

use super::*;
use sc_core::Provider;
use std::net::TcpStream;
use tungstenite::client::IntoClientRequest;
use tungstenite::{WebSocket as Client, stream::MaybeTlsStream};

const FAKE_CLAUDE: &str = r##"#!/bin/sh
if [ "$1" = models ]; then
    printf 'test-model\tTest Model\n'
    exit 0
fi
case "$*" in *--input-format*) IFS= read -r prompt;; esac
# Nästa köade meddelande (det har ett uuid), dess eko och en grind som testet öppnar.
queued() {
  while IFS= read -r extra; do case "$extra" in *'"uuid"'*) break;; esac; done
  u=${extra##*'"uuid":"'}; u=${u%%'"'*}
}
replay() { printf '{"type":"user","isReplay":true,"uuid":"%s","message":{"role":"user","content":"x"}}\n' "$u"; }
gate() { n=0; while [ ! -f go ] && [ $n -lt 400 ]; do sleep 0.02; n=$((n+1)); done; }
result='{"type":"result","is_error":false,"usage":{}}'
case "$*" in
  *exec*)
    echo '{"type":"thread.started","thread_id":"thread1"}'
    case "$*" in *SOV*) sleep 30;; *resume*thread1*) echo '{"type":"turn.completed","usage":{}}';; *) exit 1;; esac
    exit 0;;
  *SIDE_TASK*)
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Saved.\nTO_AGENT: check search"}]}}'
    echo '{"type":"result","is_error":false,"usage":{}}'
    exit 0;;
esac
case "$prompt" in
  *EXITPLAN*)
    case "$*" in *"--permission-mode plan"*) ;; *) exit 1;; esac
    echo '{"type":"control_request","request_id":"plan","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"# P"}}}'
    IFS= read -r decision || exit 1;;
  *NOPLAN*) case "$*" in *"--permission-mode plan"*) exit 1;; esac;;
  *APPROVAL*)
    echo '{"type":"control_request","request_id":"ask","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"gh --version"}}}'
    IFS= read -r decision || exit 1
    case "$prompt:$decision" in
        *TIMEOUT*'"behavior":"deny"'*'"message":"No answer from the user"'*) ;;
        *ALLOW*'"behavior":"allow"'*'"updatedInput":{"command":"gh --version"}'*) ;;
        *) exit 1;;
    esac;;
  *SOV*) sleep 30;;
  *STUBBORN*) trap '' TERM; echo $$ > pid; n=0; while [ $n -lt 100 ]; do sleep 0.1; n=$((n+1)); done;;
  *READ_NOTE*)
    queued
    case "$extra" in *"check search"*) ;; *) exit 1;; esac
    replay;;
  *HOLD*) queued; gate; replay;;
  *DIES*) queued; gate; exit 1;;
  *AROUND*)
    queued; echo "$result"; gate
    echo '{"type":"system","subtype":"init","session_id":"c1"}'
    replay;;
  *LATE*) echo "$result"; gate; exit 0;;
  *NEVER*) queued; echo "$result"; cat > /dev/null; exit 0;;
  *WAIT*) sleep 0.4;;
  *QUOTA_SLOW*) echo '{"type":"result","is_error":true,"result":"quota exhausted"}'; sleep 30; exit 1;;
  *QUOTA*) sleep 0.4; echo '{"type":"result","is_error":true,"result":"quota exhausted"}'; exit 1;;
  *FOLLOW*) case "$*" in *"--resume=c1"*) ;; *) exit 1;; esac;;
esac
echo '{"type":"system","subtype":"init","session_id":"c1"}'
echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"hej"}},"parent_tool_use_id":null}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"hej från VM"}]},"parent_tool_use_id":null}'
echo '{"type":"result","is_error":false,"usage":{}}'
"##;

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("sc-daemon-{name}-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn fake_agents() {
    static ENV: std::sync::Once = std::sync::Once::new();
    ENV.call_once(|| {
        let dir = tmp("bin");
        let fake = dir.join("claude");
        std::fs::write(&fake, FAKE_CLAUDE).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            dir.join("models_cache.json"),
            r#"{"models":[{"slug":"vm-only","display_name":"VM only","visibility":"list"}]}"#,
        )
        .unwrap();
        // Säkert: sätts en gång innan någon annan tråd läser den.
        unsafe {
            std::env::set_var("SIMPLECODING_CLAUDE_PATH", &fake);
            std::env::set_var("SIMPLECODING_CODEX_PATH", &fake);
            std::env::set_var("SIMPLECODING_AGY_PATH", &fake);
            std::env::set_var("CODEX_HOME", &dir);
        }
    });
}
fn start_daemon() -> String {
    fake_agents();
    let daemon = Daemon::new(&tmp("data"), None).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, router(daemon, "hemlig"))
                .await
                .unwrap();
        });
    });
    addr
}

fn connect(
    addr: &str,
    token: &str,
) -> Result<Client<MaybeTlsStream<TcpStream>>, tungstenite::Error> {
    let mut req = format!("ws://{addr}/ws").into_client_request().unwrap();
    req.headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    tungstenite::connect(req).map(|(ws, _)| ws)
}

fn send(ws: &mut Client<MaybeTlsStream<TcpStream>>, msg: &ClientMsg) {
    ws.send(tungstenite::Message::Text(
        serde_json::to_string(msg).unwrap().into(),
    ))
    .unwrap();
}

fn recv(ws: &mut Client<MaybeTlsStream<TcpStream>>) -> ServerMsg {
    loop {
        if let tungstenite::Message::Text(t) = ws.read().unwrap() {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

/// Läser tills sessionen är klar. Returnerar händelserna och slutstatus.
fn until_done(ws: &mut Client<MaybeTlsStream<TcpStream>>) -> (Vec<(u64, AgentEvent)>, RunStatus) {
    let mut events = Vec::new();
    loop {
        match recv(ws) {
            ServerMsg::Event { seq, event, .. } => events.push((seq, event)),
            ServerMsg::Done { status, .. } => return (events, status),
            _ => {}
        }
    }
}

fn spec(prompt: &str) -> RunSpec {
    RunSpec {
        session_id: Uuid::new_v4(),
        provider: Provider::Claude,
        model: None,
        workdir: std::env::temp_dir().display().to_string(),
        prompt: prompt.into(),
        resume: None,
        yolo: false,
        delegation: false,
        effort: None,
        instructions: None,
        edits_only: false,
        hidden: false,
        mode: Default::default(),
    }
}

#[test]
fn wrong_token_is_rejected() {
    let addr = start_daemon();
    assert!(connect(&addr, "wrong-token").is_err());
    assert!(connect(&addr, "hemlig").is_ok());
}

#[cfg(unix)]
#[test]
fn run_streams_events_and_can_be_replayed_after_reconnect() {
    let addr = start_daemon();
    let run = spec("hej");
    let id = run.session_id;
    let mut ws = connect(&addr, "hemlig").unwrap();
    send(&mut ws, &ClientMsg::Start { run });
    let (events, status) = until_done(&mut ws);
    assert_eq!(status, RunStatus::Done);
    assert!(events.contains(&(
        2,
        AgentEvent::Started {
            conversation_id: "c1".into()
        }
    )));
    assert!(events.iter().any(|(_, e)| *e
        == AgentEvent::Text {
            text: "hej från VM".into()
        }));
    drop(ws);

    // "Stäng appen, öppna igen": ny anslutning, attach från seq 2.
    let mut ws = connect(&addr, "hemlig").unwrap();
    send(
        &mut ws,
        &ClientMsg::Attach {
            session_id: id,
            after_seq: 2,
        },
    );
    let (replayed, status) = until_done(&mut ws);
    assert_eq!(status, RunStatus::Done);
    assert_eq!(replayed.first().map(|(s, _)| *s), Some(3));
    assert_eq!(replayed.len(), events.len() - 2);
}

#[cfg(unix)]
#[test]
fn run_survives_disconnect_and_cancel_stops_it() {
    let addr = start_daemon();
    let run = spec("SOV");
    let id = run.session_id;
    let mut ws = connect(&addr, "hemlig").unwrap();
    send(&mut ws, &ClientMsg::Start { run });
    std::thread::sleep(std::time::Duration::from_millis(300));
    drop(ws);

    let mut ws = connect(&addr, "hemlig").unwrap();
    send(&mut ws, &ClientMsg::List);
    match recv(&mut ws) {
        ServerMsg::Running { sessions } => assert!(sessions.contains(&id)),
        other => panic!("{other:?}"),
    }
    send(
        &mut ws,
        &ClientMsg::Attach {
            session_id: id,
            after_seq: 0,
        },
    );
    send(&mut ws, &ClientMsg::Cancel { session_id: id });
    let start = std::time::Instant::now();
    let (_, status) = until_done(&mut ws);
    assert_eq!(status, RunStatus::Cancelled);
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn missing_folder_gives_error_and_done() {
    let addr = start_daemon();
    let mut run = spec("hej");
    run.workdir = "/finns/inte".into();
    let mut ws = connect(&addr, "hemlig").unwrap();
    send(&mut ws, &ClientMsg::Start { run });
    let (events, status) = until_done(&mut ws);
    assert_eq!(status, RunStatus::Error);
    assert!(
        matches!(&events[0].1, AgentEvent::Error { message, .. } if message.contains("does not exist"))
    );
}

#[cfg(unix)]
#[test]
fn sessions_keep_first_title_and_replay_prompts() {
    let addr = start_daemon();
    let mut ws = connect(&addr, "hemlig").unwrap();
    let mut run = spec("hej\n världen");
    let session_id = run.session_id;
    send(&mut ws, &ClientMsg::Start { run: run.clone() });
    let (events, _) = until_done(&mut ws);
    run.prompt = "igen".into();
    send(&mut ws, &ClientMsg::Start { run });
    let (more, _) = until_done(&mut ws);
    assert!(matches!(&more[0].1,AgentEvent::User{text,..} if text=="igen"));
    send(&mut ws, &ClientMsg::Sessions);
    let ServerMsg::Sessions { sessions, .. } = recv(&mut ws) else {
        panic!()
    };
    assert_eq!(sessions.len(), 1);
    let info = &sessions[0];
    assert_eq!(info.session_id, session_id);
    assert_eq!(info.title, "hej världen");
    assert_eq!(info.conversation_id.as_deref(), Some("c1"));
    assert!(!info.running);
    assert_eq!(info.last_seq, more.last().unwrap().0 + 1);
    send(
        &mut ws,
        &ClientMsg::Attach {
            session_id,
            after_seq: 0,
        },
    );
    let (replay, _) = until_done(&mut ws);
    assert_eq!(events, replay);
    assert_eq!(
        replay[0],
        (
            1,
            AgentEvent::User {
                during_work: false,
                text: "hej\n världen".into()
            }
        )
    );
}

#[cfg(unix)]
#[test]
fn internal_runs_have_no_chat_or_user_event() {
    for hidden in [false, true] {
        let addr = start_daemon();
        let mut ws = connect(&addr, "hemlig").unwrap();
        let mut run = spec("hej");
        run.edits_only = !hidden;
        run.hidden = hidden;
        send(&mut ws, &ClientMsg::Start { run });
        let (events, status) = until_done(&mut ws);
        assert_eq!(status, RunStatus::Done);
        assert!(
            !events
                .iter()
                .any(|(_, e)| matches!(e, AgentEvent::User { .. }))
        );
        send(&mut ws, &ClientMsg::Sessions);
        assert!(
            matches!(recv(&mut ws), ServerMsg::Sessions { sessions, .. } if sessions.is_empty())
        );
    }
}

#[test]
fn vm_model_catalog() {
    let mut ws = connect(&start_daemon(), "hemlig").unwrap();
    send(&mut ws, &ClientMsg::ModelCatalog);
    let ServerMsg::ModelCatalog { catalog } = recv(&mut ws) else {
        panic!()
    };
    assert_eq!(catalog.claude[7].0, "claude-opus-5-5");
    assert_eq!(catalog.codex, [("vm-only".into(), "VM only".into())]);
    assert_eq!(
        catalog.antigravity,
        [("test-model".into(), "Test Model".into())]
    );
}

#[test]
fn browse_and_create_folders() {
    let root = tmp("browse").canonicalize().unwrap();
    let mut ws = connect(&start_daemon(), "hemlig").unwrap();
    send(&mut ws, &ClientMsg::ListDir { path: None });
    let ServerMsg::Dir {
        path: home_path,
        error: None,
        ..
    } = recv(&mut ws)
    else {
        panic!()
    };
    assert!(!home_path.is_empty());

    let dir = root.join("alpha");
    let path = dir.display().to_string();
    send(&mut ws, &ClientMsg::MakeDir { path: path.clone() });
    assert_eq!(
        recv(&mut ws),
        ServerMsg::Dir {
            path: path.clone(),
            parent: Some(root.display().to_string()),
            entries: vec![],
            error: None
        }
    );
    std::fs::create_dir(dir.join(".git")).unwrap();
    std::fs::create_dir(root.join(".hidden")).unwrap();
    std::fs::write(root.join("file"), "").unwrap();
    for i in 0..501 {
        std::fs::create_dir(root.join(format!("Beta{i}"))).unwrap();
    }
    send(
        &mut ws,
        &ClientMsg::ListDir {
            path: Some(root.display().to_string()),
        },
    );
    let ServerMsg::Dir {
        entries,
        error: None,
        ..
    } = recv(&mut ws)
    else {
        panic!()
    };
    assert_eq!(entries.len(), 500);
    assert!(entries[0].hidden);
    assert_eq!(entries[1].name, "alpha");
    assert!(entries[1].git && entries[1].is_dir);
    send(&mut ws, &ClientMsg::MakeDir { path });
    assert!(matches!(
        recv(&mut ws),
        ServerMsg::Dir { error: Some(_), .. }
    ));
    send(
        &mut ws,
        &ClientMsg::ListDir {
            path: Some(root.join("file").display().to_string()),
        },
    );
    assert!(matches!(
        recv(&mut ws),
        ServerMsg::Dir { error: Some(_), .. }
    ));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = root.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        send(
            &mut ws,
            &ClientMsg::ListDir {
                path: Some(locked.display().to_string()),
            },
        );
        let resp = recv(&mut ws);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Root can still read 000 directories; non-root gets an error string.
        if std::env::var("USER").as_deref() != Ok("root") {
            assert!(matches!(resp, ServerMsg::Dir { error: Some(_), .. }));
        }
    }

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn usage_migrates_and_merges_across_restarts() {
    use sc_core::{LimitWindow, protocol::TokenTotals};
    let path = tmp("usage").join("events.db");
    Connection::open(&path).unwrap().execute_batch(
        "CREATE TABLE events(session_id TEXT, seq INTEGER, json TEXT, PRIMARY KEY(session_id,seq));
         INSERT INTO events VALUES ('legacy',1,'{}');"
    ).unwrap();
    let log = EventLog::open(&path).unwrap();
    assert_eq!(
        log.0
            .query_row("SELECT created_at FROM events", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let window = |used_percent| {
        vec![LimitWindow {
            name: "Week".into(),
            used_percent,
            resets_at: None,
        }]
    };
    let tokens = |cost_usd| AgentEvent::Usage {
        input_tokens: 100,
        output_tokens: 10,
        cost_usd,
    };
    let append = |session_id, seq, provider, event| {
        log.append(
            session_id,
            seq,
            provider,
            &ServerMsg::Event {
                at: sc_core::now(),
                session_id,
                seq,
                event,
            },
        )
    };
    let main = Uuid::new_v4();
    let side = Uuid::new_v4();
    append(main, 1, Provider::Claude, tokens(Some(20.)));
    append(
        main,
        2,
        Provider::Claude,
        AgentEvent::Limits {
            windows: window(12.),
        },
    );
    append(
        side,
        1,
        Provider::Claude,
        AgentEvent::Limits {
            windows: window(45.),
        },
    );
    log.0
        .execute("UPDATE events SET created_at=unixepoch()-8*86400", [])
        .unwrap();
    append(main, 3, Provider::Claude, tokens(Some(0.25)));
    append(side, 2, Provider::Claude, tokens(None));
    append(Uuid::new_v4(), 1, Provider::Codex, tokens(None));
    drop(log);
    let log = EventLog::open(&path).unwrap();
    let reading = |provider, at, result| sc_adapters::usage::Reading {
        provider,
        at,
        result,
    };
    let rows = log
        .usage(&[
            reading(
                Provider::Claude,
                sc_core::now(),
                Err("Update Claude Code.".into()),
            ),
            reading(
                Provider::Codex,
                sc_core::now(),
                Err("Codex is not installed.".into()),
            ),
            reading(
                Provider::Antigravity,
                sc_core::now(),
                Err("Antigravity is not installed.".into()),
            ),
        ])
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].windows, window(45.));
    assert_eq!(rows[0].error.as_deref(), Some("Update Claude Code."));
    assert!(rows[0].checked_at > 0 && rows[0].checked_at < sc_core::now() - 7 * 86400);
    assert_eq!(
        rows[0].tokens_7d,
        TokenTotals {
            input: 200,
            output: 20,
            cost_usd: Some(0.25)
        }
    );
    assert_eq!(
        rows[1].tokens_7d,
        TokenTotals {
            input: 100,
            output: 10,
            cost_usd: None
        }
    );
    assert_eq!(rows[1].error.as_deref(), Some("Codex is not installed."));
    assert_eq!(rows[2].checked_at, 0);

    // An older fallback reading must not replace a newer remembered value.
    let older = log
        .usage(&[reading(
            Provider::Claude,
            rows[0].checked_at - 60,
            Ok(window(11.)),
        )])
        .unwrap();
    assert_eq!(older[0].windows, window(45.));
    assert_eq!(older[0].checked_at, rows[0].checked_at);
    assert!(older[0].error.is_none());

    // A newer reading updates windows and uses reading.at.
    let reading_at = rows[0].checked_at + 123;
    let fresh = log
        .usage(&[reading(Provider::Claude, reading_at, Ok(window(72.)))])
        .unwrap();
    assert_eq!(fresh[0].windows, window(72.));
    assert_eq!(fresh[0].checked_at, reading_at);
    assert!(fresh[0].error.is_none());

    // Without a reading there is no error.
    let stored = log.usage(&[]).unwrap();
    assert!(stored.iter().all(|row| row.error.is_none()));
}

#[test]
fn replay_preserves_emission_time_even_for_older_event_json() {
    let log = EventLog::open(Path::new(":memory:")).unwrap();
    let id = Uuid::new_v4();
    let msg = ServerMsg::Event {
        session_id: id,
        seq: 1,
        at: 1_700_000_000,
        event: AgentEvent::User {
            during_work: false,
            text: "hello".into(),
        },
    };
    log.append(id, 1, Provider::Claude, &msg);
    assert!(matches!(
        log.after(id, 0).as_slice(),
        [ServerMsg::Event {
            at: 1_700_000_000,
            ..
        }]
    ));
    log.0
        .execute("UPDATE events SET json=json_remove(json, '$.at')", [])
        .unwrap();
    assert!(matches!(
        log.after(id, 0).as_slice(),
        [ServerMsg::Event {
            at: 1_700_000_000,
            ..
        }]
    ));
    log.0.execute("UPDATE events SET created_at=0", []).unwrap();
    assert!(matches!(
        log.after(id, 0).as_slice(),
        [ServerMsg::Event { at: 0, .. }]
    ));
}

#[test]
fn computer_routes_are_scoped_to_the_opening_phone() {
    let addr = start_daemon();
    let mut desktop = connect(&addr, "hemlig").unwrap();
    let mut phone = connect(&addr, "hemlig").unwrap();
    let computer_id = Uuid::new_v4();
    let session_id = Uuid::new_v4();
    send(&mut phone, &ClientMsg::ListComputers);
    assert!(matches!(recv(&mut phone),ServerMsg::Computers{computers} if computers.is_empty()));
    send(
        &mut desktop,
        &ClientMsg::RegisterComputer {
            computer_id,
            name: "Studio".into(),
            capabilities: Default::default(),
        },
    );
    assert!(matches!(recv(&mut phone),ServerMsg::Computers{computers} if computers[0].online));
    send(
        &mut phone,
        &ClientMsg::ComputerSessionsRequest { computer_id },
    );
    assert!(
        matches!(recv(&mut phone),ServerMsg::ComputerSessions{sessions,..} if sessions.is_empty())
    );
    send(
        &mut phone,
        &ClientMsg::ComputerOpen {
            computer_id,
            session_id,
        },
    );
    let ServerMsg::ComputerOpen {
        request_id,
        helpers: true,
        ..
    } = recv(&mut desktop)
    else {
        panic!()
    };
    let mut second = connect(&addr, "hemlig").unwrap();
    send(
        &mut second,
        &ClientMsg::ComputerOpen {
            computer_id,
            session_id,
        },
    );
    let ServerMsg::ComputerOpen {
        request_id: other, ..
    } = recv(&mut desktop)
    else {
        panic!()
    };
    assert_ne!(other, request_id);
    let mut queue = sc_core::queue::Queue::default();
    let key = queue.add("next".into(), sc_core::queue::Source::User);
    send(
        &mut phone,
        &ClientMsg::ComputerQueueAdd {
            computer_id,
            session_id,
            text: "next".into(),
            source: sc_core::queue::Source::User,
        },
    );
    assert!(
        matches!(recv(&mut desktop),ServerMsg::ComputerQueueAdd{session_id:s,text,..} if s==session_id && text=="next")
    );
    send(
        &mut desktop,
        &ClientMsg::ComputerQueue {
            session_id,
            items: queue.0.clone(),
        },
    );
    for p in [&mut phone, &mut second] {
        assert!(
            matches!(recv(p),ServerMsg::ComputerQueue{computer_id:c,items,..} if c==computer_id && items==queue.0)
        );
    }
    send(
        &mut phone,
        &ClientMsg::ComputerQueueSendNow {
            computer_id,
            session_id,
            id: key,
        },
    );
    assert!(matches!(recv(&mut desktop),ServerMsg::ComputerQueueSendNow{id,..} if id==key));
    send(
        &mut second,
        &ClientMsg::ComputerQueueRemove {
            computer_id,
            session_id,
            id: key,
        },
    );
    assert!(matches!(recv(&mut desktop),ServerMsg::ComputerQueueRemove{id,..} if id==key));
    let mut task = sc_core::Task {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        provider: Provider::Codex,
        model: None,
        prompt: "Test".into(),
        workdir: ".".into(),
        worktree: None,
        status: RunStatus::Running,
        result: String::new(),
        log: "Text: Testing".into(),
        created_at: 1,
        updated_at: 1,
    };
    send(
        &mut desktop,
        &ClientMsg::ComputerTask { task: task.clone() },
    );
    task.session_id = session_id;
    send(
        &mut desktop,
        &ClientMsg::ComputerTask { task: task.clone() },
    );
    for client in [&mut phone, &mut second] {
        assert_eq!(
            recv(client),
            ServerMsg::ComputerTask {
                computer_id,
                task: task.clone()
            }
        );
    }
    send(
        &mut desktop,
        &ClientMsg::ComputerHistory {
            approvals: Default::default(),
            request_id,
            session_id,
            items: vec![],
        },
    );
    assert!(matches!(
        recv(&mut phone),
        ServerMsg::ComputerHistory { .. }
    ));
    let answer = sc_core::ApprovalAnswer::new("req".into(), true, false);
    send(
        &mut phone,
        &ClientMsg::ComputerApprovalAnswer {
            computer_id,
            session_id,
            answer: answer.clone(),
        },
    );
    assert_eq!(
        recv(&mut desktop),
        ServerMsg::ComputerApprovalAnswer {
            request_id,
            session_id,
            answer
        }
    );
    send(
        &mut phone,
        &ClientMsg::ComputerCancel {
            computer_id,
            session_id,
        },
    );
    assert!(matches!(
        recv(&mut desktop),
        ServerMsg::ComputerCancel { .. }
    ));
    send(
        &mut desktop,
        &ClientMsg::ComputerDone {
            session_id: Uuid::new_v4(),
            seq: 1,
            status: RunStatus::Error,
        },
    );
    send(
        &mut desktop,
        &ClientMsg::ComputerDone {
            session_id,
            seq: 2,
            status: RunStatus::Cancelled,
        },
    );
    assert!(matches!(
        recv(&mut phone),
        ServerMsg::ComputerDone { seq: 2, .. }
    ));
    // History was private, but the live completion went to both phones.
    assert!(matches!(
        recv(&mut second),
        ServerMsg::ComputerDone { seq: 2, .. }
    ));
    send(
        &mut second,
        &ClientMsg::ComputerClose {
            computer_id,
            session_id,
        },
    );
    send(&mut second, &ClientMsg::List);
    assert!(matches!(recv(&mut second),ServerMsg::Running{sessions} if sessions.is_empty()));
    send(
        &mut phone,
        &ClientMsg::ComputerClose {
            computer_id,
            session_id,
        },
    );
    assert!(matches!(recv(&mut desktop),ServerMsg::ComputerClose{session_id:s} if s==session_id));
    drop(desktop);
    assert!(matches!(recv(&mut phone),ServerMsg::Computers{computers} if !computers[0].online));
    send(
        &mut phone,
        &ClientMsg::ComputerSend {
            computer_id,
            session_id,
            text: "no".into(),
        },
    );
    assert!(matches!(recv(&mut phone),ServerMsg::Error{message} if message=="Computer offline"));
}

#[cfg(unix)]
mod queues {
    use super::*;
    use sc_core::queue::Source;

    fn wait_for(mut ready: impl FnMut() -> bool) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ready() {
            assert!(
                std::time::Instant::now() < until,
                "timed out waiting for fake agent"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    fn add(d: &Arc<Daemon>, session_id: Uuid, text: &str) {
        add_as(d, session_id, text, None);
    }
    fn add_as(d: &Arc<Daemon>, session_id: Uuid, text: &str, id: Option<Uuid>) {
        d.change(ClientMsg::QueueAdd {
            session_id,
            text: text.into(),
            source: Source::User,
            id,
        })
        .unwrap();
    }
    /// En tur som väntar i en egen mapp tills `open_gate`.
    fn gated(d: &Arc<Daemon>, prompt: &str) -> (Uuid, PathBuf) {
        let dir = tmp("gate");
        let mut run = spec(prompt);
        run.workdir = dir.display().to_string();
        let id = run.session_id;
        d.start(run).unwrap();
        (id, dir)
    }
    fn open_gate(dir: &Path) {
        std::fs::write(dir.join("go"), "").unwrap();
    }
    fn queue(d: &Daemon, id: Uuid) -> Vec<(String, bool)> {
        let q = d.log.lock().unwrap().queue(id).unwrap();
        q.0.into_iter().map(|m| (m.text, m.sent)).collect()
    }
    /// Prompter, inlägg under arbetet (`+`), svar och turernas slut, i ordning.
    fn story(d: &Daemon, id: Uuid) -> Vec<String> {
        events(d, id)
            .into_iter()
            .filter_map(|m| match m {
                ServerMsg::Event {
                    event: AgentEvent::User { text, during_work },
                    ..
                } => Some(if during_work {
                    format!("+{text}")
                } else {
                    text
                }),
                ServerMsg::Event {
                    event: AgentEvent::Text { .. },
                    ..
                } => Some("reply".into()),
                ServerMsg::Done { status, .. } => Some(format!("{status:?}")),
                _ => None,
            })
            .collect()
    }
    fn result_seen(d: &Daemon, id: Uuid) -> bool {
        events(d, id).iter().any(|m| {
            matches!(
                m,
                ServerMsg::Event {
                    event: AgentEvent::Finished { .. },
                    ..
                }
            )
        })
    }
    fn owned(q: &[(&str, bool)]) -> Vec<(String, bool)> {
        q.iter().map(|(t, sent)| (t.to_string(), *sent)).collect()
    }
    fn events(d: &Daemon, id: Uuid) -> Vec<ServerMsg> {
        d.log.lock().unwrap().after(id, 0)
    }
    #[test]
    fn queued_turns_resume_in_order_without_a_client() {
        fake_agents();
        let d = Daemon::new(&tmp("turns"), None).unwrap();
        let run = spec("WAIT");
        let id = run.session_id;
        d.start(run).unwrap();
        add(&d, id, "FOLLOW 1");
        add(&d, id, "FOLLOW 2");
        wait_for(|| d.running().is_empty());
        let order = events(&d, id)
            .into_iter()
            .filter_map(|m| match m {
                ServerMsg::Event {
                    event: AgentEvent::User { text, .. },
                    ..
                } => Some(text),
                ServerMsg::Done { status, .. } => {
                    assert_eq!(status, RunStatus::Done);
                    Some("done".into())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            ["WAIT", "done", "FOLLOW 1", "done", "FOLLOW 2", "done"]
        );
        assert!(d.log.lock().unwrap().queue(id).unwrap().is_empty());
    }
    #[test]
    fn stop_and_quota_keep_queue_across_reopen() {
        fake_agents();
        for prompt in ["SOV", "QUOTA"] {
            let dir = tmp("pause");
            let d = Daemon::new(&dir, None).unwrap();
            let run = spec(prompt);
            let id = run.session_id;
            d.start(run).unwrap();
            add(&d, id, "later");
            if prompt == "SOV" {
                d.cancel(id);
            }
            wait_for(|| d.running().is_empty());
            drop(d);
            let d = Daemon::new(&dir, None).unwrap();
            let q = d.log.lock().unwrap().queue(id).unwrap();
            assert_eq!(q.0[0].text, "later");
            d.change(ClientMsg::QueueRemove {
                session_id: id,
                id: q.0[0].id,
            })
            .unwrap();
            assert!(d.log.lock().unwrap().queue(id).unwrap().is_empty());
        }
    }
    #[test]
    fn side_injects_into_claude_without_attached_clients() {
        fake_agents();
        let d = Daemon::new(&tmp("inject"), None).unwrap();
        let run = spec("READ_NOTE");
        let id = run.session_id;
        d.start(run).unwrap();
        let mut side = spec("SIDE_TASK");
        side.hidden = true;
        side.edits_only = true;
        side.session_id = sc_core::side::side_id(id);
        d.start(side).unwrap();
        wait_for(|| d.running().is_empty());
        let log = events(&d, id);
        assert!(matches!(
            log.last(),
            Some(ServerMsg::Done {
                status: RunStatus::Done,
                ..
            })
        ));
        assert_eq!(log.iter().filter(|e|matches!(e,ServerMsg::Event{event:AgentEvent::User{during_work:true,text},..} if text.contains("check search"))).count(),1);
        assert!(d.log.lock().unwrap().queue(id).unwrap().is_empty());
    }
    #[test]
    fn side_waits_for_codex_and_force_interrupts_with_resume() {
        fake_agents();
        let d = Daemon::new(&tmp("restart"), None).unwrap();
        let mut run = spec("SOV");
        run.provider = Provider::Codex;
        let id = run.session_id;
        d.start(run).unwrap();
        wait_for(|| {
            events(&d, id).iter().any(|e| {
                matches!(
                    e,
                    ServerMsg::Event {
                        event: AgentEvent::Started { .. },
                        ..
                    }
                )
            })
        });
        let mut side = spec("SIDE_TASK");
        side.hidden = true;
        side.edits_only = true;
        side.session_id = sc_core::side::side_id(id);
        d.start(side).unwrap();
        wait_for(|| !d.log.lock().unwrap().queue(id).unwrap().is_empty());
        assert!(d.running().contains(&id));
        let q = d.log.lock().unwrap().queue(id).unwrap();
        assert_eq!(q.0[0].source, Source::Side);
        assert!(q.0[0].text.contains("check search"));
        d.change(ClientMsg::QueueSendNow {
            session_id: id,
            id: q.0[0].id,
        })
        .unwrap();
        wait_for(|| d.running().is_empty());
        let statuses = events(&d, id)
            .into_iter()
            .filter_map(|m| {
                if let ServerMsg::Done { status, .. } = m {
                    Some(status)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(statuses, [RunStatus::Cancelled, RunStatus::Done]);
    }
    #[test]
    fn a_handed_over_message_leaves_the_queue_when_the_agent_reads_it() {
        fake_agents();
        let d = Daemon::new(&tmp("mid"), None).unwrap();
        let (id, dir) = gated(&d, "HOLD");
        add(&d, id, "next");
        assert_eq!(queue(&d, id), owned(&[("next", true)]));
        assert_eq!(story(&d, id), ["HOLD"]);
        // Överlämnat: går inte att ta tillbaka.
        let key = d.log.lock().unwrap().queue(id).unwrap().0[0].id;
        d.change(ClientMsg::QueueRemove {
            session_id: id,
            id: key,
        })
        .unwrap();
        assert_eq!(queue(&d, id), owned(&[("next", true)]));
        open_gate(&dir);
        wait_for(|| d.running().is_empty());
        assert_eq!(story(&d, id), ["HOLD", "+next", "reply", "Done"]);
        assert!(queue(&d, id).is_empty());
    }
    #[test]
    fn a_run_that_dies_before_reading_delivers_in_the_next_turn() {
        fake_agents();
        let d = Daemon::new(&tmp("dies"), None).unwrap();
        let (id, dir) = gated(&d, "DIES");
        add(&d, id, "next");
        assert_eq!(queue(&d, id), owned(&[("next", true)]));
        open_gate(&dir);
        wait_for(|| d.running().is_empty());
        assert_eq!(story(&d, id), ["DIES", "Error", "next", "reply", "Done"]);
        assert!(queue(&d, id).is_empty());
    }
    #[test]
    fn a_message_written_just_before_the_result_gets_a_second_turn_in_the_same_run() {
        fake_agents();
        let d = Daemon::new(&tmp("around"), None).unwrap();
        let (id, dir) = gated(&d, "AROUND");
        add(&d, id, "next");
        wait_for(|| result_seen(&d, id));
        assert!(d.running().contains(&id));
        assert_eq!(queue(&d, id), owned(&[("next", true)]));
        open_gate(&dir);
        wait_for(|| d.running().is_empty());
        assert_eq!(story(&d, id), ["AROUND", "+next", "reply", "Done"]);
        assert!(queue(&d, id).is_empty());
    }
    #[test]
    fn a_message_written_just_after_the_result_waits_for_the_next_turn() {
        fake_agents();
        let d = Daemon::new(&tmp("late"), None).unwrap();
        let (id, dir) = gated(&d, "LATE");
        wait_for(|| result_seen(&d, id));
        add(&d, id, "next");
        assert_eq!(queue(&d, id), owned(&[("next", false)]));
        open_gate(&dir);
        wait_for(|| d.running().is_empty());
        assert_eq!(story(&d, id), ["LATE", "Done", "next", "reply", "Done"]);
    }
    #[test]
    fn a_cli_that_never_echoes_does_not_hang_the_run() {
        fake_agents();
        let d = Daemon::new(&tmp("never"), None).unwrap();
        let (id, _dir) = gated(&d, "NEVER");
        add(&d, id, "next");
        wait_for(|| d.running().is_empty());
        assert_eq!(story(&d, id), ["NEVER", "Done", "next", "reply", "Done"]);
        assert!(queue(&d, id).is_empty());
    }
    #[test]
    fn a_held_message_is_handed_over_when_the_mode_allows_it() {
        fake_agents();
        let d = Daemon::new(&tmp("held"), None).unwrap();
        let (id, dir) = gated(&d, "HOLD");
        d.set_mode(id, RunMode::Plan).unwrap();
        add(&d, id, "next");
        let key = d.log.lock().unwrap().queue(id).unwrap().0[0].id;
        d.change(ClientMsg::QueueSendNow {
            session_id: id,
            id: key,
        })
        .unwrap();
        assert_eq!(queue(&d, id), owned(&[("next", false)]));
        d.set_mode(id, RunMode::Manual).unwrap();
        assert_eq!(queue(&d, id), owned(&[("next", true)]));
        open_gate(&dir);
        wait_for(|| d.running().is_empty());
        assert_eq!(story(&d, id), ["HOLD", "+next", "reply", "Done"]);
    }
    #[test]
    fn the_same_queue_id_is_added_once_even_after_delivery() {
        fake_agents();
        let d = Daemon::new(&tmp("twice"), None).unwrap();
        let (id, dir) = gated(&d, "HOLD");
        let key = Uuid::new_v4();
        add_as(&d, id, "next", Some(key));
        add_as(&d, id, "next", Some(key));
        assert_eq!(queue(&d, id).len(), 1);
        open_gate(&dir);
        wait_for(|| d.running().is_empty());
        add_as(&d, id, "next", Some(key));
        assert!(d.running().is_empty() && queue(&d, id).is_empty());
        let ServerMsg::Queue { received, .. } = d.snapshot(id) else {
            panic!("no queue")
        };
        assert_eq!(received, Some(vec![key]));
        assert_eq!(story(&d, id), ["HOLD", "+next", "reply", "Done"]);
    }
    #[test]
    fn a_restarted_service_delivers_what_the_dead_turn_had_not_read() {
        fake_agents();
        let dir = tmp("crash");
        let d = Daemon::new(&dir, None).unwrap();
        let run = spec("hej");
        let id = run.session_id;
        d.start(run).unwrap();
        wait_for(|| d.running().is_empty());
        // Så ser databasen ut om tjänsten dör medan turen har meddelandet.
        let mut q = sc_core::queue::Queue::default();
        q.add("next".into(), Source::User);
        q.0[0].sent = true;
        d.save(id, q).unwrap();
        drop(d);
        let d = Daemon::new(&dir, None).unwrap();
        d.resume();
        wait_for(|| d.running().is_empty());
        assert_eq!(
            story(&d, id),
            ["hej", "reply", "Done", "next", "reply", "Done"]
        );
        assert!(queue(&d, id).is_empty());
    }
    #[test]
    fn a_stopped_service_keeps_the_queue_running_after_the_restart() {
        fake_agents();
        let dir = tmp("stopped");
        let d = Daemon::new(&dir, None).unwrap();
        let (id, gate) = gated(&d, "HOLD");
        add_as(&d, id, "next", None);
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(d.shutdown());
        wait_for(|| d.running().is_empty());
        open_gate(&gate);
        drop(d);
        let d = Daemon::new(&dir, None).unwrap();
        d.resume();
        wait_for(|| d.running().is_empty() && queue(&d, id).is_empty());
        let story = story(&d, id);
        assert_eq!(
            story.iter().filter(|s| *s == "next").count(),
            1,
            "{story:?}"
        );
    }
    #[test]
    fn a_deleted_chat_stays_gone() {
        fake_agents();
        let dir = tmp("delete");
        let d = Daemon::new(&dir, None).unwrap();
        let run = spec("SOV");
        let id = run.session_id;
        d.start(run.clone()).unwrap();
        add(&d, id, "later");
        d.delete_session(id, false).unwrap();
        let logged = events(&d, id).len();
        wait_for(|| d.running().is_empty());
        // Körningens slut och kön får inte väcka den.
        assert_eq!(events(&d, id).len(), logged);
        add(&d, id, "again");
        assert!(queue(&d, id).is_empty());
        assert_eq!(d.start(run.clone()), Err(DELETED.into()));
        drop(d);
        let d = Daemon::new(&dir, None).unwrap();
        d.resume();
        assert!(d.running().is_empty());
        assert_eq!(d.start(run), Err(DELETED.into()));
        let ServerMsg::Sessions { sessions, deleted } = d.sessions_msg() else {
            panic!("no sessions")
        };
        assert!(sessions.is_empty());
        assert_eq!(deleted, [id]);
    }
    #[test]
    fn a_delete_erases_the_history_unless_it_is_kept() {
        fake_agents();
        let d = Daemon::new(&tmp("erase"), None).unwrap();
        let [erased, kept] = [spec("hej"), spec("hej")].map(|run| {
            let id = run.session_id;
            d.start(run).unwrap();
            id
        });
        wait_for(|| d.running().is_empty());
        let late = |id: Uuid| {
            d.emit(id, Provider::Claude, |seq| ServerMsg::Done {
                at: 0,
                session_id: id,
                seq,
                status: RunStatus::Done,
            })
        };
        let side = sc_core::side::side_id(erased);
        let summary = sc_core::summary::summary_id(erased);
        late(side);
        late(summary);
        assert!(!events(&d, side).is_empty() && !events(&d, summary).is_empty());

        // En chat som en äldre app raderade: bara borta ur listan.
        d.delete_session(kept, true).unwrap();
        assert!(!events(&d, kept).is_empty());
        d.delete_session(erased, false).unwrap();
        for id in [erased, side, summary] {
            assert!(events(&d, id).is_empty());
            // Sena händelser väcker den inte.
            late(id);
            assert!(events(&d, id).is_empty());
        }
        let ServerMsg::Sessions { sessions, deleted } = d.sessions_msg() else {
            panic!("no sessions")
        };
        assert!(sessions.is_empty());
        assert!(deleted.len() == 2 && deleted.contains(&erased) && deleted.contains(&kept));
    }
    #[test]
    fn turning_full_access_off_holds_the_queue_for_the_next_turn() {
        fake_agents();
        let d = Daemon::new(&tmp("yolo"), None).unwrap();
        let mut run = spec("WAIT");
        run.yolo = true;
        let id = run.session_id;
        d.start(run).unwrap();
        let settings = sc_core::protocol::ChatSettings {
            model: Some("other".into()),
            effort: Some("high".into()),
            yolo: Some(false),
            ..Default::default()
        };
        d.set_settings(id, settings).unwrap();
        add(&d, id, "next");
        // Inte in i turen med Full access.
        assert_eq!(queue(&d, id), owned(&[("next", false)]));
        wait_for(|| d.running().is_empty() && queue(&d, id).is_empty());
        assert_eq!(
            story(&d, id),
            ["WAIT", "reply", "Done", "next", "reply", "Done"]
        );
        let ServerMsg::Sessions { sessions, .. } = d.sessions_msg() else {
            panic!("no sessions")
        };
        let s = &sessions[0];
        assert!(!s.yolo);
        assert_eq!(s.model.as_deref(), Some("other"));
        assert_eq!(s.effort.as_deref(), Some("high"));

        // Går workflowet inte att läsa gäller resten ändå.
        let settings = sc_core::protocol::ChatSettings {
            workflow: Some("missing".into()),
            yolo: Some(true),
            ..Default::default()
        };
        assert!(d.set_settings(id, settings).is_err());
        assert!(d.log.lock().unwrap().template(id).unwrap().unwrap().yolo);

        // Standardmodell och inget workflow.
        let settings = sc_core::protocol::ChatSettings {
            model: Some(String::new()),
            workflow: Some(String::new()),
            ..Default::default()
        };
        d.set_settings(id, settings).unwrap();
        let t = d.log.lock().unwrap().template(id).unwrap().unwrap();
        assert_eq!(t.model, None);
        assert_eq!(
            t.instructions.as_deref(),
            Some(sc_core::workflows::format_instructions(None).as_str())
        );
    }
}

#[cfg(unix)]
#[test]
fn delete_is_broadcast_and_refuses_a_new_start() {
    let addr = start_daemon();
    let mut phone = connect(&addr, "hemlig").unwrap();
    let mut desktop = connect(&addr, "hemlig").unwrap();
    // Ett svar visar att datorn är ansluten när borttagningen sänds ut.
    send(&mut desktop, &ClientMsg::List);
    assert!(matches!(recv(&mut desktop), ServerMsg::Running { .. }));
    let run = spec("hej");
    let id = run.session_id;
    send(&mut phone, &ClientMsg::Start { run: run.clone() });
    until_done(&mut phone);
    // Bytet av inställningar bekräftas, så att klienten vet att det går att köa.
    send(
        &mut phone,
        &ClientMsg::SetSettings {
            session_id: id,
            settings: sc_core::protocol::ChatSettings {
                effort: Some("high".into()),
                ..Default::default()
            },
        },
    );
    loop {
        match recv(&mut phone) {
            ServerMsg::SettingsSaved { session_id } => break assert_eq!(session_id, id),
            ServerMsg::Sessions { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    for ws in [&mut phone, &mut desktop] {
        let ServerMsg::Sessions { sessions, .. } = recv(ws) else {
            panic!("expected Sessions")
        };
        assert_eq!(sessions[0].effort.as_deref(), Some("high"));
    }
    send(
        &mut phone,
        &ClientMsg::DeleteSession {
            session_id: id,
            keep_history: false,
        },
    );
    for ws in [&mut phone, &mut desktop] {
        let ServerMsg::Sessions { sessions, deleted } = recv(ws) else {
            panic!("expected Sessions")
        };
        assert!(sessions.is_empty());
        assert_eq!(deleted, [id]);
    }
    send(&mut desktop, &ClientMsg::Start { run });
    let ServerMsg::Event { event, .. } = recv(&mut desktop) else {
        panic!("expected the refusal")
    };
    assert!(matches!(event, AgentEvent::Error { .. }));
    assert!(matches!(
        recv(&mut desktop),
        ServerMsg::Done {
            status: RunStatus::Error,
            ..
        }
    ));
    assert!(matches!(recv(&mut desktop), ServerMsg::Sessions { .. }));
    send(
        &mut desktop,
        &ClientMsg::Attach {
            session_id: id,
            after_seq: 0,
        },
    );
    assert!(matches!(recv(&mut desktop), ServerMsg::Sessions { .. }));
}

#[cfg(unix)]
#[test]
fn approval_replay_first_answer_wins_and_rule_is_chat_scoped() {
    let addr = start_daemon();
    let mut owner = connect(&addr, "hemlig").unwrap();
    let mut phone = connect(&addr, "hemlig").unwrap();
    let run = spec("APPROVAL ALLOW");
    let session_id = run.session_id;
    send(&mut owner, &ClientMsg::Start { run: run.clone() });
    while !matches!(
        recv(&mut owner),
        ServerMsg::Event {
            event: AgentEvent::ApprovalRequested { .. },
            ..
        }
    ) {}
    send(&mut phone, &ClientMsg::Sessions);
    assert!(
        matches!(recv(&mut phone),ServerMsg::Sessions{sessions, ..} if sessions[0].needs_approval)
    );
    send(
        &mut phone,
        &ClientMsg::Attach {
            session_id,
            after_seq: 0,
        },
    );
    loop {
        if let ServerMsg::Event {
            event: AgentEvent::ApprovalRequested { request },
            ..
        } = recv(&mut phone)
        {
            assert_eq!(request.session_id, session_id);
            for allow in [true, false] {
                send(
                    &mut phone,
                    &ClientMsg::ApprovalAnswer {
                        session_id,
                        answer: sc_core::ApprovalAnswer::new(request.id.clone(), allow, true),
                    },
                );
            }
            break;
        }
    }
    for ws in [&mut owner, &mut phone] {
        let (events, status) = until_done(ws);
        assert_eq!(status, RunStatus::Done);
        let answers: Vec<_> = events
            .iter()
            .filter_map(|(_, e)| match e {
                AgentEvent::ApprovalResolved { answer, .. } => Some(answer.allow),
                _ => None,
            })
            .collect();
        assert_eq!(answers, [true]);
    }
    send(&mut owner, &ClientMsg::Start { run: run.clone() });
    let (events, status) = until_done(&mut owner);
    assert_eq!(status, RunStatus::Done);
    assert!(
        !events
            .iter()
            .any(|(_, e)| matches!(e, AgentEvent::ApprovalRequested { .. }))
    );
    for (clear, expected) in [(false, vec!["Bash".to_string()]), (true, vec![])] {
        send(&mut owner, &ClientMsg::AllowedTools { session_id, clear });
        loop {
            if let ServerMsg::AllowedTools { tools, .. } = recv(&mut owner) {
                assert_eq!(tools, expected);
                break;
            }
        }
    }
    send(&mut owner, &ClientMsg::Start { run });
    let (events, _) = until_done(&mut owner);
    assert!(
        events
            .iter()
            .any(|(_, e)| matches!(e, AgentEvent::ApprovalRequested { .. }))
    );
    send(
        &mut owner,
        &ClientMsg::Start {
            run: spec("APPROVAL TIMEOUT"),
        },
    );
    let (events, status) = until_done(&mut owner);
    assert_eq!(status, RunStatus::Done);
    assert!(events.iter().any(|(_,e)|matches!(e,AgentEvent::ApprovalResolved{answer,..} if !answer.allow && answer.message.as_deref()==Some("No answer from the user"))));
}

#[test]
fn folder_trust_is_read_and_changed_per_folder() {
    let dir = tmp("trust").canonicalize().unwrap();
    let path = dir.display().to_string();
    let mut ws = connect(&start_daemon(), "hemlig").unwrap();
    let mut ask = |path: &str, set| {
        let path = path.to_string();
        send(&mut ws, &ClientMsg::FolderTrust { path, set });
        match recv(&mut ws) {
            ServerMsg::FolderTrust {
                has_settings,
                trusted,
                error,
                ..
            } => (has_settings, trusted, error.is_some()),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(ask(&path, None), (false, false, false));
    std::fs::write(dir.join(".mcp.json"), "{}").unwrap();
    assert_eq!(ask(&path, None), (true, false, false));
    assert_eq!(ask(&path, Some(true)), (true, true, false));
    assert_eq!(ask(&path, None), (true, true, false));
    assert_eq!(ask(&path, Some(false)), (true, false, false));
    let file = dir.join(".mcp.json").display().to_string();
    for bad in ["", "relative", "/no/such/folder", &file] {
        assert_eq!(ask(bad, Some(true)), (false, false, true));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn shutdown_stops_agents_that_ignore_sigterm() {
    fake_agents();
    let d = Daemon::new(&tmp("shutdown"), None).unwrap();
    let dir = tmp("stubborn");
    let mut run = spec("STUBBORN");
    run.workdir = dir.display().to_string();
    let id = run.session_id;
    d.start(run).unwrap();
    let pid_file = dir.join("pid");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let pid: i32 = loop {
        if let Some(pid) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            break pid;
        }
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let alive = || {
        // En zombie som ingen hunnit ta hand om räknas som död.
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|s| !s.rsplit(')').next().unwrap().trim_start().starts_with('Z'))
    };
    if cfg!(target_os = "linux") {
        assert!(alive());
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let start = std::time::Instant::now();
    rt.block_on(d.shutdown());
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!alive());
    assert!(!d.running().contains(&id));
}

#[cfg(unix)]
#[test]
fn sigterm_is_a_stop_signal() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let mut stop = std::pin::pin!(stop_signal());
        // Efter första väntan är hanteraren på plats; annars skulle signalen döda testet.
        tokio::select! {
            () = &mut stop => panic!("no signal was sent"),
            () = tokio::time::sleep(std::time::Duration::from_millis(50)) => {}
        }
        let sent = std::process::Command::new("kill")
            .args(["-TERM", &std::process::id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        tokio::time::timeout(std::time::Duration::from_secs(5), stop)
            .await
            .unwrap();
    });
}

#[test]
fn archived_column_migration_preserves_existing_sessions() {
    let dir = tmp("archive-mig");
    let db = dir.join("events.db");
    let id = Uuid::new_v4();
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch(
            "CREATE TABLE events (session_id TEXT NOT NULL, seq INTEGER NOT NULL, json TEXT NOT NULL, PRIMARY KEY (session_id, seq));
             CREATE TABLE sessions (
                session_id TEXT PRIMARY KEY, workdir TEXT NOT NULL, provider TEXT NOT NULL,
                model TEXT, title TEXT NOT NULL, yolo INTEGER NOT NULL,
                updated_at INTEGER NOT NULL, conversation_id TEXT
             );",
        )
        .unwrap();
        c.execute(
            "INSERT INTO sessions (session_id, workdir, provider, model, title, yolo, updated_at, conversation_id)
             VALUES (?1, '/repo', 'claude', NULL, 'legacy chat', 0, 100, NULL)",
            [id.to_string()],
        )
        .unwrap();
    }
    let log = EventLog::open(&db).unwrap();
    let sessions = log.sessions(&HashMap::new()).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, id);
    assert!(!sessions[0].archived);
    assert_eq!(sessions[0].archived_at, None);

    log.set_archived(id, true).unwrap();
    let sessions = log.sessions(&HashMap::new()).unwrap();
    assert!(sessions[0].archived);
    let t_archived = sessions[0].archived_at.expect("archived_at set on archive");
    assert!(t_archived > 0);

    log.set_archived(id, false).unwrap();
    let sessions = log.sessions(&HashMap::new()).unwrap();
    assert!(!sessions[0].archived);
    let t_unarchived = sessions[0]
        .archived_at
        .expect("archived_at set on unarchive");
    assert!(t_unarchived >= t_archived);

    // Migrating a DB that already has `archived` but not `archived_at` also works.
    let db2 = dir.join("events-with-archived.db");
    let id2 = Uuid::new_v4();
    {
        let c = Connection::open(&db2).unwrap();
        c.execute_batch(
            "CREATE TABLE events (session_id TEXT NOT NULL, seq INTEGER NOT NULL, json TEXT NOT NULL, PRIMARY KEY (session_id, seq));
             CREATE TABLE sessions (
                session_id TEXT PRIMARY KEY, workdir TEXT NOT NULL, provider TEXT NOT NULL,
                model TEXT, title TEXT NOT NULL, yolo INTEGER NOT NULL,
                updated_at INTEGER NOT NULL, conversation_id TEXT,
                archived INTEGER NOT NULL DEFAULT 0
             );",
        )
        .unwrap();
        c.execute(
            "INSERT INTO sessions (session_id, workdir, provider, model, title, yolo, updated_at, conversation_id, archived)
             VALUES (?1, '/repo', 'claude', NULL, 'already archived', 0, 100, NULL, 1)",
            [id2.to_string()],
        )
        .unwrap();
    }
    let log2 = EventLog::open(&db2).unwrap();
    let sessions2 = log2.sessions(&HashMap::new()).unwrap();
    assert_eq!(sessions2.len(), 1);
    assert!(sessions2[0].archived);
    assert_eq!(sessions2[0].archived_at, None);
}

#[test]
fn record_start_sets_archived_at_only_when_unarchiving() {
    let dir = tmp("record-start-archived-at");
    let log = EventLog::open(&dir.join("events.db")).unwrap();
    let run = spec("hello");
    let id = run.session_id;

    // Initial insert leaves archived=false and archived_at=None.
    log.record_start(&run).unwrap();
    let s = &log.sessions(&HashMap::new()).unwrap()[0];
    assert!(!s.archived);
    assert_eq!(s.archived_at, None);

    // Starting another turn on an active chat does not touch archived_at.
    log.record_start(&run).unwrap();
    let s = &log.sessions(&HashMap::new()).unwrap()[0];
    assert!(!s.archived);
    assert_eq!(s.archived_at, None);

    // Archive it with a known older timestamp, then start a new turn:
    // record_start flips archived 1 -> 0 and updates archived_at to unixepoch().
    log.set_archived(id, true).unwrap();
    log.0
        .execute(
            "UPDATE sessions SET archived_at = 100 WHERE session_id = ?1",
            [id.to_string()],
        )
        .unwrap();
    log.record_start(&run).unwrap();
    let s = &log.sessions(&HashMap::new()).unwrap()[0];
    assert!(!s.archived);
    assert!(s.archived_at.is_some_and(|t| t > 100));

    // Starting yet another turn when already unarchived preserves existing archived_at.
    log.0
        .execute(
            "UPDATE sessions SET archived_at = 200 WHERE session_id = ?1",
            [id.to_string()],
        )
        .unwrap();
    log.record_start(&run).unwrap();
    let s = &log.sessions(&HashMap::new()).unwrap()[0];
    assert!(!s.archived);
    assert_eq!(s.archived_at, Some(200));
}

#[test]
fn archive_message_updates_and_broadcasts_sessions() {
    let dir = tmp("archive-ws");
    let daemon = Daemon::new(&dir, None).unwrap();
    let run = spec("archive me");
    let id = run.session_id;
    daemon.log.lock().unwrap().record_start(&run).unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, router(daemon, "hemlig"))
                .await
                .unwrap();
        });
    });

    let mut phone1 = connect(&addr, "hemlig").unwrap();
    let mut phone2 = connect(&addr, "hemlig").unwrap();
    send(&mut phone1, &ClientMsg::Sessions);
    let ServerMsg::Sessions { sessions, .. } = recv(&mut phone1) else {
        panic!()
    };
    assert_eq!(sessions.len(), 1);
    assert!(!sessions[0].archived);
    assert_eq!(sessions[0].archived_at, None);

    send(
        &mut phone1,
        &ClientMsg::Archive {
            session_id: id,
            archived: true,
        },
    );
    for ws in [&mut phone1, &mut phone2] {
        let ServerMsg::Sessions { sessions, .. } = recv(ws) else {
            panic!()
        };
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, id);
        assert!(sessions[0].archived);
        assert!(sessions[0].archived_at.is_some());
    }

    send(
        &mut phone2,
        &ClientMsg::Archive {
            session_id: id,
            archived: false,
        },
    );
    for ws in [&mut phone1, &mut phone2] {
        let ServerMsg::Sessions { sessions, .. } = recv(ws) else {
            panic!()
        };
        assert!(!sessions[0].archived);
        assert!(sessions[0].archived_at.is_some());
    }
}

#[test]
fn relay_routes_computer_archive_to_online_desktop() {
    let addr = start_daemon();
    let computer_id = Uuid::new_v4();
    let session_id = Uuid::new_v4();
    let mut desktop = connect(&addr, "hemlig").unwrap();
    let mut phone = connect(&addr, "hemlig").unwrap();
    send(&mut phone, &ClientMsg::ListComputers);
    assert!(matches!(
        recv(&mut phone),
        ServerMsg::Computers { computers } if computers.is_empty()
    ));
    send(
        &mut desktop,
        &ClientMsg::RegisterComputer {
            capabilities: Default::default(),
            computer_id,
            name: "Studio".into(),
        },
    );
    let ServerMsg::Computers { computers } = recv(&mut phone) else {
        panic!()
    };
    assert_eq!(computers.len(), 1);

    send(
        &mut phone,
        &ClientMsg::ComputerArchive {
            computer_id,
            session_id,
            archived: true,
        },
    );
    match recv(&mut desktop) {
        ServerMsg::ComputerArchive {
            session_id: got_id,
            archived,
            ..
        } => {
            assert_eq!(got_id, session_id);
            assert!(archived);
        }
        other => panic!("expected ComputerArchive, got {other:?}"),
    }
    send(
        &mut phone,
        &ClientMsg::ComputerDelete {
            computer_id,
            session_id,
        },
    );
    assert!(matches!(
        recv(&mut desktop),
        ServerMsg::ComputerDelete { session_id: got, .. } if got == session_id
    ));
    let settings = sc_core::protocol::ChatSettings {
        effort: Some("high".into()),
        ..Default::default()
    };
    send(
        &mut phone,
        &ClientMsg::ComputerSettings {
            computer_id,
            session_id,
            settings: settings.clone(),
        },
    );
    assert!(matches!(
        recv(&mut desktop),
        ServerMsg::ComputerSettings { session_id: got, settings: sent, .. }
            if got == session_id && sent == settings
    ));
}

fn seed_task(
    store: &sc_store::Store,
    session_id: Uuid,
    status: RunStatus,
    updated_at: i64,
) -> sc_core::Task {
    if store.session(session_id).unwrap().is_none() {
        let mut project = Project::new("/tmp", Target::Local);
        project.id = Uuid::new_v5(&Uuid::NAMESPACE_URL, b"/tmp");
        store.upsert_project(&project).unwrap();
        let mut session = Session::new(&project, Provider::Claude);
        session.id = session_id;
        store.upsert_session(&session).unwrap();
    }
    let task = sc_core::Task {
        id: Uuid::new_v4(),
        session_id,
        provider: Provider::Codex,
        model: None,
        prompt: "helper work".into(),
        workdir: "/tmp".into(),
        worktree: None,
        status,
        result: if status == RunStatus::Done {
            "finished".into()
        } else {
            String::new()
        },
        log: String::new(),
        created_at: 100,
        updated_at,
    };
    store.upsert_task(&task).unwrap();
    task
}

#[test]
fn daemon_start_cancels_running_tasks_and_handles_missing_db() {
    let dir = tmp("start-tasks");
    // Brand-new VM has no simplecoding.db yet.
    assert!(!dir.join("simplecoding.db").exists());
    let _fresh = Daemon::new(&dir, None).unwrap();

    let s1 = Uuid::new_v4();
    let s2 = Uuid::new_v4();
    let (running1, done1, running2) = {
        let store = sc_store::Store::open(&dir.join("simplecoding.db")).unwrap();
        let t1 = seed_task(&store, s1, RunStatus::Running, 500);
        let t2 = seed_task(&store, s1, RunStatus::Done, 500);
        let t3 = seed_task(&store, s2, RunStatus::Running, 500);
        (t1, t2, t3)
    };

    let _restarted = Daemon::new(&dir, None).unwrap();
    let store = sc_store::Store::open(&dir.join("simplecoding.db")).unwrap();
    for orig in [&running1, &running2] {
        let got = store.task(orig.id).unwrap().unwrap();
        assert_eq!(got.status, RunStatus::Cancelled);
        assert_eq!(got.result, "The VM service restarted");
        assert!(got.updated_at > orig.updated_at);
    }
    assert_eq!(store.task(done1.id).unwrap().unwrap(), done1);
}

#[cfg(unix)]
#[test]
fn daemon_exit_cancels_only_main_chat_running_tasks_and_notifies_followers() {
    fake_agents();
    let dir = tmp("exit-tasks");
    let daemon = Daemon::new(&dir, None).unwrap();
    let chat_a = Uuid::new_v4();
    let chat_b = Uuid::new_v4();
    let (a_running, a_done, b_running) = {
        let store = sc_store::Store::open(&dir.join("simplecoding.db")).unwrap();
        let r_a = seed_task(&store, chat_a, RunStatus::Running, 500);
        let d_a = seed_task(&store, chat_a, RunStatus::Done, 500);
        let r_b = seed_task(&store, chat_b, RunStatus::Running, 500);
        (r_a, d_a, r_b)
    };

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    listener.set_nonblocking(true).unwrap();
    let serve_daemon = daemon.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, router(serve_daemon, "hemlig"))
                .await
                .unwrap();
        });
    });

    let mut ws = connect(&addr, "hemlig").unwrap();

    // Side-agent run must not cancel the main chat's helpers.
    let mut side = spec("SIDE_TASK");
    side.session_id = sc_core::side::side_id(chat_a);
    side.edits_only = true;
    send(&mut ws, &ClientMsg::Start { run: side });
    let (_, status) = until_done(&mut ws);
    assert_eq!(status, RunStatus::Done);
    {
        let store = sc_store::Store::open(&dir.join("simplecoding.db")).unwrap();
        assert_eq!(
            store.task(a_running.id).unwrap().unwrap().status,
            RunStatus::Running
        );
    }

    // Hidden run on the same session_id must also not cancel helpers.
    let mut hidden = spec("hej");
    hidden.session_id = chat_a;
    hidden.hidden = true;
    send(&mut ws, &ClientMsg::Start { run: hidden });
    let (_, status) = until_done(&mut ws);
    assert_eq!(status, RunStatus::Done);
    {
        let store = sc_store::Store::open(&dir.join("simplecoding.db")).unwrap();
        assert_eq!(
            store.task(a_running.id).unwrap().unwrap().status,
            RunStatus::Running
        );
    }

    // Main run exit cancels chat_a's running task and sends the update to followers.
    let mut main_run = spec("hej");
    main_run.session_id = chat_a;
    send(&mut ws, &ClientMsg::Start { run: main_run });
    let (_, status) = until_done(&mut ws);
    assert_eq!(status, RunStatus::Done);

    // Follower receives the cancelled task right after Done (plus the done task).
    let mut received = HashMap::new();
    while !received.contains_key(&a_running.id) {
        if let ServerMsg::Task { task } = recv(&mut ws) {
            received.insert(task.id, task);
        }
    }
    let pushed = &received[&a_running.id];
    assert_eq!(pushed.status, RunStatus::Cancelled);
    assert_eq!(pushed.result, "Agent exited");
    assert!(pushed.updated_at > a_running.updated_at);

    // Done task in chat_a and running task in chat_b are untouched.
    let store = sc_store::Store::open(&dir.join("simplecoding.db")).unwrap();
    assert_eq!(store.task(a_done.id).unwrap().unwrap(), a_done);
    assert_eq!(store.task(b_running.id).unwrap().unwrap(), b_running);

    // A fresh follower attaching after exit immediately receives the corrected task.
    let mut late = connect(&addr, "hemlig").unwrap();
    send(
        &mut late,
        &ClientMsg::Attach {
            session_id: chat_a,
            after_seq: 999,
        },
    );
    let mut got_late = None;
    for _ in 0..5 {
        if let ServerMsg::Task { task } = recv(&mut late)
            && task.id == a_running.id
        {
            got_late = Some(task);
            break;
        }
    }
    let got_late = got_late.expect("late follower should receive cancelled task");
    assert_eq!(got_late.status, RunStatus::Cancelled);
    assert_eq!(got_late.updated_at, pushed.updated_at);
}

#[cfg(unix)]
#[test]
fn plan_mode_starts_is_changed_and_ends_when_the_plan_is_approved() {
    let mut ws = connect(&start_daemon(), "hemlig").unwrap();
    let mode = |ws: &mut Client<MaybeTlsStream<TcpStream>>, id: Uuid| {
        send(ws, &ClientMsg::Sessions);
        loop {
            if let ServerMsg::Sessions { sessions, .. } = recv(ws) {
                return sessions.iter().find(|s| s.session_id == id).unwrap().mode;
            }
        }
    };
    // Reads until the plan is asked for, then answers and waits for the end of the turn.
    let answer = |ws: &mut Client<MaybeTlsStream<TcpStream>>, id: Uuid, allow: bool| {
        loop {
            match recv(ws) {
                ServerMsg::Event {
                    event: AgentEvent::ApprovalRequested { request },
                    ..
                } => {
                    assert!(request.is_plan());
                    assert_eq!(mode(ws, id), RunMode::Plan);
                    let answer = sc_core::ApprovalAnswer::new(request.id, allow, true);
                    let session_id = id;
                    send(ws, &ClientMsg::ApprovalAnswer { session_id, answer });
                    break;
                }
                ServerMsg::Done { status, .. } => panic!("no plan: {status:?}"),
                _ => {}
            }
        }
        assert_eq!(until_done(ws).1, RunStatus::Done);
    };
    let queue = |id: Uuid, text: &str| ClientMsg::QueueAdd {
        session_id: id,
        text: text.into(),
        source: sc_core::queue::Source::User,
        id: None,
    };

    // `StartPlan` is plan mode whatever the run says.
    let run = spec("EXITPLAN");
    let id = run.session_id;
    send(&mut ws, &ClientMsg::StartPlan { run });
    answer(&mut ws, id, false);
    assert_eq!(mode(&mut ws, id), RunMode::Plan);
    // A queued message keeps the mode, and approving the plan ends it.
    send(&mut ws, &queue(id, "EXITPLAN again"));
    answer(&mut ws, id, true);
    assert_eq!(mode(&mut ws, id), RunMode::Manual);
    send(
        &mut ws,
        &ClientMsg::AllowedTools {
            session_id: id,
            clear: false,
        },
    );
    loop {
        if let ServerMsg::AllowedTools { tools, .. } = recv(&mut ws) {
            assert!(tools.is_empty(), "{tools:?}");
            break;
        }
    }
    send(&mut ws, &queue(id, "NOPLAN"));
    assert_eq!(until_done(&mut ws).1, RunStatus::Done);
    // The newly chosen mode is used by the next queued message.
    for chosen in [RunMode::Auto, RunMode::Plan] {
        let session_id = id;
        send(
            &mut ws,
            &ClientMsg::SetMode {
                session_id,
                mode: chosen,
            },
        );
        assert_eq!(mode(&mut ws, id), chosen);
    }
    send(&mut ws, &queue(id, "EXITPLAN queued"));
    answer(&mut ws, id, true);
    assert_eq!(mode(&mut ws, id), RunMode::Manual);
}

#[cfg(unix)]
#[test]
fn a_message_queued_for_plan_mode_does_not_enter_a_running_turn() {
    let mut ws = connect(&start_daemon(), "hemlig").unwrap();
    let run = spec("WAIT");
    let session_id = run.session_id;
    send(&mut ws, &ClientMsg::Start { run });
    send(
        &mut ws,
        &ClientMsg::SetMode {
            session_id,
            mode: RunMode::Plan,
        },
    );
    send(
        &mut ws,
        &ClientMsg::QueueAdd {
            session_id,
            text: "EXITPLAN".into(),
            source: sc_core::queue::Source::User,
            id: None,
        },
    );
    let (events, _) = until_done(&mut ws);
    assert!(!events.iter().any(|(_, e)| matches!(
        e,
        AgentEvent::User {
            during_work: true,
            ..
        }
    )));
    loop {
        if let ServerMsg::Event {
            event: AgentEvent::ApprovalRequested { request },
            ..
        } = recv(&mut ws)
        {
            assert!(request.is_plan());
            break;
        }
    }
}

#[cfg(unix)]
mod helper_chats {
    use super::*;
    use sc_core::Task;
    use sc_store::Store;
    use std::time::{Duration, Instant};

    struct Setup {
        daemon: Arc<Daemon>,
        data: PathBuf,
        work: String,
        leader: Uuid,
        addr: String,
    }

    fn setup() -> Setup {
        fake_agents();
        let data = tmp("helpers");
        let work = tmp("helpers-work").display().to_string();
        let daemon = Daemon::new(&data, Some(PathBuf::from("unused"))).unwrap();
        let store = Store::open(&data.join("simplecoding.db")).unwrap();
        let project = Project::new(&work, Target::Local);
        store.upsert_project(&project).unwrap();
        let session = Session::new(&project, Provider::Claude);
        store.upsert_session(&session).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        listener.set_nonblocking(true).unwrap();
        let served = daemon.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(listener, router(served, "hemlig"))
                    .await
                    .unwrap();
            });
        });
        Setup {
            daemon,
            data,
            work,
            leader: session.id,
            addr,
        }
    }

    impl Setup {
        fn store(&self) -> Store {
            Store::open(&self.data.join("simplecoding.db")).unwrap()
        }

        fn mcp(&self, timeout: Duration) -> sc_mcp::Server {
            sc_mcp::Server::new(sc_mcp::Context {
                db: self.data.join("simplecoding.db"),
                session_id: self.leader,
                workdir: self.work.clone(),
                yolo: false,
                mode: RunMode::Manual,
                trusted: false,
                depth: 0,
                timeout,
                provider: Some(Provider::Claude),
            })
        }

        /// Beställningar hämtas bara medan ledaren kör.
        fn delegate(&self, mcp: &sc_mcp::Server, task: &str, wait: u64) -> Task {
            let mut leader = spec("SOV");
            leader.session_id = self.leader;
            leader.workdir = self.work.clone();
            // Kör ledaren redan händer inget.
            let _ = self.daemon.start(leader);
            let reply = mcp
                .handle(
                    &serde_json::json!({"id": 1, "method": "tools/call", "params": {
                    "name": "delegate_to_claude",
                    "arguments": {"task": task, "readonly": true, "wait_seconds": wait}}}),
                )
                .unwrap();
            assert_eq!(reply["result"]["isError"], false, "{reply}");
            self.store().tasks(self.leader).unwrap().pop().unwrap()
        }

        fn wait(&self, id: Uuid, status: RunStatus) -> Task {
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                let task = self.store().task(id).unwrap().unwrap();
                if task.status == status {
                    return task;
                }
                assert!(Instant::now() < end, "{task:?}");
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    }

    fn users(events: &[(u64, AgentEvent)]) -> Vec<&str> {
        events
            .iter()
            .filter_map(|(_, e)| match e {
                AgentEvent::User { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_vm_helper_is_a_chat_that_can_be_continued_and_dies_with_its_parent() {
        let s = setup();
        let mcp = s.mcp(Duration::from_secs(60));
        let task = s.delegate(&mcp, "hello", 20);
        assert_eq!(task.status, RunStatus::Done);
        assert_eq!(task.result, "hej från VM");

        let mut ws = connect(&s.addr, "hemlig").unwrap();
        let attach = ClientMsg::Attach {
            session_id: task.id,
            after_seq: 0,
        };
        send(&mut ws, &attach);
        let (events, status) = until_done(&mut ws);
        assert_eq!(status, RunStatus::Done);
        assert_eq!(users(&events), ["hello"]);

        let ServerMsg::Sessions { sessions, .. } = s.daemon.sessions_msg() else {
            panic!("no sessions");
        };
        assert!(sessions.iter().all(|i| i.session_id != task.id));

        send(
            &mut ws,
            &ClientMsg::QueueAdd {
                session_id: task.id,
                text: "FOLLOW".into(),
                source: sc_core::queue::Source::User,
                id: None,
            },
        );
        // Den falska agenten lyckas bara med `--resume=c1`.
        let (events, status) = until_done(&mut ws);
        assert_eq!(status, RunStatus::Done, "{events:?}");
        assert_eq!(users(&events), ["FOLLOW"]);
        assert_eq!(s.wait(task.id, RunStatus::Done).result, "hej från VM");

        send(
            &mut ws,
            &ClientMsg::DeleteSession {
                session_id: s.leader,
                keep_history: false,
            },
        );
        loop {
            if let ServerMsg::Sessions { deleted, .. } = recv(&mut ws) {
                assert!(deleted.contains(&task.id) && deleted.contains(&s.leader));
                break;
            }
        }
        assert!(s.daemon.log.lock().unwrap().after(task.id, 0).is_empty());
    }

    #[test]
    fn the_leader_takes_its_own_helpers_but_not_the_users_turns() {
        let s = setup();
        let mcp = s.mcp(Duration::from_secs(60));
        let done = s.delegate(&mcp, "hello", 20);
        let running = s.delegate(&mcp, "SOV", 0);
        assert_eq!(running.status, RunStatus::Running);
        let mut user = spec("SOV");
        user.session_id = done.id;
        user.resume = Some("c1".into());
        s.daemon.start(user).unwrap();
        s.wait(done.id, RunStatus::Running);

        s.daemon.cancel(s.leader);
        let cancelled = s.wait(running.id, RunStatus::Cancelled);
        assert_eq!(cancelled.result, "Agent exited");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(s.wait(done.id, RunStatus::Running).id, done.id);
        assert!(s.daemon.running().contains(&done.id));
        s.daemon.cancel(done.id);
        s.wait(done.id, RunStatus::Cancelled);
    }

    #[test]
    fn a_vm_helper_has_a_time_limit_and_old_tasks_get_a_history() {
        let s = setup();
        let mcp = s.mcp(Duration::from_secs(1));
        let task = s.delegate(&mcp, "SOV", 20);
        assert_eq!(task.status, RunStatus::Cancelled);
        assert!(task.result.starts_with("Stopped after the time limit"));

        let mut old = task.clone();
        old.id = Uuid::new_v4();
        old.status = RunStatus::Done;
        old.prompt = "old task".into();
        old.log = "Text: looking\nTool: Read a.rs\n".into();
        old.result = "found it".into();
        s.store().upsert_task(&old).unwrap();
        let mut ws = connect(&s.addr, "hemlig").unwrap();
        send(
            &mut ws,
            &ClientMsg::Attach {
                session_id: old.id,
                after_seq: 0,
            },
        );
        let (events, status) = until_done(&mut ws);
        assert_eq!(status, RunStatus::Done);
        assert_eq!(users(&events), ["old task"]);
        assert_eq!(events.len(), 4, "{events:?}");
    }
}

#[test]
fn usage_streams_each_provider_and_skips_fresh_ones() {
    use sc_core::LimitWindow;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fake_agents();
    let daemon = Daemon::new(&tmp("usage-stream"), None).unwrap();
    // Varje leverantör väntar tills testet släpper den.
    let open: Arc<[AtomicBool; 3]> = Default::default();
    let calls: Arc<AtomicUsize> = Default::default();
    let (gates, count) = (open.clone(), calls.clone());
    let index = |p| Provider::ALL.iter().position(|x| *x == p).unwrap();
    daemon
        .usage
        .probe
        .set(Arc::new(move |provider| {
            count.fetch_add(1, Ordering::SeqCst);
            for _ in 0..2000 {
                if gates[index(provider)].load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            sc_adapters::usage::Reading {
                provider,
                at: sc_core::now(),
                result: if provider == Provider::Codex {
                    Err("Codex failed.".into())
                } else {
                    Ok(vec![LimitWindow {
                        name: "Week".into(),
                        used_percent: 5.,
                        resets_at: None,
                    }])
                },
            }
        }))
        .ok()
        .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    listener.set_nonblocking(true).unwrap();
    let served = daemon.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, router(served, "hemlig"))
                .await
                .unwrap();
        });
    });
    let mut ws = connect(&addr, "hemlig").unwrap();
    let ask = |ws: &mut _, stream, force| {
        send(
            ws,
            &ClientMsg::Usage {
                check_claude: false,
                stream,
                force,
            },
        )
    };
    let usage = |ws: &mut _| match recv(ws) {
        ServerMsg::Usage { providers, pending } => (providers, pending),
        other => panic!("{other:?}"),
    };

    ask(&mut ws, true, false);
    let (rows, pending) = usage(&mut ws);
    assert_eq!(pending, Provider::ALL);
    assert!(rows.iter().all(|r| r.error.is_none() && r.checked_at == 0));
    open[2].store(true, Ordering::SeqCst);
    let (rows, pending) = usage(&mut ws);
    assert_eq!(pending, [Provider::Claude, Provider::Codex]);
    assert!(rows[2].checked_at > 0);
    assert!(rows[0].error.is_none() && rows[1].error.is_none());
    open[1].store(true, Ordering::SeqCst);
    let (rows, pending) = usage(&mut ws);
    assert_eq!(pending, [Provider::Claude]);
    assert_eq!(rows[1].error.as_deref(), Some("Codex failed."));
    open[0].store(true, Ordering::SeqCst);
    let (rows, pending) = usage(&mut ws);
    assert!(pending.is_empty());
    assert!(rows[0].checked_at > 0);
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // Bara den misslyckade läses om, och utan `stream` kommer ett enda svar.
    ask(&mut ws, false, false);
    let (rows, pending) = usage(&mut ws);
    assert!(pending.is_empty());
    assert_eq!(rows[1].error.as_deref(), Some("Codex failed."));
    assert!(rows[0].error.is_none() && rows[0].checked_at > 0);
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    send(&mut ws, &ClientMsg::Sessions);
    assert!(matches!(recv(&mut ws), ServerMsg::Sessions { .. }));

    ask(&mut ws, false, true);
    assert!(usage(&mut ws).1.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 7);

    // Efter en minut läses de igen.
    for (done, _) in daemon.usage.latest.lock().unwrap().values_mut() {
        *done = done
            .checked_sub(std::time::Duration::from_secs(61))
            .unwrap();
    }
    ask(&mut ws, false, false);
    assert!(usage(&mut ws).1.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 10);

    // Allt färskt: ett enda svar även med `stream`.
    let done = |p| {
        let reading = sc_adapters::usage::Reading {
            provider: p,
            at: sc_core::now(),
            result: Ok(vec![]),
        };
        (std::time::Instant::now(), reading)
    };
    daemon
        .usage
        .latest
        .lock()
        .unwrap()
        .insert(Provider::Codex, done(Provider::Codex));
    ask(&mut ws, true, false);
    assert!(usage(&mut ws).1.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 10);
}

#[cfg(unix)]
mod push_tests;

#[cfg(unix)]
mod wakeup_tests {
    use super::*;
    use sc_adapters::usage::Reading;
    use sc_core::LimitWindow;
    use sc_store::Store;

    fn wait_for(mut ready: impl FnMut() -> bool) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ready() {
            assert!(std::time::Instant::now() < end, "timed out");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn events(d: &Daemon, id: Uuid) -> Vec<ServerMsg> {
        d.log.lock().unwrap().after(id, 0)
    }

    fn set_probe(d: &Daemon, windows: Vec<LimitWindow>) {
        let _ = d.usage.probe.set(Arc::new(move |provider| Reading {
            provider,
            at: sc_core::now(),
            result: Ok(windows.clone()),
        }));
    }

    fn set_failing_probe(d: &Daemon) {
        let _ = d.usage.probe.set(Arc::new(|provider| Reading {
            provider,
            at: sc_core::now(),
            result: Err("probe unavailable".into()),
        }));
    }

    #[test]
    fn wakeup_fires_when_due_with_current_settings_and_survives_restart() {
        fake_agents();
        let dir = tmp("wake-due");
        let d = Daemon::new(&dir, None).unwrap();
        let mut run = spec("hej");
        run.mode = RunMode::Plan;
        let id = run.session_id;
        d.start(run).unwrap();
        wait_for(|| d.running().is_empty());

        // Ändra chattens inställningar efter att första turen gick klart.
        d.set_settings(
            id,
            sc_core::protocol::ChatSettings {
                model: Some("claude-sonnet-5".into()),
                effort: None,
                workflow: None,
                mode: Some(RunMode::Manual),
                yolo: Some(false),
            },
        )
        .unwrap();

        let now = sc_core::now();
        let store = Store::open(&d.db_path).unwrap();
        // Framtida väckning ska inte starta före sin tid.
        store
            .set_wakeup(id, now + 600, "continue after reset", "agent", now)
            .unwrap();
        d.poll_wakeups_at(now + 599);
        assert!(d.running().is_empty());
        assert!(store.wakeup(id).unwrap().is_some());

        // När tiden är inne startar turen med chattens aktuella inställningar och handover.
        d.poll_wakeups_at(now + 600);
        wait_for(|| d.running().is_empty());
        assert!(store.wakeup(id).unwrap().is_none());
        let log = events(&d, id);
        let resumed = log.iter().any(|m| {
            matches!(
                m,
                ServerMsg::Event {
                    event: AgentEvent::User { text, during_work: false },
                    ..
                } if text.contains("[Automatic resume]") && text.contains("continue after reset")
            )
        });
        assert!(resumed, "expected automatic resume prompt in {log:?}");
        // Aktuell sparad inställning (inte gamla Plan-läget) användes.
        let tmpl = d.log.lock().unwrap().template(id).unwrap().unwrap();
        assert_eq!(tmpl.mode, RunMode::Manual);
        assert_eq!(tmpl.model.as_deref(), Some("claude-sonnet-5"));

        // Överlev daemon-omstart och kör förfallen väckning direkt vid start.
        store
            .set_wakeup(id, now - 30, "overdue after restart", "agent", now - 60)
            .unwrap();
        drop(store);
        drop(d);
        let d2 = Daemon::new(&dir, None).unwrap();
        d2.resume();
        wait_for(|| {
            d2.running().is_empty()
                && Store::open(&d2.db_path)
                    .unwrap()
                    .wakeup(id)
                    .unwrap()
                    .is_none()
        });
        let log2 = events(&d2, id);
        assert!(log2.iter().any(|m| {
            matches!(
                m,
                ServerMsg::Event {
                    event: AgentEvent::User { text, .. },
                    ..
                } if text.contains("overdue after restart")
            )
        }));
    }

    #[test]
    fn busy_chat_waits_until_idle_before_firing_wakeup() {
        fake_agents();
        let dir = tmp("wake-busy");
        let d = Daemon::new(&dir, None).unwrap();
        let run = spec("WAIT");
        let id = run.session_id;
        d.start(run).unwrap();

        let now = sc_core::now();
        let store = Store::open(&d.db_path).unwrap();
        store
            .set_wakeup(id, now - 10, "after busy turn", "agent", now - 20)
            .unwrap();
        // Medan chatten kör ligger väckningen kvar.
        d.poll_wakeups_at(now);
        assert!(store.wakeup(id).unwrap().is_some());

        // När chatten blivit ledig körs väckningen.
        wait_for(|| d.running().is_empty());
        d.poll_wakeups_at(now);
        wait_for(|| d.running().is_empty());
        assert!(store.wakeup(id).unwrap().is_none());
        let log = events(&d, id);
        assert!(log.iter().any(|m| {
            matches!(
                m,
                ServerMsg::Event {
                    event: AgentEvent::User { text, .. },
                    ..
                } if text.contains("after busy turn")
            )
        }));
    }

    #[test]
    fn user_message_and_stop_cancel_pending_wakeup() {
        fake_agents();
        let dir = tmp("wake-cancel");
        let d = Daemon::new(&dir, None).unwrap();
        let run = spec("hej");
        let id = run.session_id;
        d.start(run).unwrap();
        wait_for(|| d.running().is_empty());

        let now = sc_core::now();
        let store = Store::open(&d.db_path).unwrap();
        store
            .set_wakeup(id, now + 3600, "wake 1", "agent", now)
            .unwrap();
        // Användaren startar en ny tur -> väckningen avbokas.
        let mut r2 = spec("hej igen");
        r2.session_id = id;
        d.start(r2).unwrap();
        assert!(store.wakeup(id).unwrap().is_none());
        wait_for(|| d.running().is_empty());

        // Användaren stoppar chatten -> väckningen avbokas.
        store
            .set_wakeup(id, now + 3600, "wake 2", "agent", now)
            .unwrap();
        d.cancel(id);
        assert!(store.wakeup(id).unwrap().is_none());

        // Användarmeddelande via kö (under pågående tur) avbokar också väckningen.
        let mut r3 = spec("WAIT");
        r3.session_id = id;
        d.start(r3).unwrap();
        store
            .set_wakeup(id, now + 3600, "wake 3", "agent", now)
            .unwrap();
        d.change(ClientMsg::QueueAdd {
            session_id: id,
            text: "user follow-up".into(),
            source: sc_core::queue::Source::User,
            id: None,
        })
        .unwrap();
        assert!(store.wakeup(id).unwrap().is_none());
        wait_for(|| d.running().is_empty());
    }

    #[test]
    fn deleted_helper_and_side_chats_are_dropped_never_woken() {
        fake_agents();
        let dir = tmp("wake-drop");
        let d = Daemon::new(&dir, None).unwrap();
        let run = spec("hej");
        let id = run.session_id;
        d.start(run).unwrap();
        wait_for(|| d.running().is_empty());

        let now = sc_core::now();
        let store = Store::open(&d.db_path).unwrap();
        store
            .set_wakeup(id, now - 10, "deleted chat", "agent", now - 20)
            .unwrap();
        d.delete_session(id, false).unwrap();
        assert!(store.wakeup(id).unwrap().is_none());
        // Även om en gammal rad hamnar i databasen för en raderad chat släpps den.
        store
            .set_wakeup(id, now - 10, "stale deleted", "agent", now - 20)
            .unwrap();
        d.poll_wakeups_at(now);
        assert!(store.wakeup(id).unwrap().is_none());
        assert!(d.running().is_empty());

        // Hjälpagentens uppgift väcks aldrig.
        let helper_id = Uuid::new_v4();
        let project = sc_core::Project::new("/tmp", sc_core::Target::Local);
        store.upsert_project(&project).unwrap();
        let parent_sess = sc_core::Session::new(&project, Provider::Claude);
        store.upsert_session(&parent_sess).unwrap();
        store
            .upsert_task(&sc_core::Task {
                id: helper_id,
                session_id: parent_sess.id,
                provider: Provider::Claude,
                model: None,
                prompt: "helper".into(),
                workdir: "/tmp".into(),
                worktree: None,
                status: RunStatus::Done,
                result: "done".into(),
                log: String::new(),
                created_at: 1,
                updated_at: 1,
            })
            .unwrap();
        store
            .set_wakeup(helper_id, now - 10, "helper wake", "agent", now - 20)
            .unwrap();
        d.poll_wakeups_at(now);
        assert!(store.wakeup(helper_id).unwrap().is_none());

        // Sidoagent väcks aldrig.
        let mut side = spec("SIDE_TASK");
        side.edits_only = true;
        side.hidden = true;
        let side_id = side.session_id;
        d.log.lock().unwrap().record_start(&side).unwrap();
        store
            .set_wakeup(side_id, now - 10, "side wake", "agent", now - 20)
            .unwrap();
        d.poll_wakeups_at(now);
        assert!(store.wakeup(side_id).unwrap().is_none());
    }

    #[test]
    fn failed_wakeup_start_backs_off_and_reports_after_max_attempts() {
        fake_agents();
        let dir = tmp("wake-fail");
        let d = Daemon::new(&dir, None).unwrap();
        let mut run = spec("hej");
        let id = run.session_id;
        // Registrera chatten med en ogiltig arbetsmapp så att `spawn_turn` misslyckas.
        run.workdir = dir.join("does-not-exist").display().to_string();
        d.log.lock().unwrap().record_start(&run).unwrap();

        let now = sc_core::now();
        let store = Store::open(&d.db_path).unwrap();
        store
            .set_wakeup(id, now - 10, "retry me", "agent", now - 20)
            .unwrap();

        // Försök 1 misslyckas -> tappas inte bort och loopar inte direkt.
        d.poll_wakeups_at(now);
        let w = store.wakeup(id).unwrap().unwrap();
        assert_eq!(w.state, "pending");
        assert_eq!(w.attempts, 1);
        assert!(w.retry_after >= now + 60);

        // Före retry_after görs inget nytt försök.
        d.poll_wakeups_at(w.retry_after - 1);
        assert_eq!(store.wakeup(id).unwrap().unwrap().attempts, 1);

        // Fortsätt misslyckas upp till MAX_START_ATTEMPTS -> synligt fel, väckning borttagen.
        let mut t = w.retry_after;
        for _ in 1..sc_core::wakeup::MAX_START_ATTEMPTS {
            d.poll_wakeups_at(t);
            if let Some(next) = store.wakeup(id).unwrap() {
                t = next.retry_after;
            }
        }
        assert!(store.wakeup(id).unwrap().is_none());
        let log = events(&d, id);
        assert!(log.iter().any(|m| {
            matches!(
                m,
                ServerMsg::Event {
                    event: AgentEvent::Error { message, .. },
                    ..
                } if message.contains("Automatic resume failed")
            )
        }));
    }

    #[test]
    fn quota_safety_net_schedules_and_delivers_resume_before_queue() {
        fake_agents();
        let dir = tmp("quota-net");
        let d = Daemon::new(&dir, None).unwrap();
        let reset = sc_core::now() + 3600;
        let week_reset = sc_core::now() + 2 * 86_400;
        set_probe(
            &d,
            vec![
                LimitWindow {
                    name: "5 hours".into(),
                    used_percent: 100.0,
                    resets_at: Some(reset),
                },
                LimitWindow {
                    name: "Week".into(),
                    used_percent: 40.0,
                    resets_at: Some(week_reset),
                },
            ],
        );

        let run = spec("QUOTA");
        let id = run.session_id;
        d.start(run).unwrap();
        // Köa ett meddelande som ska levereras EFTER den automatiska återupptagningen.
        d.change(ClientMsg::QueueAdd {
            session_id: id,
            text: "queued follow-up".into(),
            source: sc_core::queue::Source::User,
            id: None,
        })
        .unwrap();
        let store = Store::open(&d.db_path).unwrap();
        wait_for(|| {
            d.running().is_empty()
                && store.pending_quota_safety(id).unwrap().is_none()
                && events(&d, id).iter().any(|m| {
                    matches!(
                        m,
                        ServerMsg::Event {
                            event: AgentEvent::Text { text },
                            ..
                        } if text.contains("Will continue automatically at ")
                    )
                })
        });
        let w = store.wakeup(id).unwrap().unwrap();
        assert_eq!(w.wake_at, reset + 60);
        assert_eq!(w.source, "quota");

        // Kvotfelet kommer direkt (före Done) och säkerhetsnätets notis kommer som Text efter Done.
        let log = events(&d, id);
        let err_idx = log
            .iter()
            .position(|m| {
                matches!(
                    m,
                    ServerMsg::Event {
                        event: AgentEvent::Error { quota: true, message },
                        ..
                    } if message.contains("Automatic queue delivery paused. Queued messages are kept.")
                )
            })
            .expect("quota error missing");
        let done_idx = log
            .iter()
            .position(|m| matches!(m, ServerMsg::Done { .. }))
            .expect("Done missing");
        let notice_idx = log
            .iter()
            .position(|m| {
                matches!(
                    m,
                    ServerMsg::Event {
                        event: AgentEvent::Text { text },
                        ..
                    } if text.contains("Will continue automatically at ")
                )
            })
            .expect("auto-resume notice missing");
        assert!(err_idx < done_idx && done_idx < notice_idx, "{log:?}");
        // Kön är pausad tills väckningen körs.
        assert_eq!(d.log.lock().unwrap().queue(id).unwrap().0.len(), 1);

        // Väckningen körs: återupptagningen går FÖRST, därefter det köade meddelandet.
        d.poll_wakeups_at(reset + 60);
        wait_for(|| d.running().is_empty());
        assert!(store.wakeup(id).unwrap().is_none());
        assert!(d.log.lock().unwrap().queue(id).unwrap().is_empty());

        let users: Vec<String> = events(&d, id)
            .into_iter()
            .filter_map(|m| match m {
                ServerMsg::Event {
                    event: AgentEvent::User { text, .. },
                    ..
                } => Some(text),
                _ => None,
            })
            .collect();
        let resume_idx = users
            .iter()
            .position(|t| t.contains("[Automatic resume]"))
            .expect("resume prompt missing");
        let queued_idx = users
            .iter()
            .position(|t| t == "queued follow-up")
            .expect("queued prompt missing");
        assert!(
            resume_idx < queued_idx,
            "automatic resume must run before queued message: {users:?}"
        );
    }

    #[test]
    fn quota_safety_net_keeps_later_agent_wakeup_and_handles_no_reset_time() {
        fake_agents();
        // Fall 1: Agenten har redan satt en väckning EFTER återställningen -> den behålls.
        let dir = tmp("quota-keep");
        let d = Daemon::new(&dir, None).unwrap();
        let reset = sc_core::now() + 3600;
        set_probe(
            &d,
            vec![LimitWindow {
                name: "5 hours".into(),
                used_percent: 99.0,
                resets_at: Some(reset),
            }],
        );
        let run = spec("QUOTA");
        let id = run.session_id;
        d.start(run).unwrap();
        let store = Store::open(&d.db_path).unwrap();
        store
            .set_wakeup(id, reset + 600, "agent handover", "agent", sc_core::now())
            .unwrap();
        wait_for(|| {
            d.running().is_empty()
                && store.pending_quota_safety(id).unwrap().is_none()
                && events(&d, id).iter().any(|m| {
                    matches!(
                        m,
                        ServerMsg::Event {
                            event: AgentEvent::Text { text },
                            ..
                        } if text.contains("Will continue automatically at ")
                    )
                })
        });
        let w = store.wakeup(id).unwrap().unwrap();
        assert_eq!(w.wake_at, reset + 600);
        assert_eq!(w.note, "agent handover");
        assert_eq!(w.source, "agent");

        // Fall 2: Ingen återställningstid känd -> schemalägg inget, säg att chatten inte fortsätter.
        let dir2 = tmp("quota-noreset");
        let d2 = Daemon::new(&dir2, None).unwrap();
        set_failing_probe(&d2);
        let run2 = spec("QUOTA");
        let id2 = run2.session_id;
        d2.start(run2).unwrap();
        wait_for(|| {
            d2.running().is_empty()
                && events(&d2, id2).iter().any(|m| {
                    matches!(
                        m,
                        ServerMsg::Event {
                            event: AgentEvent::Text { text },
                            ..
                        } if text.contains("Will not continue automatically")
                    )
                })
        });
        assert!(
            Store::open(&d2.db_path)
                .unwrap()
                .wakeup(id2)
                .unwrap()
                .is_none()
        );

        // Fall 3: Återställning mer än 8 dygn bort -> schemalägg inget.
        let dir3 = tmp("quota-8d");
        let d3 = Daemon::new(&dir3, None).unwrap();
        set_probe(
            &d3,
            vec![LimitWindow {
                name: "Week".into(),
                used_percent: 100.0,
                resets_at: Some(sc_core::now() + 9 * 86_400),
            }],
        );
        let run3 = spec("QUOTA");
        let id3 = run3.session_id;
        d3.start(run3).unwrap();
        wait_for(|| {
            d3.running().is_empty()
                && events(&d3, id3).iter().any(|m| {
                    matches!(
                        m,
                        ServerMsg::Event {
                            event: AgentEvent::Text { text },
                            ..
                        } if text.contains("Will not continue automatically")
                    )
                })
        });
        assert!(
            Store::open(&d3.db_path)
                .unwrap()
                .wakeup(id3)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn quota_safety_net_stops_after_three_consecutive_auto_resumes_and_resets_on_user() {
        fake_agents();
        let dir = tmp("quota-loop");
        let d = Daemon::new(&dir, None).unwrap();
        let reset = sc_core::now() + 3600;
        set_probe(
            &d,
            vec![LimitWindow {
                name: "5 hours".into(),
                used_percent: 100.0,
                resets_at: Some(reset),
            }],
        );
        // Lägg in en session vars väcknings-handover innehåller "QUOTA" så att FAKE_CLAUDE
        // slutar i kvotfel varje gång.
        let run = spec("QUOTA");
        let id = run.session_id;
        let wait_safety = |d: &Daemon, store: &Store, prev_notices: usize| {
            wait_for(|| {
                let notices = events(d, id)
                    .iter()
                    .filter(|m| {
                        matches!(
                            m,
                            ServerMsg::Event {
                                event: AgentEvent::Text { text },
                                ..
                            } if text.starts_with("Will continue")
                                || text.starts_with("Will not continue")
                        )
                    })
                    .count();
                d.running().is_empty()
                    && store.pending_quota_safety(id).unwrap().is_none()
                    && notices > prev_notices
            });
        };

        d.start(run).unwrap();
        let store = Store::open(&d.db_path).unwrap();
        wait_safety(&d, &store, 0);

        assert_eq!(store.auto_quota_streak(id), 0);
        assert!(store.wakeup(id).unwrap().is_some());

        // Automatisk återupptagning #1 och #2 slutar i kvotfel -> schemalägger nästa.
        for (i, expected_streak) in [1u32, 2].into_iter().enumerate() {
            store
                .set_wakeup(id, reset + 60, "QUOTA again", "quota", sc_core::now())
                .unwrap();
            d.poll_wakeups_at(reset + 60);
            wait_safety(&d, &store, i + 1);
            assert_eq!(store.auto_quota_streak(id), expected_streak);
            assert!(
                store.wakeup(id).unwrap().is_some(),
                "streak {expected_streak} should still schedule"
            );
        }

        // Automatisk återupptagning #3 slutar i kvotfel -> nu är taket (3) nått, inget mer!
        store
            .set_wakeup(id, reset + 60, "QUOTA third", "quota", sc_core::now())
            .unwrap();
        d.poll_wakeups_at(reset + 60);
        wait_safety(&d, &store, 3);
        assert_eq!(store.auto_quota_streak(id), 3);
        assert!(
            store.wakeup(id).unwrap().is_none(),
            "must not schedule after 3 consecutive auto-resumes ending in quota error"
        );
        let log = events(&d, id);
        assert!(log.iter().any(|m| matches!(
            m,
            ServerMsg::Event {
                event: AgentEvent::Text { text },
                ..
            } if text.contains("stopped after 3 consecutive quota errors")
        )));

        // Ett användarmeddelande nollställer räknaren så att säkerhetsnätet fungerar igen.
        let mut user_turn = spec("QUOTA");
        user_turn.session_id = id;
        d.start(user_turn).unwrap();
        wait_safety(&d, &store, 4);
        assert_eq!(store.auto_quota_streak(id), 0);
        assert!(store.wakeup(id).unwrap().is_some());
    }

    #[test]
    fn quota_exit_emits_done_before_slow_probe_and_user_message_starts_normally() {
        fake_agents();
        let dir = tmp("quota-async");
        let d = Daemon::new(&dir, None).unwrap();
        let reset = sc_core::now() + 3600;
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let _ = d.usage.probe.set(Arc::new(move |provider| {
            let _ = entered_tx.send(());
            let _ = release_rx.lock().unwrap().recv();
            Reading {
                provider,
                at: sc_core::now(),
                result: Ok(vec![LimitWindow {
                    name: "5 hours".into(),
                    used_percent: 100.0,
                    resets_at: Some(reset),
                }]),
            }
        }));

        let run = spec("QUOTA");
        let id = run.session_id;
        d.start(run).unwrap();
        // Kvotläsningen kör på en egen tråd, men chatten är redan ledig med Done.
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("probe should start");
        wait_for(|| d.running().is_empty());
        let log = events(&d, id);
        assert!(log.iter().any(|m| matches!(m, ServerMsg::Done { .. })));
        let store = Store::open(&d.db_path).unwrap();
        assert!(store.pending_quota_safety(id).unwrap().is_some());

        // Ett nytt användarmeddelande efter Done startar direkt normalt och ogiltigförklarar proben.
        let mut next = spec("hej");
        next.session_id = id;
        d.start(next).unwrap();
        wait_for(|| d.running().is_empty());
        assert!(store.pending_quota_safety(id).unwrap().is_none());

        // När den gamla kvotläsningen släpps igenom får den varken schemalägga eller sända notis.
        let _ = release_tx.send(());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(store.wakeup(id).unwrap().is_none());
        let log_after = events(&d, id);
        assert!(!log_after.iter().any(|m| matches!(
            m,
            ServerMsg::Event {
                event: AgentEvent::Text { text },
                ..
            } if text.starts_with("Will continue") || text.starts_with("Will not continue")
        )));
    }

    #[test]
    fn pending_quota_safety_net_is_redone_after_restart() {
        fake_agents();
        let dir = tmp("quota-restart");
        let d = Daemon::new(&dir, None).unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let _ = d.usage.probe.set(Arc::new(move |provider| {
            let _ = entered_tx.send(());
            let _ = release_rx.lock().unwrap().recv();
            Reading {
                provider,
                at: sc_core::now(),
                result: Err("aborted".into()),
            }
        }));

        let run = spec("QUOTA");
        let id = run.session_id;
        d.start(run).unwrap();
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("probe should start");
        wait_for(|| d.running().is_empty());
        // Simulera nedstängning innan kvotläsningen hinner bli klar.
        d.stopping.store(true, Ordering::SeqCst);
        let _ = release_tx.send(());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            Store::open(&d.db_path)
                .unwrap()
                .pending_quota_safety(id)
                .unwrap()
                .is_some()
        );
        drop(d);

        // Vid omstart görs säkerhetsnätet om och schemalägger väckningen.
        let reset = sc_core::now() + 3600;
        let d2 = Daemon::new(&dir, None).unwrap();
        set_probe(
            &d2,
            vec![LimitWindow {
                name: "5 hours".into(),
                used_percent: 100.0,
                resets_at: Some(reset),
            }],
        );
        d2.resume();
        let store = Store::open(&d2.db_path).unwrap();
        wait_for(|| {
            store.pending_quota_safety(id).unwrap().is_none() && store.wakeup(id).unwrap().is_some()
        });
        assert_eq!(store.wakeup(id).unwrap().unwrap().wake_at, reset + 60);
        assert!(events(&d2, id).iter().any(|m| matches!(
            m,
            ServerMsg::Event {
                event: AgentEvent::Text { text },
                ..
            } if text.contains("Will continue automatically at ")
        )));
    }

    #[test]
    fn due_agent_wakeup_during_quota_exit_without_reset_time_reports_scheduled() {
        fake_agents();
        let dir = tmp("quota-due-agent");
        let d = Daemon::new(&dir, None).unwrap();
        set_failing_probe(&d);

        let run = spec("QUOTA");
        let id = run.session_id;
        d.start(run).unwrap();
        let store = Store::open(&d.db_path).unwrap();
        let due_at = sc_core::now() - 10;
        store
            .set_wakeup(id, due_at, "already due agent wakeup", "agent", due_at - 30)
            .unwrap();
        wait_for(|| {
            d.running().is_empty()
                && store.pending_quota_safety(id).unwrap().is_none()
                && events(&d, id).iter().any(|m| {
                    matches!(
                        m,
                        ServerMsg::Event {
                            event: AgentEvent::Text { text },
                            ..
                        } if text.starts_with("Will continue") || text.starts_with("Will not continue")
                    )
                })
        });
        let w = store.wakeup(id).unwrap().unwrap();
        assert_eq!(w.source, "agent");
        assert_eq!(w.wake_at, due_at);
        let log = events(&d, id);
        assert!(
            log.iter().any(|m| matches!(
                m,
                ServerMsg::Event {
                    event: AgentEvent::Text { text },
                    ..
                } if text.contains("Will continue automatically at ")
            )),
            "expected Scheduled notice for already-due agent wakeup in {log:?}"
        );
    }

    #[test]
    fn stop_after_quota_error_before_exit_skips_safety_net() {
        fake_agents();
        let dir = tmp("quota-stop");
        let d = Daemon::new(&dir, None).unwrap();
        let reset = sc_core::now() + 3600;
        set_probe(
            &d,
            vec![LimitWindow {
                name: "5 hours".into(),
                used_percent: 100.0,
                resets_at: Some(reset),
            }],
        );

        let run = spec("QUOTA_SLOW");
        let id = run.session_id;
        d.start(run).unwrap();
        // Vänta tills kvotfelet har kommit men processen fortfarande lever.
        wait_for(|| {
            events(&d, id).iter().any(|m| {
                matches!(
                    m,
                    ServerMsg::Event {
                        event: AgentEvent::Error { quota: true, .. },
                        ..
                    }
                )
            })
        });
        assert!(!d.running().is_empty());
        // Användaren trycker Stopp innan processen avslutas.
        d.cancel(id);
        wait_for(|| d.running().is_empty());
        std::thread::sleep(std::time::Duration::from_millis(100));

        let store = Store::open(&d.db_path).unwrap();
        assert!(store.wakeup(id).unwrap().is_none());
        assert!(store.pending_quota_safety(id).unwrap().is_none());
        let log = events(&d, id);
        assert!(!log.iter().any(|m| matches!(
            m,
            ServerMsg::Event {
                event: AgentEvent::Text { text },
                ..
            } if text.starts_with("Will continue") || text.starts_with("Will not continue")
        )));
    }

    #[test]
    fn wakeup_start_hands_over_queued_message_after_resume_prompt() {
        fake_agents();
        let dir = tmp("wake-handover");
        let d = Daemon::new(&dir, None).unwrap();
        let run = spec("hej");
        let id = run.session_id;
        d.start(run).unwrap();
        wait_for(|| d.running().is_empty());

        // Pausa chatten (som efter kvotfel) och lägg ett köat meddelande i kön.
        d.log
            .lock()
            .unwrap()
            .0
            .execute(
                "UPDATE sessions SET paused=1 WHERE session_id=?",
                [id.to_string()],
            )
            .unwrap();
        d.change(ClientMsg::QueueAdd {
            session_id: id,
            text: "check search".into(),
            source: sc_core::queue::Source::User,
            id: None,
        })
        .unwrap();
        assert_eq!(d.log.lock().unwrap().queue(id).unwrap().0.len(), 1);

        // Väckningen använder READ_NOTE som kräver att det köade meddelandet injiceras i turen.
        let now = sc_core::now();
        let store = Store::open(&d.db_path).unwrap();
        store
            .set_wakeup(id, now - 10, "READ_NOTE", "quota", now - 20)
            .unwrap();
        d.poll_wakeups_at(now);
        wait_for(|| d.running().is_empty());

        assert!(d.log.lock().unwrap().queue(id).unwrap().is_empty());
        let users: Vec<(bool, String)> = events(&d, id)
            .into_iter()
            .filter_map(|m| match m {
                ServerMsg::Event {
                    event: AgentEvent::User { during_work, text },
                    ..
                } => Some((during_work, text)),
                _ => None,
            })
            .collect();
        let resume_idx = users
            .iter()
            .position(|(dw, t)| !dw && t.contains("[Automatic resume]") && t.contains("READ_NOTE"))
            .expect("resume prompt missing");
        let handed_idx = users
            .iter()
            .position(|(dw, t)| *dw && t == "check search")
            .expect("queued message should be handed over during resumed turn");
        assert!(resume_idx < handed_idx, "{users:?}");
    }
}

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
  # Raden är JSON, och rapporten nämner uppgifterna som annars skulle matcha nedan.
  *"[Helper results]"*) ;;
  *SLOWLY*) sleep 1.5;;
  *HELPER_FAIL*)
    sleep 1.5
    echo '{"type":"result","is_error":true,"result":"boom"}'
    exit 1;;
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
        continue_on_reset: None,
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
        images: Vec::new(),
        attachments: Vec::new(),
        account: None,
    }
}

#[cfg(unix)]
#[test]
fn queued_turn_runs_after_update_health_check() {
    fake_agents();
    let dir = tempfile::tempdir().unwrap();
    let health = std::fs::File::create(dir.path().join("update-health.lock")).unwrap();
    health.lock().unwrap();
    let daemon = Daemon::new(dir.path(), None).unwrap();
    assert!(daemon.updater.restarting());
    let run = spec("message during update");
    let id = run.session_id;
    daemon.start(run).unwrap();
    daemon.resume();
    assert!(daemon.running().is_empty());
    drop(health);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let replay = daemon.log.lock().unwrap().after(id, 0);
        if replay.iter().any(|m| {
            matches!(
                m,
                ServerMsg::Done {
                    status: RunStatus::Done,
                    ..
                }
            )
        }) {
            assert_eq!(replay.iter().filter(|m|matches!(m,ServerMsg::Event{event:AgentEvent::User{text,..},..} if text=="message during update")).count(),1);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{replay:?}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn update_state_is_broadcast_to_other_clients() {
    use sc_core::protocol::UpdateAction;
    let addr = start_daemon();
    let mut observer = connect(&addr, "hemlig").unwrap();
    // List doubles as a barrier: the observing socket is subscribed.
    send(&mut observer, &ClientMsg::List);
    let _ = recv(&mut observer);
    let mut client = connect(&addr, "hemlig").unwrap();
    send(&mut client, &ClientMsg::vm_update(UpdateAction::Cancel));
    let reply = recv(&mut client);
    assert!(matches!(reply, ServerMsg::VmUpdate { .. }));
    assert_eq!(recv(&mut observer), reply);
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
    send(
        &mut ws,
        &ClientMsg::Cancel {
            session_id: id,
            wakeup_only: false,
        },
    );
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
                sender: Some(sc_core::Sender::User),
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
fn project_notes_read_creates_and_write_updates() {
    let dir = tmp("notes");
    let mut ws = connect(&start_daemon(), "hemlig").unwrap();
    send(
        &mut ws,
        &ClientMsg::ProjectNotesRead {
            workdir: dir.display().to_string(),
        },
    );
    let ServerMsg::ProjectNotes {
        roadmap,
        fixes,
        error: None,
        ..
    } = recv(&mut ws)
    else {
        panic!("expected ProjectNotes")
    };
    assert_eq!(roadmap, sc_core::notes::DEFAULT_ROADMAP);
    assert_eq!(fixes, sc_core::notes::DEFAULT_FIXES);

    send(
        &mut ws,
        &ClientMsg::ProjectNotesWrite {
            workdir: dir.display().to_string(),
            roadmap: Some("# Roadmap\n- [ ] New\n".into()),
            fixes: None,
        },
    );
    assert!(matches!(
        recv(&mut ws),
        ServerMsg::ProjectNotesSaved { error: None, .. }
    ));
    assert_eq!(
        std::fs::read_to_string(dir.join("ROADMAP.md")).unwrap(),
        "# Roadmap\n- [ ] New\n"
    );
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
            sender: None,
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
            attachments: Vec::new(),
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
            attachments: Vec::new(),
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
            attachments: Vec::new(),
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
                    event:
                        AgentEvent::User {
                            text, during_work, ..
                        },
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
        assert_eq!(log.iter().filter(|e|matches!(e,ServerMsg::Event{event:AgentEvent::User{during_work:true,text,..},..} if text.contains("check search"))).count(),1);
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
        let ServerMsg::Sessions {
            sessions, deleted, ..
        } = d.sessions_msg()
        else {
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
        let ServerMsg::Sessions {
            sessions, deleted, ..
        } = d.sessions_msg()
        else {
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
        let ServerMsg::Sessions {
            sessions, deleted, ..
        } = recv(ws)
        else {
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
        let mut req_spec = spec("helper work");
        req_spec.session_id = s1;
        store
            .add_task_request(&sc_store::TaskRequest {
                task_id: t1.id,
                spec: req_spec,
                trusted: false,
                timeout: std::time::Duration::from_secs(60),
            })
            .unwrap();
        let t2 = seed_task(&store, s1, RunStatus::Done, 500);
        let t3 = seed_task(&store, s2, RunStatus::Running, 500);
        (t1, t2, t3)
    };

    let _restarted = Daemon::new(&dir, None).unwrap();
    let store = sc_store::Store::open(&dir.join("simplecoding.db")).unwrap();
    for orig in [&running1, &running2] {
        let got = store.task(orig.id).unwrap().unwrap();
        assert_eq!(got.status, RunStatus::Cancelled);
        assert_eq!(got.result, helpers::RESTARTED_HELPER);
        assert!(got.updated_at > orig.updated_at);
    }
    assert_eq!(store.task(done1.id).unwrap().unwrap(), done1);
    assert_eq!(store.active_task_requests(s1).unwrap(), 0);
    // Rapportraden finns kvar så att ledaren meddelas efter omstarten.
    let due = store.due_task_reports(sc_core::now()).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].0, s1);
    assert_eq!(due[0].1.len(), 1);
    assert_eq!(due[0].1[0].id, running1.id);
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

    // Main run finishing Done keeps chat_a's running helpers alive.
    let mut main_run = spec("hej");
    main_run.session_id = chat_a;
    send(&mut ws, &ClientMsg::Start { run: main_run });
    let (_, status) = until_done(&mut ws);
    assert_eq!(status, RunStatus::Done);
    {
        let store = sc_store::Store::open(&dir.join("simplecoding.db")).unwrap();
        assert_eq!(
            store.task(a_running.id).unwrap().unwrap().status,
            RunStatus::Running
        );
    }

    // Cancelling the running main chat stops chat_a's running task and notifies followers.
    // Sidoagentens TO_AGENT-meddelande startar en egen tur i chat_a: vänta ut den först.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !daemon.running().is_empty() {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let mut ws = connect(&addr, "hemlig").unwrap();
    let mut stop_run = spec("SOV");
    stop_run.session_id = chat_a;
    send(&mut ws, &ClientMsg::Start { run: stop_run });
    while !daemon.running().contains(&chat_a) {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    send(
        &mut ws,
        &ClientMsg::Cancel {
            session_id: chat_a,
            wakeup_only: false,
        },
    );
    let (_, status) = until_done(&mut ws);
    assert_eq!(status, RunStatus::Cancelled);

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
        attachments: Vec::new(),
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
            attachments: Vec::new(),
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
                disabled_providers: Vec::new(),
                bridge_addr: None,
                bridge_token: None,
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
                attachments: Vec::new(),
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

    fn wait_until(mut ready: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(15);
        while !ready() {
            assert!(Instant::now() < end, "timed out");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn leader_users(d: &Daemon, id: Uuid) -> Vec<String> {
        d.log
            .lock()
            .unwrap()
            .after(id, 0)
            .into_iter()
            .filter_map(|m| match m {
                ServerMsg::Event {
                    event: AgentEvent::User { text, .. },
                    ..
                } => Some(text),
                _ => None,
            })
            .collect()
    }

    fn session_info(d: &Daemon, id: Uuid) -> SessionInfo {
        let ServerMsg::Sessions { sessions, .. } = d.sessions_msg() else {
            panic!("no sessions");
        };
        sessions.into_iter().find(|s| s.session_id == id).unwrap()
    }

    #[test]
    fn leader_done_keeps_helpers_running_and_reports_when_all_finish() {
        let s = setup();
        let mcp = s.mcp(Duration::from_secs(60));
        let mut ws = connect(&s.addr, "hemlig").unwrap();
        // Barriär så att klienten tar emot utsändningar.
        send(&mut ws, &ClientMsg::List);
        let _ = recv(&mut ws);

        // Starta ledaren med `LATE` (väntar på `go`) och beställ två hjälpagenter.
        let mut leader = spec("LATE");
        leader.session_id = s.leader;
        leader.workdir = s.work.clone();
        s.daemon.start(leader).unwrap();
        // Långsamma, annars får ledaren resultatet redan i svaret på beställningen.
        let t1 = s.delegate(&mcp, "SLOWLY one", 0);
        let t2 = s.delegate(&mcp, "SLOWLY two", 0);
        // Släpp ledaren så att den slutar Done.
        std::fs::write(Path::new(&s.work).join("go"), "").unwrap();

        // Ledaren slutar Done: båda hjälpagenterna går klart och rapportturen startar först när båda är klara.
        wait_until(|| !s.daemon.running().contains(&s.leader));
        wait_until(|| {
            let reports: Vec<_> = leader_users(&s.daemon, s.leader)
                .into_iter()
                .filter(|t| sc_core::helper_report::is_report(t))
                .collect();
            !reports.is_empty() && s.daemon.running().is_empty()
        });

        assert_eq!(
            s.store().task(t1.id).unwrap().unwrap().status,
            RunStatus::Done
        );
        assert_eq!(
            s.store().task(t2.id).unwrap().unwrap().status,
            RunStatus::Done
        );
        let reports: Vec<_> = leader_users(&s.daemon, s.leader)
            .into_iter()
            .filter(|t| sc_core::helper_report::is_report(t))
            .collect();
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert!(reports[0].contains(&t1.id.to_string()), "{}", reports[0]);
        assert!(reports[0].contains(&t2.id.to_string()), "{}", reports[0]);
        assert!(!reports[0].contains("still running"), "{}", reports[0]);
        assert!(
            s.store()
                .due_task_reports(sc_core::now())
                .unwrap()
                .is_empty()
        );
        assert_eq!(session_info(&s.daemon, s.leader).helper_running, 0);
    }

    #[test]
    fn unclaimed_request_from_finished_leader_still_starts_and_reports() {
        let s = setup();
        let mut leader = spec("hej");
        leader.session_id = s.leader;
        leader.workdir = s.work.clone();
        s.daemon.start(leader).unwrap();
        wait_until(|| s.daemon.running().is_empty());

        // Beställning inlagd precis när ledaren redan avslutat: `serve` plockar ändå upp den.
        let mcp = s.mcp(Duration::from_secs(60));
        let reply = mcp
            .handle(
                &serde_json::json!({"id": 1, "method": "tools/call", "params": {
                    "name": "delegate_to_claude",
                    "arguments": {"task": "SLOWLY", "readonly": true, "wait_seconds": 0}
                }}),
            )
            .unwrap();
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let task = s.store().tasks(s.leader).unwrap().pop().unwrap();

        wait_until(|| {
            s.store().task(task.id).unwrap().unwrap().status == RunStatus::Done
                && leader_users(&s.daemon, s.leader)
                    .iter()
                    .any(|t| sc_core::helper_report::is_report(t))
                && s.daemon.running().is_empty()
        });
    }

    #[test]
    fn cancel_on_waiting_leader_stops_helpers_clears_reports_and_broadcasts_sessions() {
        let s = setup();
        let mcp = s.mcp(Duration::from_secs(60));
        let mut leader = spec("LATE");
        leader.session_id = s.leader;
        leader.workdir = s.work.clone();
        s.daemon.start(leader).unwrap();
        let helper = s.delegate(&mcp, "SOV", 0);
        std::fs::write(Path::new(&s.work).join("go"), "").unwrap();

        // Vänta tills ledaren är ledig men hjälpagenten fortfarande kör.
        wait_until(|| {
            !s.daemon.running().contains(&s.leader) && s.daemon.running().contains(&helper.id)
        });
        let info = session_info(&s.daemon, s.leader);
        assert!(!info.running);
        assert_eq!(info.helper_running, 1);

        let mut ws = connect(&s.addr, "hemlig").unwrap();
        send(&mut ws, &ClientMsg::List);
        let _ = recv(&mut ws);

        send(
            &mut ws,
            &ClientMsg::Cancel {
                session_id: s.leader,
                wakeup_only: false,
            },
        );
        // Klienten får en ny sessionslista med helper_running == 0.
        loop {
            if let ServerMsg::Sessions { sessions, .. } = recv(&mut ws)
                && let Some(i) = sessions.iter().find(|i| i.session_id == s.leader)
                && i.helper_running == 0
            {
                break;
            }
        }
        wait_until(|| s.daemon.running().is_empty());
        assert_eq!(
            s.store().task(helper.id).unwrap().unwrap().status,
            RunStatus::Cancelled
        );
        assert!(
            s.store()
                .due_task_reports(sc_core::now())
                .unwrap()
                .is_empty()
        );
        s.daemon.poll_task_reports();
        assert!(
            !leader_users(&s.daemon, s.leader)
                .iter()
                .any(|t| sc_core::helper_report::is_report(t))
        );
    }

    #[test]
    fn pending_restart_on_leader_does_not_stop_helpers() {
        let s = setup();
        let mcp = s.mcp(Duration::from_secs(60));
        let mut leader = spec("SOV");
        leader.session_id = s.leader;
        leader.provider = Provider::Codex;
        leader.workdir = s.work.clone();
        s.daemon.start(leader).unwrap();
        wait_until(|| {
            s.daemon
                .log
                .lock()
                .unwrap()
                .after(s.leader, 0)
                .iter()
                .any(|m| {
                    matches!(
                        m,
                        ServerMsg::Event {
                            event: AgentEvent::Started { .. },
                            ..
                        }
                    )
                })
        });
        let helper = s.delegate(&mcp, "SOV", 0);
        wait_until(|| s.daemon.running().contains(&helper.id));

        // QueueSendNow på Codex sätter `run.restart` och startar om ledaren med `--resume`.
        s.daemon
            .change(ClientMsg::QueueAdd {
                session_id: s.leader,
                text: "next".into(),
                source: sc_core::queue::Source::User,
                id: None,
                attachments: Vec::new(),
            })
            .unwrap();
        let key = s.daemon.log.lock().unwrap().queue(s.leader).unwrap().0[0].id;
        s.daemon
            .change(ClientMsg::QueueSendNow {
                session_id: s.leader,
                id: key,
            })
            .unwrap();
        wait_until(|| !s.daemon.running().contains(&s.leader));
        // Hjälpagenten fortsätter köra trots omstarten.
        assert!(s.daemon.running().contains(&helper.id));
        assert_eq!(
            s.store().task(helper.id).unwrap().unwrap().status,
            RunStatus::Running
        );
        s.daemon.cancel(s.leader);
        wait_until(|| s.daemon.running().is_empty());
    }

    #[test]
    fn report_starts_on_first_error_then_reports_remaining_helper() {
        let s = setup();
        let mcp = s.mcp(Duration::from_secs(60));
        let mut leader = spec("LATE");
        leader.session_id = s.leader;
        leader.workdir = s.work.clone();
        s.daemon.start(leader).unwrap();
        let failing = s.delegate(&mcp, "HELPER_FAIL", 0);
        let slow = s.delegate(&mcp, "SOV", 0);
        std::fs::write(Path::new(&s.work).join("go"), "").unwrap();

        // Första rapporten kommer så fort den felande hjälpagenten är klar, medan `slow` kör.
        wait_until(|| {
            leader_users(&s.daemon, s.leader)
                .iter()
                .any(|t| sc_core::helper_report::is_report(t))
                && !s.daemon.running().contains(&s.leader)
        });
        assert!(s.daemon.running().contains(&slow.id));
        let reports: Vec<_> = leader_users(&s.daemon, s.leader)
            .into_iter()
            .filter(|t| sc_core::helper_report::is_report(t))
            .collect();
        assert_eq!(reports.len(), 1);
        assert!(reports[0].contains(&failing.id.to_string()));
        assert!(reports[0].contains("status: error"));
        assert!(reports[0].contains("1 helper is still running"));
        assert!(!reports[0].contains(&slow.id.to_string()));

        // Stoppa den kvarvarande hjälpagenten själv -> andra rapporten kommer till ledaren.
        s.daemon.cancel(slow.id);
        wait_until(|| {
            leader_users(&s.daemon, s.leader)
                .iter()
                .filter(|t| sc_core::helper_report::is_report(t))
                .count()
                == 2
                && s.daemon.running().is_empty()
        });
        let reports: Vec<_> = leader_users(&s.daemon, s.leader)
            .into_iter()
            .filter(|t| sc_core::helper_report::is_report(t))
            .collect();
        assert!(reports[1].contains(&slow.id.to_string()));
        assert!(reports[1].contains("status: stopped"));
        assert!(!reports[1].contains("still running"));
    }

    #[test]
    fn user_can_write_while_waiting_and_wakeup_and_paused_survive_report() {
        let s = setup();
        let mcp = s.mcp(Duration::from_secs(60));
        let gate_dir = tmp("helper-wait-gate");
        let mut leader = spec("WAIT");
        leader.session_id = s.leader;
        leader.workdir = gate_dir.display().to_string();
        s.daemon.start(leader).unwrap();
        // Låt hjälpagenten använda samma låsta mapp via `LATE` som väntar på `go`.
        let mut gated_task = seed_task(&s.store(), s.leader, RunStatus::Running, 10);
        gated_task.workdir = gate_dir.display().to_string();
        gated_task.prompt = "LATE".into();
        s.store().upsert_task(&gated_task).unwrap();
        let mut req_spec = spec("LATE");
        req_spec.session_id = s.leader;
        req_spec.workdir = gate_dir.display().to_string();
        s.store()
            .add_task_request(&sc_store::TaskRequest {
                task_id: gated_task.id,
                spec: req_spec,
                trusted: false,
                timeout: Duration::from_secs(60),
            })
            .unwrap();
        wait_until(|| !s.daemon.running().contains(&s.leader));
        wait_until(|| s.daemon.running().contains(&gated_task.id));

        // Användaren skriver medan hjälpagenten fortfarande kör -> normal tur kör, hjälpagenten fortsätter.
        let mut user_turn = spec("WAIT");
        user_turn.session_id = s.leader;
        user_turn.workdir = gate_dir.display().to_string();
        s.daemon.start(user_turn).unwrap();
        // Släpp hjälpagenten medan användarturen kör: rapporten väntar tills ledaren är ledig.
        std::fs::write(gate_dir.join("go"), "").unwrap();
        wait_until(|| {
            s.store().task(gated_task.id).unwrap().unwrap().status == RunStatus::Done
                && leader_users(&s.daemon, s.leader)
                    .iter()
                    .any(|t| sc_core::helper_report::is_report(t))
                && s.daemon.running().is_empty()
        });
        let users = leader_users(&s.daemon, s.leader);
        let user_idx = users.iter().rposition(|t| t == "WAIT").unwrap();
        let report_idx = users
            .iter()
            .position(|t| sc_core::helper_report::is_report(t))
            .unwrap();
        assert!(user_idx < report_idx, "{users:?}");

        // En väntande väckning och `paused`-flaggan överlever en rapporttur.
        let now = sc_core::now();
        s.store()
            .set_wakeup(s.leader, now + 3600, "later handover", "agent", now)
            .unwrap();
        s.daemon
            .log
            .lock()
            .unwrap()
            .0
            .execute(
                "UPDATE sessions SET paused=1 WHERE session_id=?",
                [s.leader.to_string()],
            )
            .unwrap();
        let mut q = sc_core::queue::Queue::default();
        q.add("paused item".into(), sc_core::queue::Source::User);
        s.daemon.save(s.leader, q).unwrap();

        let _ = mcp; // håll setup-kontexten levande
        let mut second = seed_task(&s.store(), s.leader, RunStatus::Done, 20);
        second.result = "second done".into();
        s.store().upsert_task(&second).unwrap();
        let mut r2 = spec("second");
        r2.session_id = s.leader;
        s.store()
            .add_task_request(&sc_store::TaskRequest {
                task_id: second.id,
                spec: r2,
                trusted: false,
                timeout: Duration::from_secs(60),
            })
            .unwrap();
        s.store().remove_task_request(second.id).unwrap();

        s.daemon.poll_task_reports();
        wait_until(|| s.daemon.running().is_empty());
        assert!(
            leader_users(&s.daemon, s.leader)
                .iter()
                .any(|t| t.contains("second done"))
        );
        let w = s.store().wakeup(s.leader).unwrap().unwrap();
        assert_eq!(w.note, "later handover");
        assert!(s.daemon.log.lock().unwrap().is_paused(s.leader).unwrap());
        assert_eq!(
            s.daemon
                .log
                .lock()
                .unwrap()
                .queue(s.leader)
                .unwrap()
                .0
                .len(),
            1
        );
    }

    #[test]
    fn quota_error_keeps_helpers_running_and_defers_report_until_cleared() {
        let s = setup();
        let _ = s
            .daemon
            .usage
            .probe
            .set(Arc::new(|provider| sc_adapters::usage::Reading {
                provider,
                at: sc_core::now(),
                result: Ok(vec![sc_core::LimitWindow {
                    name: "5 hours".into(),
                    used_percent: 100.0,
                    resets_at: Some(sc_core::now() + 3600),
                }]),
            }));
        let mcp = s.mcp(Duration::from_secs(60));
        let mut leader = spec("QUOTA");
        leader.session_id = s.leader;
        leader.workdir = s.work.clone();
        s.daemon.start(leader).unwrap();
        let helper = s.delegate(&mcp, "SLOWLY", 0);

        wait_until(|| {
            s.daemon.running().is_empty()
                && s.store().task(helper.id).unwrap().unwrap().status == RunStatus::Done
                && s.store().quota_stop(s.leader).unwrap().is_some()
        });
        // Kvotstopp hindrar rapportturen från att starta.
        s.daemon.poll_task_reports();
        assert!(s.daemon.running().is_empty());
        assert!(
            !leader_users(&s.daemon, s.leader)
                .iter()
                .any(|t| sc_core::helper_report::is_report(t))
        );

        // När kvotstoppet försvinner levereras rapporten.
        s.store().clear_quota_state(s.leader).unwrap();
        s.daemon.poll_task_reports();
        wait_until(|| {
            s.daemon.running().is_empty()
                && leader_users(&s.daemon, s.leader)
                    .iter()
                    .any(|t| sc_core::helper_report::is_report(t))
        });
    }

    #[test]
    fn restart_marks_dead_helpers_and_reports_them_to_leader() {
        let s = setup();
        let mcp = s.mcp(Duration::from_secs(60));
        let mut leader = spec("LATE");
        leader.session_id = s.leader;
        leader.workdir = s.work.clone();
        s.daemon.start(leader).unwrap();
        let helper = s.delegate(&mcp, "SOV", 0);
        std::fs::write(Path::new(&s.work).join("go"), "").unwrap();
        wait_until(|| {
            !s.daemon.running().contains(&s.leader) && s.daemon.running().contains(&helper.id)
        });

        // Stäng ned daemonen medan hjälpagenten kör.
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(s.daemon.shutdown());
        let data = s.data.clone();
        let leader_id = s.leader;
        drop(mcp);
        drop(s);

        let d2 = Daemon::new(&data, Some(PathBuf::from("unused"))).unwrap();
        let store = Store::open(&data.join("simplecoding.db")).unwrap();
        let dead = store.task(helper.id).unwrap().unwrap();
        assert_eq!(dead.status, RunStatus::Cancelled);
        assert_eq!(dead.result, helpers::RESTARTED_HELPER);

        d2.resume();
        wait_until(|| {
            d2.running().is_empty()
                && leader_users(&d2, leader_id)
                    .iter()
                    .any(|t| t.contains(helpers::RESTARTED_HELPER))
        });
    }
}

/// Plattforms-oberoende tester för hjälparrapporter, stopp på ledig ledare och omförsök.
mod helper_report_logic_tests {
    use super::*;
    use sc_store::{PendingQuotaSafety, QuotaStop, Store, TaskRequest};

    fn seed_leader(d: &Daemon, workdir: &str) -> Uuid {
        let mut run = spec("leader");
        run.workdir = workdir.into();
        let id = run.session_id;
        d.log.lock().unwrap().record_start(&run).unwrap();
        let store = Store::open(&d.db_path).unwrap();
        let project = Project::new(workdir, Target::Local);
        store.upsert_project(&project).unwrap();
        let mut session = Session::new(&project, Provider::Claude);
        session.id = id;
        store.upsert_session(&session).unwrap();
        id
    }

    fn add_task_with_report(
        store: &Store,
        leader: Uuid,
        status: RunStatus,
        workdir: &str,
    ) -> sc_core::Task {
        let mut t = seed_task(store, leader, status, 100);
        t.workdir = workdir.into();
        if status == RunStatus::Error {
            t.result = "failed".into();
        }
        store.upsert_task(&t).unwrap();
        let mut req_spec = spec("helper");
        req_spec.session_id = leader;
        req_spec.workdir = workdir.into();
        store
            .add_task_request(&TaskRequest {
                task_id: t.id,
                spec: req_spec,
                trusted: false,
                timeout: std::time::Duration::from_secs(60),
            })
            .unwrap();
        if status != RunStatus::Running {
            store.remove_task_request(t.id).unwrap();
        }
        t
    }

    fn dummy_run() -> Run {
        #[cfg(windows)]
        let cmd = {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", "exit 0"]);
            c
        };
        #[cfg(unix)]
        let cmd = {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", "exit 0"]);
            c
        };
        struct Noop;
        impl sc_core::EventParser for Noop {
            fn parse_line(&mut self, _: &str) -> Vec<AgentEvent> {
                Vec::new()
            }
        }
        Run {
            handle: sc_adapters::process::spawn(cmd, Box::new(Noop), |_| {}).unwrap(),
            provider: Provider::Claude,
            restart: None,
            mode: RunMode::Manual,
            yolo: false,
            compact: false,
            auto_resume: false,
            bridge_token: None,
            restrict_approvals: false,
        }
    }

    #[test]
    fn cancel_on_idle_waiting_leader_stops_helpers_clears_reports_and_broadcasts_sessions() {
        let dir = tmp("cancel-idle-leader");
        let d = Daemon::new(&dir, None).unwrap();
        let leader = seed_leader(&d, "/tmp");
        let store = Store::open(&d.db_path).unwrap();
        let task = add_task_with_report(&store, leader, RunStatus::Running, "/tmp");

        let ServerMsg::Sessions { sessions, .. } = d.sessions_msg() else {
            panic!("no sessions");
        };
        let info = sessions.iter().find(|s| s.session_id == leader).unwrap();
        assert!(!info.running);
        assert_eq!(info.helper_total, 1);
        assert_eq!(info.helper_running, 1);

        let mut rx = d.tx.subscribe();
        d.cancel(leader);

        let got = store.task(task.id).unwrap().unwrap();
        assert_eq!(got.status, RunStatus::Cancelled);
        assert_eq!(got.result, helpers::AGENT_EXITED);
        assert_eq!(store.active_task_requests(leader).unwrap(), 0);
        assert!(store.due_task_reports(sc_core::now()).unwrap().is_empty());

        let msg = rx.try_recv().expect("expected Sessions broadcast");
        let ServerMsg::Sessions { sessions, .. } = msg else {
            panic!("expected Sessions, got {msg:?}");
        };
        let info = sessions.iter().find(|s| s.session_id == leader).unwrap();
        assert!(!info.running);
        assert_eq!(info.helper_running, 0);
    }

    #[test]
    fn delete_session_clears_task_reports_with_and_without_keep_history() {
        let dir = tmp("delete-clears-reports");
        let d = Daemon::new(&dir, None).unwrap();
        let l1 = seed_leader(&d, "/tmp");
        let l2 = seed_leader(&d, "/tmp");
        let store = Store::open(&d.db_path).unwrap();
        add_task_with_report(&store, l1, RunStatus::Done, "/tmp");
        add_task_with_report(&store, l2, RunStatus::Done, "/tmp");
        assert_eq!(store.due_task_reports(sc_core::now()).unwrap().len(), 2);

        d.delete_session(l1, false).unwrap();
        d.delete_session(l2, true).unwrap();
        assert!(store.due_task_reports(sc_core::now()).unwrap().is_empty());
    }

    #[test]
    fn poll_task_reports_guards_busy_restart_queue_quota_and_invalid_targets() {
        let dir = tmp("report-guards");
        let d = Daemon::new(&dir, None).unwrap();
        // Ogiltig mapp så att en felaktig start skulle ha ökat attempts till 1.
        let missing = dir.join("missing").display().to_string();
        let leader = seed_leader(&d, &missing);
        let store = Store::open(&d.db_path).unwrap();
        let task = add_task_with_report(&store, leader, RunStatus::Done, &missing);
        let now = sc_core::now();

        let attempts = |id: Uuid| -> u32 { d.report_attempts(&[id]) };

        // 1. Upptagen ledare: väntar.
        d.runs.lock().unwrap().insert(leader, dummy_run());
        d.poll_task_reports_at(now);
        assert_eq!(attempts(task.id), 0);
        d.runs.lock().unwrap().remove(&leader);

        // 2. Väntande omstart (update_starts): väntar.
        d.log
            .lock()
            .unwrap()
            .0
            .execute(
                "INSERT INTO update_starts(session_id,spec) VALUES (?1,?2)",
                params![leader.to_string(), "{}"],
            )
            .unwrap();
        d.poll_task_reports_at(now);
        assert_eq!(attempts(task.id), 0);
        d.log
            .lock()
            .unwrap()
            .0
            .execute("DELETE FROM update_starts", [])
            .unwrap();

        // 3. Aktiv opausad kö som ska starta själv: väntar.
        let mut q = sc_core::queue::Queue::default();
        q.add("queued".into(), sc_core::queue::Source::User);
        d.save(leader, q).unwrap();
        d.poll_task_reports_at(now);
        assert_eq!(attempts(task.id), 0);
        d.save(leader, sc_core::queue::Queue::default()).unwrap();

        // 4. Kvotstopp och väntande kvotsäkerhetsnät: väntar.
        store
            .set_quota_stop(
                leader,
                &QuotaStop {
                    provider: Provider::Claude,
                    model: None,
                    reset_at: Some(now + 3600),
                },
            )
            .unwrap();
        d.poll_task_reports_at(now);
        assert_eq!(attempts(task.id), 0);
        store.clear_quota_state(leader).unwrap();

        store
            .set_pending_quota_safety(
                leader,
                &PendingQuotaSafety {
                    provider: Provider::Claude,
                    auto_resume: false,
                    turn_limits: Vec::new(),
                    model: None,
                    attempts: 0,
                    next_at: now + 60,
                },
            )
            .unwrap();
        d.poll_task_reports_at(now);
        assert_eq!(attempts(task.id), 0);
        store.clear_quota_state(leader).unwrap();

        // 5. Dold chat och hjälpagent rensas; chat utan lokal mall lämnas orörd.
        let mut hidden_spec = spec("hidden");
        hidden_spec.hidden = true;
        let hidden_id = hidden_spec.session_id;
        d.log.lock().unwrap().record_start(&hidden_spec).unwrap();
        add_task_with_report(&store, hidden_id, RunStatus::Done, &missing);

        let foreign_id = Uuid::new_v4();
        add_task_with_report(&store, foreign_id, RunStatus::Done, &missing);

        // Håll kvar `leader` upptagen så att vi bara testar hidden och foreign.
        d.runs.lock().unwrap().insert(leader, dummy_run());
        d.poll_task_reports_at(now);
        d.runs.lock().unwrap().remove(&leader);
        let due_leaders: Vec<Uuid> = store
            .due_task_reports(now)
            .unwrap()
            .into_iter()
            .map(|(l, _)| l)
            .collect();
        assert!(!due_leaders.contains(&hidden_id));
        assert!(due_leaders.contains(&foreign_id));
    }

    #[test]
    fn failed_report_start_backs_off_and_reports_error_keeping_running_helper() {
        let dir = tmp("report-retry");
        let d = Daemon::new(&dir, None).unwrap();
        let missing = dir.join("missing").display().to_string();
        let leader = seed_leader(&d, &missing);
        let store = Store::open(&d.db_path).unwrap();
        let failed_task = add_task_with_report(&store, leader, RunStatus::Error, &missing);
        let running_task = add_task_with_report(&store, leader, RunStatus::Running, &missing);
        let now = 1_700_000_000i64;

        // Försök 1 misslyckas -> väntar 60 s.
        d.poll_task_reports_at(now);
        assert_eq!(d.report_attempts(&[failed_task.id]), 1);
        assert!(store.due_task_reports(now + 59).unwrap().is_empty());
        assert_eq!(store.due_task_reports(now + 60).unwrap().len(), 1);

        // Försök 2 misslyckas -> väntar 120 s.
        d.poll_task_reports_at(now + 60);
        assert_eq!(d.report_attempts(&[failed_task.id]), 2);
        assert!(store.due_task_reports(now + 179).unwrap().is_empty());
        assert_eq!(store.due_task_reports(now + 180).unwrap().len(), 1);

        // Resterande försök upp till MAX_START_ATTEMPTS -> fel i chatten och bara den raden rensas.
        let mut t = now + 180;
        for step in 2..sc_core::wakeup::MAX_START_ATTEMPTS {
            d.poll_task_reports_at(t);
            t += sc_core::wakeup::retry_backoff_secs(step);
        }
        assert!(store.due_task_reports(t + 10_000).unwrap().is_empty());
        // Den körande hjälpagentens rapportrad finns fortfarande kvar.
        assert_eq!(store.waiting_helpers(leader).unwrap(), 1);
        assert_eq!(
            store.task(running_task.id).unwrap().unwrap().status,
            RunStatus::Running
        );
        let log = d.log.lock().unwrap().after(leader, 0);
        assert!(log.iter().any(|m| matches!(
            m,
            ServerMsg::Event {
                event: AgentEvent::Error { message, .. },
                ..
            } if message.contains("Helper report failed")
        )));
    }

    #[test]
    fn an_account_chat_never_uses_the_default_logins_quota() {
        let d = Daemon::new(&tmp("quota-account"), None).unwrap();
        let window = |used: f64, resets_at| sc_core::LimitWindow {
            name: "5 hours".into(),
            used_percent: used,
            resets_at,
        };
        let now = sc_core::now();
        let login = vec![window(100.0, Some(now + 3600))];
        let read = login.clone();
        let _ = d
            .usage
            .probe
            .set(Arc::new(move |provider| sc_adapters::usage::Reading {
                provider,
                at: sc_core::now(),
                result: Ok(read.clone()),
            }));
        let default = spec("default");
        let mut extra = spec("account");
        // No such folder, so there is nothing to read and nothing is sent anywhere.
        extra.account = Some(format!("no-login-{}", Uuid::new_v4().simple()));
        let job = PendingQuotaSafety {
            provider: Provider::Claude,
            auto_resume: false,
            turn_limits: Vec::new(),
            model: None,
            attempts: 0,
            next_at: 0,
        };
        for run in [&default, &extra] {
            d.log.lock().unwrap().record_start(run).unwrap();
        }

        assert_eq!(d.find_quota_windows(default.session_id, &job, now), login);
        // Read once, the default login's windows are also the cached ones.
        assert!(d.find_quota_windows(extra.session_id, &job, now).is_empty());
        // The phone is told which account each chat runs on.
        let listed = d.log.lock().unwrap().sessions(&Default::default()).unwrap();
        let account = |id| {
            let found = listed.iter().find(|s| s.session_id == id).unwrap();
            found.account.clone()
        };
        assert_eq!(account(default.session_id), None);
        assert_eq!(account(extra.session_id), extra.account);
        let reported = PendingQuotaSafety {
            turn_limits: vec![window(100.0, None)],
            ..job.clone()
        };
        assert_eq!(
            d.find_quota_windows(extra.session_id, &reported, now),
            reported.turn_limits
        );

        // What an account chat reports is not remembered as the VM's quota.
        let report = |id, windows| {
            d.emit(id, Provider::Claude, |seq| ServerMsg::Event {
                at: sc_core::now(),
                session_id: id,
                seq,
                event: AgentEvent::Limits { windows },
            });
        };
        let remembered = || {
            let log = d.log.lock().unwrap();
            log.remembered(Provider::Claude).unwrap().windows
        };
        report(extra.session_id, vec![window(42.0, None)]);
        assert!(remembered().is_empty());
        report(default.session_id, login.clone());
        report(extra.session_id, vec![window(42.0, None)]);
        assert_eq!(remembered(), login);
    }

    #[test]
    fn cancel_wakeup_only_clears_wakeup_and_quota_without_stopping_run_or_helpers() {
        let dir = tmp("cancel-wakeup-only");
        let d = Daemon::new(&dir, None).unwrap();
        let leader = seed_leader(&d, "/tmp");
        let store = Store::open(&d.db_path).unwrap();
        let now = sc_core::now();
        let helper = add_task_with_report(&store, leader, RunStatus::Running, "/tmp");
        store
            .set_wakeup(leader, now + 600, "resume later", "agent", now)
            .unwrap();
        store
            .set_quota_stop(
                leader,
                &QuotaStop {
                    provider: Provider::Claude,
                    model: None,
                    reset_at: Some(now + 3600),
                },
            )
            .unwrap();
        store
            .set_auto_quota_streak(leader, sc_core::wakeup::MAX_CONSECUTIVE_AUTO_QUOTA)
            .unwrap();
        let run = dummy_run();
        let handle = run.handle.clone();
        d.runs.lock().unwrap().insert(leader, run);

        let mut rx = d.tx.subscribe();
        d.cancel_with(leader, true);

        assert!(store.wakeup(leader).unwrap().is_none());
        assert!(store.quota_stop(leader).unwrap().is_none());
        assert_eq!(store.auto_quota_streak(leader), 0);
        assert!(!handle.is_cancelled(), "wakeup_only får inte stoppa turen");
        assert_eq!(
            store.task(helper.id).unwrap().unwrap().status,
            RunStatus::Running,
            "wakeup_only får inte stoppa hjälpagenter"
        );
        assert_eq!(store.active_task_requests(leader).unwrap(), 1);
        assert_eq!(store.waiting_helpers(leader).unwrap(), 1);
        assert!(matches!(rx.try_recv(), Ok(ServerMsg::Sessions { .. })));

        // Riktigt Stopp (`wakeup_only: false`) stoppar både tur och hjälpagenter.
        d.cancel_with(leader, false);
        assert!(handle.is_cancelled());
        assert_eq!(
            store.task(helper.id).unwrap().unwrap().status,
            RunStatus::Cancelled
        );
        assert_eq!(store.active_task_requests(leader).unwrap(), 0);
        assert_eq!(store.waiting_helpers(leader).unwrap(), 0);
        d.runs.lock().unwrap().remove(&leader);
    }

    #[test]
    fn delete_session_keep_history_stops_helpers_and_preserves_histories() {
        let dir = tmp("delete-keep-history-helpers");
        let d = Daemon::new(&dir, None).unwrap();
        let leader = seed_leader(&d, "/tmp");
        let store = Store::open(&d.db_path).unwrap();
        let helper = add_task_with_report(&store, leader, RunStatus::Running, "/tmp");

        // Lägg in historik för både ledaren och hjälpagenten samt en pågående hjälparkörning.
        d.emit(leader, Provider::Claude, |seq| ServerMsg::Event {
            at: 100,
            session_id: leader,
            seq,
            event: AgentEvent::User {
                sender: None,
                during_work: false,
                text: "leader prompt".into(),
            },
        });
        d.emit(helper.id, Provider::Claude, |seq| ServerMsg::Event {
            at: 101,
            session_id: helper.id,
            seq,
            event: AgentEvent::Text {
                text: "helper progress".into(),
            },
        });
        let helper_run = dummy_run();
        let helper_handle = helper_run.handle.clone();
        d.runs.lock().unwrap().insert(helper.id, helper_run);
        let turn = sc_mcp::host::HelperTurn::delegated(
            &store,
            helper.id,
            std::time::Duration::from_secs(60),
        )
        .unwrap();
        d.helpers.lock().unwrap().insert(helper.id, turn);

        d.delete_session(leader, true).unwrap();

        assert!(helper_handle.is_cancelled());
        assert!(!d.helpers.lock().unwrap().contains_key(&helper.id));
        let task = store.task(helper.id).unwrap().unwrap();
        assert_eq!(task.status, RunStatus::Cancelled);
        assert_eq!(task.result, "Chat deleted");
        assert_eq!(store.active_task_requests(leader).unwrap(), 0);
        assert!(store.due_task_reports(sc_core::now()).unwrap().is_empty());
        // Med keep_history=true behålls både ledarens och hjälpagentens historik samt sessionen i store.
        assert!(!store.session_deleted(leader).unwrap());
        assert!(!d.log.lock().unwrap().after(leader, 0).is_empty());
        assert!(!d.log.lock().unwrap().after(helper.id, 0).is_empty());
        d.runs.lock().unwrap().remove(&helper.id);
    }

    #[test]
    fn loop_limit_streak_blocks_report_until_user_acts() {
        let dir = tmp("loop-limit-report");
        let d = Daemon::new(&dir, None).unwrap();
        let missing = dir.join("missing").display().to_string();
        let leader = seed_leader(&d, &missing);
        let store = Store::open(&d.db_path).unwrap();
        let task = add_task_with_report(&store, leader, RunStatus::Done, &missing);
        let now = sc_core::now();

        // Nå LoopLimitReached via apply_quota_safety_net (som anropar clear_quota_state).
        store
            .set_auto_quota_streak(leader, sc_core::wakeup::MAX_CONSECUTIVE_AUTO_QUOTA - 1)
            .unwrap();
        let job = PendingQuotaSafety {
            provider: Provider::Claude,
            auto_resume: true,
            turn_limits: Vec::new(),
            model: None,
            attempts: 0,
            next_at: 0,
        };
        assert_eq!(
            store.apply_quota_safety_net(leader, &job, true, &[], now),
            sc_core::wakeup::QuotaResumeOutcome::LoopLimitReached
        );
        assert!(store.quota_stop(leader).unwrap().is_none());
        assert!(d.is_quota_stopped(&store, leader));

        d.poll_task_reports_at(now);
        assert_eq!(d.report_attempts(&[task.id]), 0);

        // Agentbyte/rensning (wakeup_only cancel) återställer räknaren så att rapporter släpps fram.
        d.cancel_with(leader, true);
        assert!(!d.is_quota_stopped(&store, leader));
        d.poll_task_reports_at(now);
        assert_eq!(d.report_attempts(&[task.id]), 1);

        // Även användarmeddelande återställer räknaren.
        store
            .set_auto_quota_streak(leader, sc_core::wakeup::MAX_CONSECUTIVE_AUTO_QUOTA)
            .unwrap();
        assert!(d.is_quota_stopped(&store, leader));
        d.user_intervened(leader);
        assert!(!d.is_quota_stopped(&store, leader));
    }

    #[test]
    fn session_info_helper_running_excludes_reported_follow_up_but_keeps_helper_active() {
        let dir = tmp("session-info-followup");
        let d = Daemon::new(&dir, None).unwrap();
        let leader = seed_leader(&d, "/tmp");
        let store = Store::open(&d.db_path).unwrap();

        // Avslutad och redan rapporterad uppgift som användaren skickar följdfråga till.
        let mut reported = add_task_with_report(&store, leader, RunStatus::Done, "/tmp");
        reported.result = "done".into();
        store.finish_leader_task(&reported).unwrap();
        store.mark_task_reported(reported.id).unwrap();
        store.start_follow_up_task(reported.id).unwrap();

        let ServerMsg::Sessions { sessions, .. } = d.sessions_msg() else {
            panic!("no sessions");
        };
        let info = sessions.iter().find(|s| s.session_id == leader).unwrap();
        assert_eq!(info.helper_total, 1);
        assert_eq!(info.helper_running, 0);
        assert_eq!(info.helper_active, 1);
        assert_eq!(info.active_helpers(), 1);
    }

    #[test]
    fn unanswered_since_handles_text_deltas_and_antigravity_plan() {
        let dir = tmp("unanswered-deltas-plan");
        let d = Daemon::new(&dir, None).unwrap();
        let missing = dir.join("missing").display().to_string();
        let leader = seed_leader(&d, &missing);
        let store = Store::open(&d.db_path).unwrap();
        let task = add_task_with_report(&store, leader, RunStatus::Done, &missing);
        let t0 = 1_700_000_000i64;

        // 1. Fråga uppdelad över flera TextDelta-händelser (som Antigravity skickar).
        d.emit(leader, Provider::Antigravity, |seq| ServerMsg::Event {
            at: t0,
            session_id: leader,
            seq,
            event: AgentEvent::User {
                sender: None,
                during_work: false,
                text: "ask me".into(),
            },
        });
        for (i, chunk) in ["Need choice:\n```ques", "tions\n[]\n```"]
            .into_iter()
            .enumerate()
        {
            d.emit(leader, Provider::Antigravity, |seq| ServerMsg::Event {
                at: t0 + 1 + i as i64,
                session_id: leader,
                seq,
                event: AgentEvent::TextDelta { text: chunk.into() },
            });
        }
        assert_eq!(d.log.lock().unwrap().unanswered_since(leader), Some(t0 + 2));

        // Håller rapporten under QUESTION_HOLD_SECS men släpper efteråt.
        d.poll_task_reports_at(t0 + 2 + 100);
        assert_eq!(d.report_attempts(&[task.id]), 0);
        d.poll_task_reports_at(t0 + 2 + 30 * 60);
        assert_eq!(d.report_attempts(&[task.id]), 1);

        // 2. Avslutad Antigravity-tur i RunMode::Plan håller rapporten som en färdig plan.
        let mut agy = spec("make a plan");
        agy.provider = Provider::Antigravity;
        agy.mode = RunMode::Plan;
        agy.workdir = missing.clone();
        let plan_leader = agy.session_id;
        d.log.lock().unwrap().record_start(&agy).unwrap();
        let project = Project::new(&missing, Target::Local);
        store.upsert_project(&project).unwrap();
        let mut session = Session::new(&project, Provider::Antigravity);
        session.id = plan_leader;
        session.mode = RunMode::Plan;
        store.upsert_session(&session).unwrap();
        let plan_task = add_task_with_report(&store, plan_leader, RunStatus::Done, &missing);

        d.emit(plan_leader, Provider::Antigravity, |seq| ServerMsg::Event {
            at: t0,
            session_id: plan_leader,
            seq,
            event: AgentEvent::User {
                sender: None,
                during_work: false,
                text: "plan it".into(),
            },
        });
        d.emit(plan_leader, Provider::Antigravity, |seq| ServerMsg::Event {
            at: t0 + 5,
            session_id: plan_leader,
            seq,
            event: AgentEvent::TextDelta {
                text: "1. Do X\n2. Do Y".into(),
            },
        });
        d.emit(plan_leader, Provider::Antigravity, |seq| ServerMsg::Done {
            at: t0 + 10,
            session_id: plan_leader,
            seq,
            status: RunStatus::Done,
        });
        assert_eq!(
            d.log.lock().unwrap().unanswered_since(plan_leader),
            Some(t0 + 10)
        );
        d.poll_task_reports_at(t0 + 10 + 60);
        assert_eq!(d.report_attempts(&[plan_task.id]), 0);

        // Byte till Manual (t.ex. Carry out plan) släpper planen direkt.
        d.log
            .lock()
            .unwrap()
            .set_mode(plan_leader, RunMode::Manual)
            .unwrap();
        assert_eq!(d.log.lock().unwrap().unanswered_since(plan_leader), None);
        d.poll_task_reports_at(t0 + 10 + 60);
        assert_eq!(d.report_attempts(&[plan_task.id]), 1);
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

/// "Continue when usage resets" utan att någon CLI startas, så att det körs överallt.
mod continue_setting {
    use super::*;
    use sc_core::protocol::{ChatSettings, SessionInfo};
    use sc_store::{QuotaStop, Store};

    fn info(d: &Daemon, id: Uuid) -> SessionInfo {
        let ServerMsg::Sessions { sessions, .. } = d.sessions_msg() else {
            panic!("no sessions")
        };
        sessions.into_iter().find(|s| s.session_id == id).unwrap()
    }

    fn choose(d: &Daemon, id: Uuid, on: bool) {
        let settings = ChatSettings {
            continue_on_reset: Some(on),
            ..Default::default()
        };
        d.set_settings(id, settings).unwrap();
    }

    #[test]
    fn off_by_default_and_set_settings_schedules_and_cancels_a_stopped_chat() {
        let dir = tmp("continue-setting");
        let d = Daemon::new(&dir, None).unwrap();
        let run = spec("hej");
        let id = run.session_id;
        d.log.lock().unwrap().record_start(&run).unwrap();
        assert_eq!(info(&d, id).continue_on_reset, Some(false));
        assert_eq!(info(&d, id).wakeup_at, None);

        let store = Store::open(&d.db_path).unwrap();
        let reset = sc_core::now() + 3600;
        store
            .set_quota_stop(
                id,
                &QuotaStop {
                    provider: Provider::Claude,
                    model: None,
                    reset_at: Some(reset),
                },
            )
            .unwrap();
        choose(&d, id, true);
        assert_eq!(info(&d, id).continue_on_reset, Some(true));
        assert_eq!(info(&d, id).wakeup_at, Some(reset + 60));
        assert_eq!(store.wakeup(id).unwrap().unwrap().source, "quota");
        assert!(store.continue_default());

        // Både valet och väckningen finns kvar efter en omstart av tjänsten.
        drop(d);
        let d = Daemon::new(&dir, None).unwrap();
        assert_eq!(info(&d, id).continue_on_reset, Some(true));
        assert_eq!(info(&d, id).wakeup_at, Some(reset + 60));

        choose(&d, id, false);
        assert_eq!(info(&d, id).continue_on_reset, Some(false));
        assert_eq!(info(&d, id).wakeup_at, None);
        assert!(!store.continue_default());

        // En väckning som agenten själv lagt rörs inte.
        store
            .set_wakeup(id, reset + 600, "handover", "agent", sc_core::now())
            .unwrap();
        choose(&d, id, true);
        choose(&d, id, false);
        assert_eq!(info(&d, id).wakeup_at, Some(reset + 600));
    }
}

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
                continue_on_reset: None,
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
                    event: AgentEvent::User { text, during_work: false, .. },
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
            attachments: Vec::new(),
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

    /// En körning i en chat där "Continue when usage resets" är på.
    fn continuing(prompt: &str) -> RunSpec {
        RunSpec {
            continue_on_reset: Some(true),
            ..spec(prompt)
        }
    }

    #[test]
    fn continue_off_only_says_how_and_new_runs_inherit_the_last_choice() {
        fake_agents();
        let d = Daemon::new(&tmp("quota-off"), None).unwrap();
        let reset = sc_core::now() + 3600;
        set_probe(
            &d,
            vec![LimitWindow {
                name: "5 hours".into(),
                used_percent: 100.0,
                resets_at: Some(reset),
            }],
        );
        let run = spec("QUOTA");
        let id = run.session_id;
        d.start(run).unwrap();
        let said = |d: &Daemon, id, needle: &str| {
            events(d, id).iter().any(|m| {
                matches!(
                    m,
                    ServerMsg::Event { event: AgentEvent::Text { text }, .. }
                        if text.contains(needle)
                )
            })
        };
        wait_for(|| {
            d.running().is_empty() && said(&d, id, "Turn on \"Continue when usage resets\"")
        });
        let store = Store::open(&d.db_path).unwrap();
        assert!(store.wakeup(id).unwrap().is_none());

        // Slås det på medan chatten står stoppad schemaläggs den direkt.
        d.set_settings(
            id,
            sc_core::protocol::ChatSettings {
                continue_on_reset: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(store.wakeup(id).unwrap().unwrap().wake_at, reset + 60);
        assert!(said(&d, id, "Will continue automatically at "));

        // En ny chat utan eget val ärver det senaste.
        let next = spec("hej");
        let next_id = next.session_id;
        d.start(next).unwrap();
        wait_for(|| d.running().is_empty());
        let template = d.log.lock().unwrap().template(next_id).unwrap().unwrap();
        assert_eq!(template.continue_on_reset, Some(true));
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

        let run = continuing("QUOTA");
        let id = run.session_id;
        d.start(run).unwrap();
        // Köa ett meddelande som ska levereras EFTER den automatiska återupptagningen.
        d.change(ClientMsg::QueueAdd {
            session_id: id,
            text: "queued follow-up".into(),
            source: sc_core::queue::Source::User,
            id: None,
            attachments: Vec::new(),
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
        let run = continuing("QUOTA");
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

        // Fall 2: Ingen återställningstid känd -> schemalägg inget än, läs av kvoten igen senare.
        let dir2 = tmp("quota-noreset");
        let d2 = Daemon::new(&dir2, None).unwrap();
        set_failing_probe(&d2);
        let run2 = continuing("QUOTA");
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
                        } if text.contains("Checking usage again")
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
        let run3 = continuing("QUOTA");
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
                        } if text.contains("Checking usage again")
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
        let run = continuing("QUOTA");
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

        let run = continuing("QUOTA");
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

        let run = continuing("QUOTA");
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

        let run = continuing("QUOTA");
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
                        } if text.starts_with("Continuing") || text.starts_with("Will not continue")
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
                } if text == "Continuing automatically now."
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

        let run = continuing("QUOTA_SLOW");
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
            attachments: Vec::new(),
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
                    event:
                        AgentEvent::User {
                            during_work, text, ..
                        },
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

mod chat_link_tests {
    use super::*;
    use sc_core::chat_link::{BridgeOp, BridgeRequest, BridgeResponse};
    use std::io::{BufRead, BufReader, Write};
    use std::time::Duration;

    fn serve_daemon(daemon: Arc<Daemon>) -> String {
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

    fn start_daemon_with_handle() -> (Arc<Daemon>, String) {
        let daemon = Daemon::new(&tmp("chatlink"), None).unwrap();
        let addr = serve_daemon(daemon.clone());
        (daemon, addr)
    }

    fn bridge_call(addr: &str, req: &BridgeRequest) -> BridgeResponse {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut line = serde_json::to_string(req).unwrap();
        line.push('\n');
        stream.write_all(line.as_bytes()).unwrap();
        stream.flush().unwrap();
        let mut resp = String::new();
        BufReader::new(stream).read_line(&mut resp).unwrap();
        serde_json::from_str(&resp).unwrap()
    }

    struct NoopParser;
    impl sc_core::EventParser for NoopParser {
        fn parse_line(&mut self, _line: &str) -> Vec<AgentEvent> {
            Vec::new()
        }
    }

    fn dummy_run(yolo: bool) -> Run {
        #[cfg(windows)]
        let cmd = {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", "exit 0"]);
            c
        };
        #[cfg(unix)]
        let cmd = {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", "exit 0"]);
            c
        };
        let handle = sc_adapters::process::spawn(cmd, Box::new(NoopParser), |_| {}).unwrap();
        Run {
            handle,
            provider: Provider::Claude,
            yolo,
            restart: None,
            mode: RunMode::Manual,
            compact: false,
            auto_resume: false,
            bridge_token: None,
            restrict_approvals: false,
        }
    }

    fn seed_vm_session(daemon: &Daemon, title: &str, yolo: bool, archived: bool) -> Uuid {
        let mut run = spec(title);
        run.yolo = yolo;
        let id = run.session_id;
        {
            let log = daemon.log.lock().unwrap();
            log.record_start(&run).unwrap();
            if archived {
                log.set_archived(id, true).unwrap();
            }
        }
        daemon.emit(id, Provider::Claude, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: id,
            seq,
            event: AgentEvent::User {
                sender: None,
                during_work: false,
                text: format!("Question for {title}"),
            },
        });
        daemon.emit(id, Provider::Claude, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: id,
            seq,
            event: AgentEvent::Text {
                text: format!("Answer from {title}"),
            },
        });
        daemon.emit(id, Provider::Claude, |seq| ServerMsg::Done {
            at: sc_core::now(),
            session_id: id,
            seq,
            status: RunStatus::Done,
        });
        id
    }

    fn sample_computer_session(title: &str, yolo: bool, archived: bool) -> SessionInfo {
        SessionInfo {
            created_by: None,
            continue_on_reset: None,
            wakeup_at: None,
            account: None,
            needs_approval: false,
            session_id: Uuid::new_v4(),
            workdir: "/Users/dev/my-app".into(),
            provider: Provider::Codex,
            model: Some("gpt-5".into()),
            title: title.into(),
            updated_at: sc_core::now(),
            running: false,
            last_seq: 3,
            conversation_id: Some("conv-1".into()),
            yolo,
            archived,
            archived_at: archived.then_some(100),
            mode: RunMode::Manual,
            effort: None,
            workflow: None,
            used_model: None,
            used_effort: None,
            helper_total: 0,
            helper_running: 0,
            helper_active: 0,
        }
    }

    #[test]
    fn bridge_auth_rejects_missing_wrong_and_revoked_tokens() {
        let daemon = Daemon::new(&tmp("bridge-auth"), None).unwrap();
        let addr = daemon.bridge_addr().to_string();
        let caller = Uuid::new_v4();

        // Missing/empty token rejected.
        let resp = bridge_call(
            &addr,
            &BridgeRequest {
                token: String::new(),
                op: BridgeOp::ListChats {
                    include_archived: false,
                },
            },
        );
        assert!(!resp.ok);
        assert!(resp.text.contains("Unauthorized"));

        // Wrong token rejected.
        let resp = bridge_call(
            &addr,
            &BridgeRequest {
                token: "not-a-real-token".into(),
                op: BridgeOp::ListChats {
                    include_archived: false,
                },
            },
        );
        assert!(!resp.ok);
        assert!(resp.text.contains("Unauthorized"));

        // Valid token succeeds.
        let token = daemon.chat_link.mint_token(caller, false);
        assert_eq!(token.len(), 64);
        let resp = bridge_call(
            &addr,
            &BridgeRequest {
                token: token.clone(),
                op: BridgeOp::ListChats {
                    include_archived: false,
                },
            },
        );
        assert!(resp.ok, "unexpected error: {}", resp.text);
        assert!(resp.text.contains(&caller.to_string()));

        // Revoked token rejected.
        daemon.chat_link.revoke_token(&token);
        let resp = bridge_call(
            &addr,
            &BridgeRequest {
                token,
                op: BridgeOp::ListChats {
                    include_archived: false,
                },
            },
        );
        assert!(!resp.ok);
        assert!(resp.text.contains("Unauthorized"));
    }

    #[test]
    fn token_is_revoked_when_spawn_turn_fails() {
        let daemon = Daemon::new(&tmp("token-fail"), Some(PathBuf::from("fake-mcp"))).unwrap();
        let mut run = spec("hi");
        run.delegation = true;
        run.workdir = "/nonexistent-dir-for-chat-link-test".into();
        let err = daemon.start(run).unwrap_err();
        assert!(err.contains("does not exist"));
        assert_eq!(daemon.chat_link.active_token_count(), 0);
    }

    #[test]
    fn list_chats_includes_vm_and_online_computer_sessions_with_access_markers() {
        let (daemon, ws_addr) = start_daemon_with_handle();
        let bridge_addr = daemon.bridge_addr().to_string();

        let caller_id = seed_vm_session(&daemon, "Caller Chat", false, false);
        let vm_normal = seed_vm_session(&daemon, "VM Normal", false, false);
        let vm_yolo = seed_vm_session(&daemon, "VM Yolo", true, false);
        let vm_archived = seed_vm_session(&daemon, "VM Archived", false, true);

        let computer_id = Uuid::new_v4();
        let comp_normal = sample_computer_session("Desktop Normal", false, false);
        let comp_yolo = sample_computer_session("Desktop Yolo", true, false);
        let comp_archived = sample_computer_session("Desktop Archived", false, true);

        let mut desktop = connect(&ws_addr, "hemlig").unwrap();
        let mut watcher = connect(&ws_addr, "hemlig").unwrap();
        send(&mut watcher, &ClientMsg::ListComputers);
        let _ = recv(&mut watcher);

        send(
            &mut desktop,
            &ClientMsg::RegisterComputer {
                computer_id,
                name: "Studio".into(),
                capabilities: Default::default(),
            },
        );
        let _ = recv(&mut watcher);

        send(
            &mut desktop,
            &ClientMsg::ComputerSessions {
                sessions: vec![
                    comp_normal.clone(),
                    comp_yolo.clone(),
                    comp_archived.clone(),
                ],
            },
        );
        let _ = recv(&mut watcher);

        // Non-full-access caller: sees VM + online computer sessions, full-access ones blocked, archived excluded.
        let tok_normal = daemon.chat_link.mint_token(caller_id, false);
        let resp = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_normal.clone(),
                op: BridgeOp::ListChats {
                    include_archived: false,
                },
            },
        );
        assert!(resp.ok, "list_chats failed: {}", resp.text);
        assert!(resp.text.contains(&caller_id.to_string()));
        assert!(resp.text.contains("access: (this chat)"));
        assert!(resp.text.contains(&vm_normal.to_string()));
        assert!(resp.text.contains("location: vm"));
        assert!(resp.text.contains(&vm_yolo.to_string()));
        assert!(resp.text.contains("location: computer:Studio"));
        assert!(resp.text.contains(&comp_normal.session_id.to_string()));
        assert!(resp.text.contains(&comp_yolo.session_id.to_string()));
        assert!(resp.text.contains("full_access: true"));
        assert!(resp.text.contains("access: blocked (requires Full access)"));
        assert!(!resp.text.contains(&vm_archived.to_string()));
        assert!(!resp.text.contains(&comp_archived.session_id.to_string()));

        // include_archived: true reveals both VM and computer archived chats.
        let resp_arch = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_normal,
                op: BridgeOp::ListChats {
                    include_archived: true,
                },
            },
        );
        assert!(resp_arch.ok);
        assert!(resp_arch.text.contains(&vm_archived.to_string()));
        assert!(
            resp_arch
                .text
                .contains(&comp_archived.session_id.to_string())
        );

        // Full-access caller: nothing is blocked.
        let tok_full = daemon.chat_link.mint_token(caller_id, true);
        let resp_full = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_full,
                op: BridgeOp::ListChats {
                    include_archived: false,
                },
            },
        );
        assert!(resp_full.ok);
        assert!(!resp_full.text.contains("blocked (requires Full access)"));
    }

    #[test]
    fn full_access_self_and_archived_enforced_via_bridge_and_websocket() {
        let (daemon, ws_addr) = start_daemon_with_handle();
        let bridge_addr = daemon.bridge_addr().to_string();

        let caller_id = seed_vm_session(&daemon, "Caller", false, false);
        let vm_yolo_db = seed_vm_session(&daemon, "DB Yolo", true, false);
        let vm_run_yolo_only = seed_vm_session(&daemon, "Run Yolo Only", false, false);
        let vm_db_yolo_run_false = seed_vm_session(&daemon, "DB Yolo Run False", true, false);
        let vm_normal = seed_vm_session(&daemon, "Normal Target", false, false);
        let vm_archived = seed_vm_session(&daemon, "Archived Target", false, true);

        // Inject active runs to test both mismatches:
        // 1. db.yolo == false, Run.yolo == true
        // 2. db.yolo == true, Run.yolo == false
        {
            let mut runs = daemon.runs.lock().unwrap();
            runs.insert(vm_run_yolo_only, dummy_run(true));
            runs.insert(vm_db_yolo_run_false, dummy_run(false));
        }

        let tok_no_yolo = daemon.chat_link.mint_token(caller_id, false);
        let tok_yolo = daemon.chat_link.mint_token(caller_id, true);

        // 1. Loopback bridge: non-full-access caller DENIED for all 3 full-access targets (send & read).
        for target in [vm_yolo_db, vm_run_yolo_only, vm_db_yolo_run_false] {
            let send_resp = bridge_call(
                &bridge_addr,
                &BridgeRequest {
                    token: tok_no_yolo.clone(),
                    op: BridgeOp::SendToChat {
                        target_session_id: target,
                        message: "hello".into(),
                        wait_seconds: 0,
                    },
                },
            );
            assert!(!send_resp.ok, "expected send denied for {target}");
            assert!(
                send_resp.text.contains("Access denied"),
                "got: {}",
                send_resp.text
            );

            let read_resp = bridge_call(
                &bridge_addr,
                &BridgeRequest {
                    token: tok_no_yolo.clone(),
                    op: BridgeOp::ReadChat {
                        target_session_id: target,
                        limit: 5,
                        wait_seconds: 0,
                    },
                },
            );
            assert!(!read_resp.ok, "expected read denied for {target}");
            assert!(
                read_resp.text.contains("Access denied"),
                "got: {}",
                read_resp.text
            );
        }

        // Full-access caller CAN read full-access targets.
        let read_ok = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_yolo.clone(),
                op: BridgeOp::ReadChat {
                    target_session_id: vm_run_yolo_only,
                    limit: 5,
                    wait_seconds: 0,
                },
            },
        );
        assert!(read_ok.ok, "expected read allowed: {}", read_ok.text);
        assert!(read_ok.text.contains("full_access: true"));
        assert!(read_ok.text.contains("Answer from Run Yolo Only"));

        // Non-full-access caller CAN read non-full-access target.
        let read_normal = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_no_yolo.clone(),
                op: BridgeOp::ReadChat {
                    target_session_id: vm_normal,
                    limit: 5,
                    wait_seconds: 0,
                },
            },
        );
        assert!(read_normal.ok, "got: {}", read_normal.text);
        assert!(read_normal.text.contains("Answer from Normal Target"));

        // Self-messaging DENIED (send & read).
        let self_send = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_yolo.clone(),
                op: BridgeOp::SendToChat {
                    target_session_id: caller_id,
                    message: "echo".into(),
                    wait_seconds: 0,
                },
            },
        );
        assert!(!self_send.ok);
        assert!(self_send.text.contains("cannot talk to itself"));

        let self_read = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_yolo.clone(),
                op: BridgeOp::ReadChat {
                    target_session_id: caller_id,
                    limit: 5,
                    wait_seconds: 0,
                },
            },
        );
        assert!(!self_read.ok);
        assert!(self_read.text.contains("cannot talk to itself"));

        // Archived target send DENIED, read ALLOWED.
        let arch_send = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_yolo.clone(),
                op: BridgeOp::SendToChat {
                    target_session_id: vm_archived,
                    message: "wake up".into(),
                    wait_seconds: 0,
                },
            },
        );
        assert!(!arch_send.ok);
        assert_eq!(arch_send.text, "Target chat is archived.");

        let arch_read = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_no_yolo,
                op: BridgeOp::ReadChat {
                    target_session_id: vm_archived,
                    limit: 5,
                    wait_seconds: 0,
                },
            },
        );
        assert!(arch_read.ok);
        assert!(arch_read.text.contains("Answer from Archived Target"));

        // 2. WebSocket ClientMsg::ChatSend / ChatRead enforcement (Desktop -> VM).
        let mut ws = connect(&ws_addr, "hemlig").unwrap();
        let desktop_caller = Uuid::new_v4();

        for target in [vm_yolo_db, vm_run_yolo_only, vm_db_yolo_run_false] {
            let req_id = Uuid::new_v4();
            send(
                &mut ws,
                &ClientMsg::ChatSend {
                    request_id: req_id,
                    caller_session_id: desktop_caller,
                    caller_title: "Desktop".into(),
                    caller_location: "Local".into(),
                    caller_agent: None,
                    caller_full_access: false,
                    target_session_id: target,
                    message: "hi".into(),
                    wait_seconds: 0,
                },
            );
            match recv(&mut ws) {
                ServerMsg::ChatReply {
                    request_id,
                    ok,
                    text,
                } => {
                    assert_eq!(request_id, req_id);
                    assert!(!ok);
                    assert!(text.contains("Access denied"), "got: {text}");
                }
                other => panic!("expected ChatReply, got {other:?}"),
            }

            let req_id = Uuid::new_v4();
            send(
                &mut ws,
                &ClientMsg::ChatRead {
                    request_id: req_id,
                    caller_session_id: desktop_caller,
                    caller_full_access: false,
                    target_session_id: target,
                    limit: 5,
                    wait_seconds: 0,
                },
            );
            match recv(&mut ws) {
                ServerMsg::ChatReply {
                    request_id,
                    ok,
                    text,
                } => {
                    assert_eq!(request_id, req_id);
                    assert!(!ok);
                    assert!(text.contains("Access denied"), "got: {text}");
                }
                other => panic!("expected ChatReply, got {other:?}"),
            }
        }

        // Self-messaging over WebSocket denied.
        let req_id = Uuid::new_v4();
        send(
            &mut ws,
            &ClientMsg::ChatSend {
                request_id: req_id,
                caller_session_id: vm_normal,
                caller_title: "Self".into(),
                caller_location: "Local".into(),
                caller_agent: None,
                caller_full_access: true,
                target_session_id: vm_normal,
                message: "hi".into(),
                wait_seconds: 0,
            },
        );
        match recv(&mut ws) {
            ServerMsg::ChatReply {
                request_id,
                ok,
                text,
            } => {
                assert_eq!(request_id, req_id);
                assert!(!ok);
                assert!(text.contains("cannot talk to itself"));
            }
            other => panic!("expected ChatReply, got {other:?}"),
        }

        // Archived send over WebSocket denied.
        let req_id = Uuid::new_v4();
        send(
            &mut ws,
            &ClientMsg::ChatSend {
                request_id: req_id,
                caller_session_id: desktop_caller,
                caller_title: "Desktop".into(),
                caller_location: "Local".into(),
                caller_agent: None,
                caller_full_access: true,
                target_session_id: vm_archived,
                message: "hi".into(),
                wait_seconds: 0,
            },
        );
        match recv(&mut ws) {
            ServerMsg::ChatReply {
                request_id,
                ok,
                text,
            } => {
                assert_eq!(request_id, req_id);
                assert!(!ok);
                assert_eq!(text, "Target chat is archived.");
            }
            other => panic!("expected ChatReply, got {other:?}"),
        }

        // Allowed ChatRead over WebSocket succeeds.
        let req_id = Uuid::new_v4();
        send(
            &mut ws,
            &ClientMsg::ChatRead {
                request_id: req_id,
                caller_session_id: desktop_caller,
                caller_full_access: false,
                target_session_id: vm_normal,
                limit: 5,
                wait_seconds: 0,
            },
        );
        match recv(&mut ws) {
            ServerMsg::ChatReply {
                request_id,
                ok,
                text,
            } => {
                assert_eq!(request_id, req_id);
                assert!(ok, "expected ok, got: {text}");
                assert!(text.contains("Answer from Normal Target"));
            }
            other => panic!("expected ChatReply, got {other:?}"),
        }

        // Clean up dummy runs before dropping daemon.
        daemon.runs.lock().unwrap().clear();
    }

    #[test]
    fn vm_to_desktop_relay_enforces_access_anti_spoofing_and_disconnect() {
        let (daemon, ws_addr) = start_daemon_with_handle();
        let bridge_addr = daemon.bridge_addr().to_string();

        let vm_caller = seed_vm_session(&daemon, "VM Leader", false, false);
        let computer_a = Uuid::new_v4();
        let computer_b = Uuid::new_v4();
        let comp_yolo = sample_computer_session("Desktop Root", true, false);
        let comp_archived = sample_computer_session("Desktop Old", false, true);

        let mut desktop_a = connect(&ws_addr, "hemlig").unwrap();
        let mut desktop_b = connect(&ws_addr, "hemlig").unwrap();
        let mut rogue_peer = connect(&ws_addr, "hemlig").unwrap();
        let mut watcher = connect(&ws_addr, "hemlig").unwrap();
        send(&mut watcher, &ClientMsg::ListComputers);
        let _ = recv(&mut watcher);

        send(
            &mut desktop_a,
            &ClientMsg::RegisterComputer {
                computer_id: computer_a,
                name: "DesktopA".into(),
                capabilities: sc_core::protocol::ComputerCapabilities {
                    allow_chat_link: true,
                    ..Default::default()
                },
            },
        );
        let _ = recv(&mut watcher);
        send(
            &mut desktop_a,
            &ClientMsg::ComputerSessions {
                sessions: vec![comp_yolo.clone(), comp_archived.clone()],
            },
        );
        let _ = recv(&mut watcher);

        send(
            &mut desktop_b,
            &ClientMsg::RegisterComputer {
                computer_id: computer_b,
                name: "DesktopB".into(),
                capabilities: sc_core::protocol::ComputerCapabilities {
                    allow_chat_link: true,
                    ..Default::default()
                },
            },
        );
        let _ = recv(&mut watcher);

        // 1. Non-full-access VM caller -> Full-access computer chat: DENIED before forwarding!
        let tok_no_yolo = daemon.chat_link.mint_token(vm_caller, false);
        let denied_send = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_no_yolo.clone(),
                op: BridgeOp::SendToChat {
                    target_session_id: comp_yolo.session_id,
                    message: "should not forward".into(),
                    wait_seconds: 5,
                },
            },
        );
        assert!(!denied_send.ok);
        assert!(denied_send.text.contains("Access denied"));

        let denied_read = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_no_yolo,
                op: BridgeOp::ReadChat {
                    target_session_id: comp_yolo.session_id,
                    limit: 5,
                    wait_seconds: 0,
                },
            },
        );
        assert!(!denied_read.ok);
        assert!(denied_read.text.contains("Access denied"));

        // Archived computer chat send denied before forwarding!
        let tok_full = daemon.chat_link.mint_token(vm_caller, true);
        let denied_arch = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: tok_full.clone(),
                op: BridgeOp::SendToChat {
                    target_session_id: comp_archived.session_id,
                    message: "archived".into(),
                    wait_seconds: 5,
                },
            },
        );
        assert!(!denied_arch.ok);
        assert_eq!(denied_arch.text, "Target chat is archived.");

        // 2. Full-access VM caller -> Full-access computer chat: forwarded, spoofed replies ignored, real reply delivered!
        let addr_clone = bridge_addr.clone();
        let tok_clone = tok_full.clone();
        let target_id = comp_yolo.session_id;
        let send_thread = std::thread::spawn(move || {
            bridge_call(
                &addr_clone,
                &BridgeRequest {
                    token: tok_clone,
                    op: BridgeOp::SendToChat {
                        target_session_id: target_id,
                        message: "run checks".into(),
                        wait_seconds: 10,
                    },
                },
            )
        });

        // Desktop A receives ComputerChatSend (proving the earlier denied requests were NOT forwarded!).
        let req_id = match recv(&mut desktop_a) {
            ServerMsg::ComputerChatSend {
                request_id,
                caller_session_id,
                caller_title,
                caller_location,
                caller_agent: _,
                caller_full_access,
                session_id,
                message,
                wait_seconds,
            } => {
                assert_eq!(caller_session_id, vm_caller);
                assert_eq!(caller_title, "VM Leader");
                assert_eq!(caller_location, "vm");
                assert!(caller_full_access);
                assert_eq!(session_id, comp_yolo.session_id);
                assert_eq!(message, "run checks");
                assert_eq!(wait_seconds, 10);
                request_id
            }
            other => panic!("expected ComputerChatSend, got {other:?}"),
        };

        // Spoofed ComputerChatReply from unregistered rogue peer -> MUST BE IGNORED.
        send(
            &mut rogue_peer,
            &ClientMsg::ComputerChatReply {
                request_id: req_id,
                ok: true,
                text: "SPOOFED FROM ROGUE".into(),
            },
        );
        // Spoofed ComputerChatReply from another registered computer B -> MUST BE IGNORED.
        send(
            &mut desktop_b,
            &ClientMsg::ComputerChatReply {
                request_id: req_id,
                ok: true,
                text: "SPOOFED FROM COMPUTER B".into(),
            },
        );
        // Sync both spoofers via a List roundtrip so their frames are definitely processed.
        for peer in [&mut rogue_peer, &mut desktop_b] {
            send(peer, &ClientMsg::List);
            assert!(matches!(recv(peer), ServerMsg::Running { .. }));
        }

        // Real ComputerChatReply from Desktop A succeeds!
        send(
            &mut desktop_a,
            &ClientMsg::ComputerChatReply {
                request_id: req_id,
                ok: true,
                text: "Checks passed on DesktopA".into(),
            },
        );

        let resp = send_thread.join().unwrap();
        assert!(resp.ok, "unexpected error: {}", resp.text);
        assert_eq!(resp.text, "Checks passed on DesktopA");

        // 3. ComputerChatRead forwarded and delivered.
        let addr_clone = bridge_addr.clone();
        let tok_clone = tok_full.clone();
        let read_thread = std::thread::spawn(move || {
            bridge_call(
                &addr_clone,
                &BridgeRequest {
                    token: tok_clone,
                    op: BridgeOp::ReadChat {
                        target_session_id: target_id,
                        limit: 7,
                        wait_seconds: 5,
                    },
                },
            )
        });
        let read_req_id = match recv(&mut desktop_a) {
            ServerMsg::ComputerChatRead {
                request_id,
                caller_session_id,
                caller_full_access,
                session_id,
                limit,
                wait_seconds,
            } => {
                assert_eq!(caller_session_id, vm_caller);
                assert!(caller_full_access);
                assert_eq!(session_id, comp_yolo.session_id);
                assert_eq!(limit, 7);
                assert_eq!(wait_seconds, 5);
                request_id
            }
            other => panic!("expected ComputerChatRead, got {other:?}"),
        };
        send(
            &mut desktop_a,
            &ClientMsg::ComputerChatReply {
                request_id: read_req_id,
                ok: true,
                text: "Transcript from DesktopA".into(),
            },
        );
        let read_resp = read_thread.join().unwrap();
        assert!(read_resp.ok);
        assert_eq!(read_resp.text, "Transcript from DesktopA");

        // 4. Computer disconnect fails pending request IMMEDIATELY with "Computer disconnected.".
        let addr_clone = bridge_addr.clone();
        let tok_clone = tok_full;
        let started = std::time::Instant::now();
        let disc_thread = std::thread::spawn(move || {
            bridge_call(
                &addr_clone,
                &BridgeRequest {
                    token: tok_clone,
                    op: BridgeOp::SendToChat {
                        target_session_id: target_id,
                        message: "will disconnect".into(),
                        wait_seconds: 40,
                    },
                },
            )
        });
        assert!(matches!(
            recv(&mut desktop_a),
            ServerMsg::ComputerChatSend { .. }
        ));
        drop(desktop_a);

        let disc_resp = disc_thread.join().unwrap();
        assert!(!disc_resp.ok);
        assert_eq!(disc_resp.text, "Computer disconnected.");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "disconnect should fail pending request immediately, took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn daemon_shutdown_stops_bridge_listener() {
        let daemon = Daemon::new(&tmp("bridge-shutdown"), None).unwrap();
        let addr = daemon.bridge_addr().to_string();
        assert!(TcpStream::connect(&addr).is_ok());
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(daemon.shutdown());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while TcpStream::connect(&addr).is_ok() {
            assert!(
                std::time::Instant::now() < deadline,
                "bridge listener still accepting after shutdown"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn waiter_registry_handles_queued_turn_approval_and_read_wait() {
        let daemon = Daemon::new(&tmp("waiter-reg"), None).unwrap();
        let bridge_addr = daemon.bridge_addr().to_string();

        let caller_id = seed_vm_session(&daemon, "Caller", false, false);
        let target_id = seed_vm_session(&daemon, "Worker", false, false);
        let token = daemon.chat_link.mint_token(caller_id, false);

        // Put target in running state so send_to_chat queues and waits for User + Done.
        daemon
            .runs
            .lock()
            .unwrap()
            .insert(target_id, dummy_run(false));

        let addr_c = bridge_addr.clone();
        let tok_c = token.clone();
        let send_thread = std::thread::spawn(move || {
            bridge_call(
                &addr_c,
                &BridgeRequest {
                    token: tok_c,
                    op: BridgeOp::SendToChat {
                        target_session_id: target_id,
                        message: "please summarize".into(),
                        wait_seconds: 10,
                    },
                },
            )
        });

        // Wait until the message appears in target's queue.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let queued_text = loop {
            let q = daemon.log.lock().unwrap().queue(target_id).unwrap();
            if let Some(first) = q.0.first() {
                break first.text.clone();
            }
            assert!(std::time::Instant::now() < deadline, "message not queued");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(queued_text.contains("please summarize"));

        // An earlier turn finishing must NOT resolve the queued waiter.
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Done {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            status: RunStatus::Done,
        });

        // Now simulate the queued turn starting, emitting text, and completing.
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            event: AgentEvent::User {
                sender: None,
                during_work: false,
                text: queued_text,
            },
        });
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            event: AgentEvent::Text {
                text: "Queued reply OK".into(),
            },
        });
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Done {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            status: RunStatus::Done,
        });

        let resp = send_thread.join().unwrap();
        assert!(resp.ok, "queued waiter failed: {}", resp.text);
        assert!(resp.text.contains("status: done"));
        assert!(resp.text.contains("reply:\nQueued reply OK"));

        // ApprovalRequested wakes waiter immediately with status: waiting_for_approval.
        let addr_c = bridge_addr.clone();
        let tok_c = token.clone();
        let approval_thread = std::thread::spawn(move || {
            bridge_call(
                &addr_c,
                &BridgeRequest {
                    token: tok_c,
                    op: BridgeOp::SendToChat {
                        target_session_id: target_id,
                        message: "needs approval".into(),
                        wait_seconds: 10,
                    },
                },
            )
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while daemon.log.lock().unwrap().queue(target_id).unwrap().0.len() < 2 {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            event: AgentEvent::ApprovalRequested {
                request: sc_core::ApprovalRequest {
                    id: "req-1".into(),
                    session_id: target_id,
                    tool: "Bash".into(),
                    summary: "echo hi".into(),
                    input_json: "{}".into(),
                    created_at: sc_core::now(),
                },
            },
        });
        let appr_resp = approval_thread.join().unwrap();
        assert!(appr_resp.ok, "approval wait failed: {}", appr_resp.text);
        assert!(appr_resp.text.contains("status: waiting_for_approval"));

        // read_chat with wait_seconds > 0 waits for Done and returns the latest transcript.
        let addr_c = bridge_addr.clone();
        let tok_c = token;
        let read_thread = std::thread::spawn(move || {
            bridge_call(
                &addr_c,
                &BridgeRequest {
                    token: tok_c,
                    op: BridgeOp::ReadChat {
                        target_session_id: target_id,
                        limit: 5,
                        wait_seconds: 10,
                    },
                },
            )
        });
        std::thread::sleep(Duration::from_millis(50));
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            event: AgentEvent::Text {
                text: "Fresh line before done".into(),
            },
        });
        daemon.runs.lock().unwrap().remove(&target_id);
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Done {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            status: RunStatus::Done,
        });
        let read_resp = read_thread.join().unwrap();
        assert!(read_resp.ok, "read_chat wait failed: {}", read_resp.text);
        assert!(read_resp.text.contains("status: idle"));
        assert!(read_resp.text.contains("Fresh line before done"));
    }

    #[cfg(unix)]
    #[test]
    fn vm_to_vm_chat_send_idle_and_queued_and_remote_ws_e2e() {
        fake_agents();
        let (daemon, ws_addr) = start_daemon_with_handle();
        let bridge_addr = daemon.bridge_addr().to_string();

        // Start & finish a target VM chat so it has a saved template and conversation_id.
        let target_run = spec("initial hello");
        let target_id = target_run.session_id;
        let caller_id = seed_vm_session(&daemon, "Coordinator", false, false);
        daemon.start(target_run).unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !daemon.running().is_empty() {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }

        let token = daemon.chat_link.mint_token(caller_id, false);

        // 1. Send to IDLE VM chat via loopback bridge and wait for reply.
        let resp = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: token.clone(),
                op: BridgeOp::SendToChat {
                    target_session_id: target_id,
                    message: "FOLLOW please report status".into(),
                    wait_seconds: 15,
                },
            },
        );
        assert!(resp.ok, "idle send failed: {}", resp.text);
        assert!(resp.text.contains(&format!("chat_id: {target_id}")));
        assert!(resp.text.contains("status: done"));
        assert!(resp.text.contains("reply:\nhej från VM"));

        // 2. Send to RUNNING VM chat (queued behind WAIT turn) and wait for reply.
        let mut slow = spec("WAIT");
        slow.session_id = target_id;
        daemon.start(slow).unwrap();
        assert!(daemon.running().contains(&target_id));

        let queued_resp = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: token.clone(),
                op: BridgeOp::SendToChat {
                    target_session_id: target_id,
                    message: "FOLLOW after wait".into(),
                    wait_seconds: 15,
                },
            },
        );
        assert!(queued_resp.ok, "queued send failed: {}", queued_resp.text);
        assert!(queued_resp.text.contains("status: done"));
        assert!(queued_resp.text.contains("reply:\nhej från VM"));

        // 3. Desktop -> VM via WebSocket ClientMsg::ChatSend and ChatRead.
        let mut ws = connect(&ws_addr, "hemlig").unwrap();
        let req_id = Uuid::new_v4();
        send(
            &mut ws,
            &ClientMsg::ChatSend {
                request_id: req_id,
                caller_session_id: Uuid::new_v4(),
                caller_title: "Local Desktop".into(),
                caller_location: "Local".into(),
                caller_agent: None,
                caller_full_access: false,
                target_session_id: target_id,
                message: "FOLLOW from desktop".into(),
                wait_seconds: 15,
            },
        );
        match recv(&mut ws) {
            ServerMsg::ChatReply {
                request_id,
                ok,
                text,
            } => {
                assert_eq!(request_id, req_id);
                assert!(ok, "remote ChatSend failed: {text}");
                assert!(text.contains("status: done"));
                assert!(text.contains("reply:\nhej från VM"));
            }
            other => panic!("expected ChatReply, got {other:?}"),
        }

        let read_req = Uuid::new_v4();
        send(
            &mut ws,
            &ClientMsg::ChatRead {
                request_id: read_req,
                caller_session_id: Uuid::new_v4(),
                caller_full_access: false,
                target_session_id: target_id,
                limit: 10,
                wait_seconds: 0,
            },
        );
        match recv(&mut ws) {
            ServerMsg::ChatReply {
                request_id,
                ok,
                text,
            } => {
                assert_eq!(request_id, read_req);
                assert!(ok, "remote ChatRead failed: {text}");
                assert!(text.contains("FOLLOW from desktop"));
                assert!(text.contains("hej från VM"));
            }
            other => panic!("expected ChatReply, got {other:?}"),
        }
    }

    #[test]
    fn queued_no_full_access_message_blocked_on_advance_and_send_now_when_target_enables_yolo() {
        let daemon = Daemon::new(&tmp("queue-yolo-block"), None).unwrap();
        let bridge_addr = daemon.bridge_addr().to_string();

        let caller_id = seed_vm_session(&daemon, "Restricted Caller", false, false);
        let target_id = seed_vm_session(&daemon, "Target Worker", false, false);
        let tok_no_yolo = daemon.chat_link.mint_token(caller_id, false);

        // 1. Target is running without Full access -> non-Full-access caller queues a message.
        daemon
            .runs
            .lock()
            .unwrap()
            .insert(target_id, dummy_run(false));

        let addr_c = bridge_addr.clone();
        let tok_c = tok_no_yolo.clone();
        let send_thread = std::thread::spawn(move || {
            bridge_call(
                &addr_c,
                &BridgeRequest {
                    token: tok_c,
                    op: BridgeOp::SendToChat {
                        target_session_id: target_id,
                        message: "run something".into(),
                        wait_seconds: 30,
                    },
                },
            )
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let queued = loop {
            let q = daemon.log.lock().unwrap().queue(target_id).unwrap();
            if let Some(first) = q.0.first() {
                break first.clone();
            }
            assert!(std::time::Instant::now() < deadline, "message not queued");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(
            queued.no_full_access,
            "queued message from non-full-access caller must have no_full_access = true"
        );

        // Target now enables Full access (`yolo = true`) in DB/template and finishes its turn.
        let mut yolo_spec = spec("enabled yolo");
        yolo_spec.session_id = target_id;
        yolo_spec.yolo = true;
        daemon.log.lock().unwrap().record_start(&yolo_spec).unwrap();
        {
            let mut runs = daemon.runs.lock().unwrap();
            runs.remove(&target_id);
            daemon.advance(&mut runs, target_id, false).unwrap();
            assert!(
                !runs.contains_key(&target_id),
                "advance() must NOT start a no_full_access item on a Full-access chat"
            );
        }
        assert!(
            daemon
                .log
                .lock()
                .unwrap()
                .queue(target_id)
                .unwrap()
                .is_empty(),
            "no_full_access item should be removed from queue when target has Full access"
        );

        let resp = send_thread.join().unwrap();
        assert!(!resp.ok);
        assert_eq!(
            resp.text,
            "Access denied: target chat enabled Full access while the message was queued. Turn on Full access for this chat first."
        );

        // 2. QueueSendNow while idle on a Full-access target MUST refuse a no_full_access item.
        let qid_idle = {
            let runs = daemon.runs.lock().unwrap();
            daemon
                .enqueue_chat_locked(
                    &runs,
                    target_id,
                    "blocked idle force".into(),
                    true,
                    other_chat(),
                )
                .unwrap()
        };
        let (_guard, waiter_rx) = daemon.chat_link.register_waiter(target_id);
        daemon
            .change(ClientMsg::QueueSendNow {
                session_id: target_id,
                id: qid_idle,
            })
            .unwrap();
        assert!(
            daemon.running().is_empty(),
            "QueueSendNow must not start a no_full_access item when target has Full access"
        );
        assert!(
            daemon
                .log
                .lock()
                .unwrap()
                .queue(target_id)
                .unwrap()
                .is_empty(),
            "refused no_full_access item should be removed"
        );
        assert!(matches!(
            waiter_rx.recv_timeout(Duration::from_secs(1)),
            Ok(chat_link::WaitSignal::AccessDenied)
        ));

        // 3. QueueSendNow while running on a Full-access target MUST refuse to inject/restart.
        daemon
            .runs
            .lock()
            .unwrap()
            .insert(target_id, dummy_run(true));
        let qid_running = {
            let runs = daemon.runs.lock().unwrap();
            daemon
                .enqueue_chat_locked(
                    &runs,
                    target_id,
                    "blocked running force".into(),
                    true,
                    other_chat(),
                )
                .unwrap()
        };
        daemon
            .change(ClientMsg::QueueSendNow {
                session_id: target_id,
                id: qid_running,
            })
            .unwrap();
        assert!(
            daemon
                .log
                .lock()
                .unwrap()
                .queue(target_id)
                .unwrap()
                .is_empty(),
            "refused no_full_access item should be removed while running"
        );
        assert!(matches!(
            waiter_rx.recv_timeout(Duration::from_secs(1)),
            Ok(chat_link::WaitSignal::AccessDenied)
        ));
        daemon.runs.lock().unwrap().clear();
    }

    #[test]
    fn chat_link_stop_immediately_wakes_blocked_waiters() {
        let daemon = Daemon::new(&tmp("stop-wakes-waiters"), None).unwrap();
        let bridge_addr = daemon.bridge_addr().to_string();

        let caller_id = seed_vm_session(&daemon, "Caller", false, false);
        let target_id = seed_vm_session(&daemon, "Busy Target", false, false);
        let token = daemon.chat_link.mint_token(caller_id, false);
        daemon
            .runs
            .lock()
            .unwrap()
            .insert(target_id, dummy_run(false));

        let addr1 = bridge_addr.clone();
        let tok1 = token.clone();
        let send_thread = std::thread::spawn(move || {
            bridge_call(
                &addr1,
                &BridgeRequest {
                    token: tok1,
                    op: BridgeOp::SendToChat {
                        target_session_id: target_id,
                        message: "wait for shutdown".into(),
                        wait_seconds: 50,
                    },
                },
            )
        });

        let addr2 = bridge_addr.clone();
        let tok2 = token;
        let read_thread = std::thread::spawn(move || {
            bridge_call(
                &addr2,
                &BridgeRequest {
                    token: tok2,
                    op: BridgeOp::ReadChat {
                        target_session_id: target_id,
                        limit: 5,
                        wait_seconds: 50,
                    },
                },
            )
        });

        // Wait until the queued send is registered and both waiters are active.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while daemon
            .log
            .lock()
            .unwrap()
            .queue(target_id)
            .unwrap()
            .is_empty()
        {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(50));

        let started = std::time::Instant::now();
        daemon.chat_link.stop();

        let send_resp = send_thread.join().unwrap();
        let read_resp = read_thread.join().unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "ChatLink::stop() should wake waiters immediately, took {:?}",
            started.elapsed()
        );
        assert!(!send_resp.ok);
        assert_eq!(send_resp.text, "Daemon is shutting down.");
        assert!(!read_resp.ok);
        assert_eq!(read_resp.text, "Daemon is shutting down.");
        daemon.runs.lock().unwrap().clear();
    }

    #[test]
    fn send_to_vm_chat_exits_early_on_removed_paused_and_failed_queue() {
        let daemon = Daemon::new(&tmp("queue-early-exit"), None).unwrap();
        let bridge_addr = daemon.bridge_addr().to_string();

        let caller_id = seed_vm_session(&daemon, "Caller", false, false);
        let target_id = seed_vm_session(&daemon, "Target", false, false);
        let token = daemon.chat_link.mint_token(caller_id, false);

        // 1. Removed from queue before running -> early error.
        daemon
            .runs
            .lock()
            .unwrap()
            .insert(target_id, dummy_run(false));
        let addr_c = bridge_addr.clone();
        let tok_c = token.clone();
        let removed_thread = std::thread::spawn(move || {
            bridge_call(
                &addr_c,
                &BridgeRequest {
                    token: tok_c,
                    op: BridgeOp::SendToChat {
                        target_session_id: target_id,
                        message: "will be removed".into(),
                        wait_seconds: 50,
                    },
                },
            )
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let qid = loop {
            let q = daemon.log.lock().unwrap().queue(target_id).unwrap();
            if let Some(first) = q.0.first() {
                break first.id;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        };
        let started = std::time::Instant::now();
        daemon
            .change(ClientMsg::QueueRemove {
                session_id: target_id,
                id: qid,
            })
            .unwrap();
        let removed_resp = removed_thread.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!removed_resp.ok);
        assert_eq!(
            removed_resp.text,
            "Queued message was removed before it could run."
        );

        // 2. Target paused and stops running -> early queued (paused) response.
        let addr_c = bridge_addr.clone();
        let tok_c = token.clone();
        let paused_thread = std::thread::spawn(move || {
            bridge_call(
                &addr_c,
                &BridgeRequest {
                    token: tok_c,
                    op: BridgeOp::SendToChat {
                        target_session_id: target_id,
                        message: "will be paused".into(),
                        wait_seconds: 50,
                    },
                },
            )
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while daemon
            .log
            .lock()
            .unwrap()
            .queue(target_id)
            .unwrap()
            .is_empty()
        {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let started = std::time::Instant::now();
        {
            let mut runs = daemon.runs.lock().unwrap();
            runs.remove(&target_id);
            daemon
                .log
                .lock()
                .unwrap()
                .0
                .execute(
                    "UPDATE sessions SET paused=1 WHERE session_id=?",
                    [target_id.to_string()],
                )
                .unwrap();
            daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Done {
                at: sc_core::now(),
                session_id: target_id,
                seq,
                status: RunStatus::Cancelled,
            });
        }
        let paused_resp = paused_thread.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(paused_resp.ok, "got: {}", paused_resp.text);
        assert!(paused_resp.text.contains("status: queued (paused)"));

        // Clear queue and unpause for case 3.
        {
            let q = daemon.log.lock().unwrap().queue(target_id).unwrap();
            for item in q.0 {
                daemon
                    .change(ClientMsg::QueueRemove {
                        session_id: target_id,
                        id: item.id,
                    })
                    .unwrap();
            }
            daemon
                .log
                .lock()
                .unwrap()
                .0
                .execute(
                    "UPDATE sessions SET paused=0 WHERE session_id=?",
                    [target_id.to_string()],
                )
                .unwrap();
        }

        // 3. Target stops running and advance fails (item still in queue, not paused) -> early queued response.
        daemon
            .runs
            .lock()
            .unwrap()
            .insert(target_id, dummy_run(false));
        let addr_c = bridge_addr.clone();
        let tok_c = token;
        let failed_thread = std::thread::spawn(move || {
            bridge_call(
                &addr_c,
                &BridgeRequest {
                    token: tok_c,
                    op: BridgeOp::SendToChat {
                        target_session_id: target_id,
                        message: "advance will fail".into(),
                        wait_seconds: 50,
                    },
                },
            )
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while daemon
            .log
            .lock()
            .unwrap()
            .queue(target_id)
            .unwrap()
            .is_empty()
        {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let started = std::time::Instant::now();
        {
            let mut runs = daemon.runs.lock().unwrap();
            runs.remove(&target_id);
            daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Done {
                at: sc_core::now(),
                session_id: target_id,
                seq,
                status: RunStatus::Done,
            });
        }
        let failed_resp = failed_thread.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(failed_resp.ok, "got: {}", failed_resp.text);
        assert!(failed_resp.text.contains("status: queued"));
        assert!(failed_resp.text.contains("Queued message did not start."));
    }

    #[test]
    fn computer_without_allow_chat_link_fails_fast_without_forwarding() {
        let (daemon, ws_addr) = start_daemon_with_handle();
        let bridge_addr = daemon.bridge_addr().to_string();

        let vm_caller = seed_vm_session(&daemon, "VM Caller", true, false);
        let computer_id = Uuid::new_v4();
        let comp_session = sample_computer_session("Legacy Desktop Chat", false, false);

        let mut desktop = connect(&ws_addr, "hemlig").unwrap();
        let mut watcher = connect(&ws_addr, "hemlig").unwrap();
        send(&mut watcher, &ClientMsg::ListComputers);
        let _ = recv(&mut watcher);

        // Register computer with default capabilities (`allow_chat_link: false`).
        send(
            &mut desktop,
            &ClientMsg::RegisterComputer {
                computer_id,
                name: "LegacyMac".into(),
                capabilities: Default::default(),
            },
        );
        let _ = recv(&mut watcher);
        send(
            &mut desktop,
            &ClientMsg::ComputerSessions {
                sessions: vec![comp_session.clone()],
            },
        );
        let _ = recv(&mut watcher);

        let token = daemon.chat_link.mint_token(vm_caller, true);
        let expected_err = "The desktop app on LegacyMac does not support chat-to-chat yet. Update SimpleCoding on that computer.";

        let started = std::time::Instant::now();
        let send_resp = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: token.clone(),
                op: BridgeOp::SendToChat {
                    target_session_id: comp_session.session_id,
                    message: "hello legacy".into(),
                    wait_seconds: 50,
                },
            },
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!send_resp.ok);
        assert_eq!(send_resp.text, expected_err);

        let started = std::time::Instant::now();
        let read_resp = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token,
                op: BridgeOp::ReadChat {
                    target_session_id: comp_session.session_id,
                    limit: 5,
                    wait_seconds: 50,
                },
            },
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!read_resp.ok);
        assert_eq!(read_resp.text, expected_err);

        // Verify neither ComputerChatSend nor ComputerChatRead was forwarded to desktop.
        send(&mut desktop, &ClientMsg::List);
        assert!(matches!(recv(&mut desktop), ServerMsg::Running { .. }));
    }

    #[test]
    fn turn_reply_between_caps_oversized_replies_and_read_ignores_stale_done() {
        let daemon = Daemon::new(&tmp("cap-and-stale-done"), None).unwrap();
        let bridge_addr = daemon.bridge_addr().to_string();

        let caller_id = seed_vm_session(&daemon, "Caller", false, false);
        let target_id = seed_vm_session(&daemon, "Verbose Worker", false, false);

        // Emit an oversized multi-byte UTF-8 reply in a new turn.
        let start_seq = daemon.log.lock().unwrap().last_seq(target_id);
        let huge = format!(
            "{}TAIL-MARKER",
            "å".repeat(sc_core::chat_link::MAX_TRANSCRIPT_CHARS + 500)
        );
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            event: AgentEvent::Text { text: huge },
        });
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Done {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            status: RunStatus::Done,
        });
        let end_seq = daemon.log.lock().unwrap().last_seq(target_id);

        let capped = daemon.turn_reply_between(target_id, start_seq, Some(end_seq));
        assert!(capped.chars().count() <= sc_core::chat_link::MAX_TRANSCRIPT_CHARS);
        assert!(capped.starts_with("[...truncated...]\n"));
        assert!(capped.ends_with("TAIL-MARKER"));

        // Verify read_vm_chat ignores stale WaitSignal::Done with seq <= start_seq.
        daemon
            .runs
            .lock()
            .unwrap()
            .insert(target_id, dummy_run(false));
        let token = daemon.chat_link.mint_token(caller_id, false);
        let stale_seq = daemon.log.lock().unwrap().last_seq(target_id);

        let read_thread = std::thread::spawn(move || {
            bridge_call(
                &bridge_addr,
                &BridgeRequest {
                    token,
                    op: BridgeOp::ReadChat {
                        target_session_id: target_id,
                        limit: 5,
                        wait_seconds: 10,
                    },
                },
            )
        });

        std::thread::sleep(Duration::from_millis(50));
        // Deliver a stale Done signal (seq == stale_seq): read_vm_chat MUST NOT break yet.
        daemon.chat_link.notify_waiters(
            target_id,
            chat_link::WaitSignal::Done {
                seq: stale_seq,
                status: RunStatus::Done,
            },
        );
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !read_thread.is_finished(),
            "read_vm_chat should ignore stale Done signal with seq <= start_seq"
        );

        // Now emit a real new event + Done with seq > stale_seq.
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            event: AgentEvent::Text {
                text: "After stale done".into(),
            },
        });
        daemon.runs.lock().unwrap().remove(&target_id);
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Done {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            status: RunStatus::Done,
        });

        let read_resp = read_thread.join().unwrap();
        assert!(read_resp.ok, "read_chat failed: {}", read_resp.text);
        assert!(read_resp.text.contains("After stale done"));
    }

    #[test]
    fn send_to_vm_chat_re_verifies_access_before_returning_turn_reply() {
        let daemon = Daemon::new(&tmp("reverify-reply"), None).unwrap();
        let bridge_addr = daemon.bridge_addr().to_string();

        let caller_id = seed_vm_session(&daemon, "Restricted Caller", false, false);
        let target_id = seed_vm_session(&daemon, "Worker", false, false);
        let token = daemon.chat_link.mint_token(caller_id, false);

        // Start running without Full access so caller can enqueue.
        daemon
            .runs
            .lock()
            .unwrap()
            .insert(target_id, dummy_run(false));

        let send_thread = std::thread::spawn(move || {
            bridge_call(
                &bridge_addr,
                &BridgeRequest {
                    token,
                    op: BridgeOp::SendToChat {
                        target_session_id: target_id,
                        message: "secret question".into(),
                        wait_seconds: 10,
                    },
                },
            )
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let queued_text = loop {
            let q = daemon.log.lock().unwrap().queue(target_id).unwrap();
            if let Some(first) = q.0.first() {
                break first.text.clone();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        };

        // Simulate the turn starting, then target switching to Full access before Done.
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            event: AgentEvent::User {
                sender: None,
                during_work: false,
                text: queued_text,
            },
        });
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            event: AgentEvent::Text {
                text: "TOP SECRET REPLY".into(),
            },
        });
        let mut yolo_spec = spec("upgraded");
        yolo_spec.session_id = target_id;
        yolo_spec.yolo = true;
        daemon.log.lock().unwrap().record_start(&yolo_spec).unwrap();
        daemon.runs.lock().unwrap().remove(&target_id);
        daemon.emit(target_id, Provider::Claude, |seq| ServerMsg::Done {
            at: sc_core::now(),
            session_id: target_id,
            seq,
            status: RunStatus::Done,
        });

        let resp = send_thread.join().unwrap();
        assert!(!resp.ok);
        assert!(resp.text.contains("Access denied"), "got: {}", resp.text);
        assert!(!resp.text.contains("TOP SECRET REPLY"));
    }
    fn queue_limited(daemon: &Daemon, target: Uuid, text: &str) -> Uuid {
        let runs = daemon.runs.lock().unwrap();
        daemon
            .enqueue_chat_locked(&runs, target, text.into(), true, other_chat())
            .unwrap()
    }

    fn queued_ids(daemon: &Daemon, target: Uuid) -> Vec<Uuid> {
        let q = daemon.log.lock().unwrap().queue(target).unwrap();
        q.0.iter().map(|m| m.id).collect()
    }

    fn other_chat() -> sc_core::Sender {
        sc_core::Sender::chat(sc_core::Provider::Claude, "Other")
    }

    fn full_access(on: bool) -> sc_core::protocol::ChatSettings {
        sc_core::protocol::ChatSettings {
            yolo: Some(on),
            ..Default::default()
        }
    }

    /// Sends from a limited chat on a thread and returns once the message is queued.
    fn send_to_busy(
        daemon: &Arc<Daemon>,
        caller: Uuid,
        target: Uuid,
    ) -> (std::thread::JoinHandle<BridgeResponse>, Uuid) {
        let addr = daemon.bridge_addr().to_string();
        let token = daemon.chat_link.mint_token(caller, false);
        let send = std::thread::spawn(move || {
            bridge_call(
                &addr,
                &BridgeRequest {
                    token,
                    op: BridgeOp::SendToChat {
                        target_session_id: target,
                        message: "hello".into(),
                        wait_seconds: 10,
                    },
                },
            )
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(&id) = queued_ids(daemon, target).first() {
                return (send, id);
            }
            assert!(std::time::Instant::now() < deadline, "message not queued");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn full_access_turned_on_drops_limited_messages_before_they_enter_the_turn() {
        let daemon = Daemon::new(&tmp("handover-yolo"), None).unwrap();
        let target = seed_vm_session(&daemon, "Target", false, false);
        daemon.runs.lock().unwrap().insert(target, dummy_run(false));
        queue_limited(&daemon, target, "from a limited chat");

        daemon.set_settings(target, full_access(true)).unwrap();
        assert!(queued_ids(&daemon, target).is_empty());
    }

    #[test]
    fn a_full_access_turn_holds_limited_messages_until_it_would_take_them() {
        let daemon = Daemon::new(&tmp("handover-hold"), None).unwrap();
        let target = seed_vm_session(&daemon, "Target", false, false);
        daemon.runs.lock().unwrap().insert(target, dummy_run(true));
        let key = queue_limited(&daemon, target, "from a limited chat");

        // The setting is off and the turn still has Full access: the message only waits.
        daemon
            .hand_over_queued(&daemon.runs.lock().unwrap(), target)
            .unwrap();
        assert_eq!(queued_ids(&daemon, target), [key]);

        // Forcing it into that turn is refused.
        daemon
            .change(ClientMsg::QueueSendNow {
                session_id: target,
                id: key,
            })
            .unwrap();
        assert!(queued_ids(&daemon, target).is_empty());
    }

    #[test]
    fn a_users_message_does_not_carry_limited_ones_into_a_full_access_chat() {
        let daemon = Daemon::new(&tmp("handover-add"), None).unwrap();
        let target = seed_vm_session(&daemon, "Target", true, false);
        daemon.runs.lock().unwrap().insert(target, dummy_run(true));
        queue_limited(&daemon, target, "from a limited chat");

        daemon
            .change(ClientMsg::QueueAdd {
                session_id: target,
                text: "mine".into(),
                source: sc_core::queue::Source::User,
                id: None,
                attachments: Vec::new(),
            })
            .unwrap();
        let q = daemon.log.lock().unwrap().queue(target).unwrap();
        assert_eq!(
            q.0.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            ["mine"]
        );
    }

    #[test]
    fn a_message_read_during_a_turn_gets_the_reply_that_follows() {
        let daemon = Daemon::new(&tmp("delivered"), None).unwrap();
        let caller = seed_vm_session(&daemon, "Caller", false, false);
        let target = seed_vm_session(&daemon, "Worker", false, false);
        daemon.runs.lock().unwrap().insert(target, dummy_run(false));
        let (send, key) = send_to_busy(&daemon, caller, target);

        daemon.delivered(target, Provider::Claude, key).unwrap();
        daemon.emit(target, Provider::Claude, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: target,
            seq,
            event: AgentEvent::Text {
                text: "Read during work".into(),
            },
        });
        daemon.emit(target, Provider::Claude, |seq| ServerMsg::Done {
            at: sc_core::now(),
            session_id: target,
            seq,
            status: RunStatus::Done,
        });

        let resp = send.join().unwrap();
        assert!(resp.ok, "{}", resp.text);
        assert!(
            resp.text.contains("reply:\nRead during work"),
            "{}",
            resp.text
        );
    }

    #[test]
    fn deleting_the_target_releases_its_waiters() {
        let daemon = Daemon::new(&tmp("delete-waiter"), None).unwrap();
        let caller = seed_vm_session(&daemon, "Caller", false, false);
        let target = seed_vm_session(&daemon, "Worker", false, false);
        daemon.runs.lock().unwrap().insert(target, dummy_run(false));
        let (send, _) = send_to_busy(&daemon, caller, target);

        let started = std::time::Instant::now();
        daemon.delete_session(target, false).unwrap();
        let resp = send.join().unwrap();
        assert!(!resp.ok);
        assert!(resp.text.contains("deleted"), "{}", resp.text);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn helper_chats_are_neither_listed_nor_reachable() {
        let daemon = Daemon::new(&tmp("helper-target"), None).unwrap();
        let caller = seed_vm_session(&daemon, "Leader", false, false);
        let helper = seed_vm_session(&daemon, "Helper", false, false);
        daemon
            .log
            .lock()
            .unwrap()
            .set_parent(helper, caller)
            .unwrap();
        let token = daemon.chat_link.mint_token(caller, false);
        let ask = |op| {
            bridge_call(
                daemon.bridge_addr(),
                &BridgeRequest {
                    token: token.clone(),
                    op,
                },
            )
        };

        let list = ask(BridgeOp::ListChats {
            include_archived: true,
        });
        assert!(list.ok && !list.text.contains(&helper.to_string()));
        let send = ask(BridgeOp::SendToChat {
            target_session_id: helper,
            message: "hi".into(),
            wait_seconds: 0,
        });
        assert!(!send.ok && send.text.contains("not found"), "{}", send.text);
        let read = ask(BridgeOp::ReadChat {
            target_session_id: helper,
            limit: 5,
            wait_seconds: 0,
        });
        assert!(!read.ok && read.text.contains("not found"), "{}", read.text);
    }

    #[test]
    fn send_to_busy_chat_preserves_pending_wakeup() {
        let (daemon, ws_addr) = start_daemon_with_handle();
        let bridge_addr = daemon.bridge_addr().to_string();
        let caller = seed_vm_session(&daemon, "Caller", false, false);
        let target = seed_vm_session(&daemon, "Target", false, false);
        let store = sc_store::Store::open(&daemon.db_path).unwrap();
        let now = sc_core::now();
        store
            .set_wakeup(target, now + 3600, "keep me", "agent", now)
            .unwrap();
        daemon.runs.lock().unwrap().insert(target, dummy_run(false));

        // 1. VM -> VM via bridge (queued while busy).
        let token = daemon.chat_link.mint_token(caller, false);
        let resp = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token,
                op: BridgeOp::SendToChat {
                    target_session_id: target,
                    message: "ping from sibling".into(),
                    wait_seconds: 0,
                },
            },
        );
        assert!(resp.ok, "{}", resp.text);
        assert_eq!(store.wakeup(target).unwrap().unwrap().note, "keep me");

        // 2. Desktop -> VM via ClientMsg::ChatSend (queued while busy).
        let mut ws = connect(&ws_addr, "hemlig").unwrap();
        let req_id = Uuid::new_v4();
        send(
            &mut ws,
            &ClientMsg::ChatSend {
                request_id: req_id,
                caller_session_id: Uuid::new_v4(),
                caller_title: "Desktop".into(),
                caller_location: "Local".into(),
                caller_agent: None,
                caller_full_access: false,
                target_session_id: target,
                message: "ping from desktop".into(),
                wait_seconds: 0,
            },
        );
        match recv(&mut ws) {
            ServerMsg::ChatReply {
                request_id,
                ok: true,
                ..
            } => assert_eq!(request_id, req_id),
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(store.wakeup(target).unwrap().unwrap().note, "keep me");
        daemon.runs.lock().unwrap().clear();
    }

    #[cfg(unix)]
    #[test]
    fn send_to_idle_and_running_chat_preserves_pending_wakeup() {
        fake_agents();
        let (daemon, ws_addr) = start_daemon_with_handle();
        let bridge_addr = daemon.bridge_addr().to_string();
        let target_run = spec("initial");
        let target = target_run.session_id;
        let caller = seed_vm_session(&daemon, "Caller", false, false);
        daemon.start(target_run).unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !daemon.running().is_empty() {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }

        let store = sc_store::Store::open(&daemon.db_path).unwrap();
        let now = sc_core::now();
        store
            .set_wakeup(target, now + 3600, "resume note", "agent", now)
            .unwrap();

        // 1. VM -> VM till ledig chat.
        let token = daemon.chat_link.mint_token(caller, false);
        let resp = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token,
                op: BridgeOp::SendToChat {
                    target_session_id: target,
                    message: "FOLLOW from sibling".into(),
                    wait_seconds: 15,
                },
            },
        );
        assert!(resp.ok, "{}", resp.text);
        assert_eq!(store.wakeup(target).unwrap().unwrap().note, "resume note");

        // 2. Desktop -> VM via ClientMsg::ChatSend till ledig chat.
        let mut ws = connect(&ws_addr, "hemlig").unwrap();
        let req_id = Uuid::new_v4();
        send(
            &mut ws,
            &ClientMsg::ChatSend {
                request_id: req_id,
                caller_session_id: Uuid::new_v4(),
                caller_title: "Desktop".into(),
                caller_location: "Local".into(),
                caller_agent: None,
                caller_full_access: false,
                target_session_id: target,
                message: "FOLLOW from desktop".into(),
                wait_seconds: 15,
            },
        );
        match recv(&mut ws) {
            ServerMsg::ChatReply {
                request_id,
                ok: true,
                ..
            } => assert_eq!(request_id, req_id),
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(store.wakeup(target).unwrap().unwrap().note, "resume note");

        // 3. Ett riktigt användarmeddelande avbokar väckningen.
        let mut user_turn = spec("hej");
        user_turn.session_id = target;
        daemon.start(user_turn).unwrap();
        assert!(store.wakeup(target).unwrap().is_none());
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !daemon.running().is_empty() {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn event_log_migrates_and_persists_created_by_without_clearing() {
        let dir = tmp("daemon-created-by-mig");
        let path = dir.join("events.db");
        let existing_id = Uuid::new_v4();
        // Gammal databas utan `created_by`.
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE sessions (
                    session_id TEXT PRIMARY KEY, workdir TEXT NOT NULL, provider TEXT NOT NULL,
                    model TEXT, title TEXT NOT NULL, yolo INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL, conversation_id TEXT
                );
                CREATE TABLE events (
                    session_id TEXT NOT NULL, seq INTEGER NOT NULL, json TEXT NOT NULL,
                    PRIMARY KEY (session_id, seq)
                );",
            )
            .unwrap();
            c.execute(
                "INSERT INTO sessions (session_id, workdir, provider, title, yolo, updated_at)
                 VALUES (?1, '/old', 'claude', 'Old chat', 0, 1)",
                [existing_id.to_string()],
            )
            .unwrap();
        }

        let runs = HashMap::new();
        let creator_id = Uuid::new_v4();
        let mut child_run = spec("[Message from chat]\nActual message");
        child_run.workdir = dir.display().to_string();
        let child_id = child_run.session_id;
        {
            let log = EventLog::open(&path).unwrap();
            assert_eq!(
                log.session(existing_id, &runs).unwrap().unwrap().created_by,
                None
            );
            log.record_start_inner(&child_run, true, Some("Clean title"), Some(creator_id))
                .unwrap();
            // Senare tur utan `created_by` får aldrig rensa `created_by` eller skriva över titeln.
            log.record_start(&child_run).unwrap();
        }

        // Efter omstart finns `created_by` och titeln kvar i `SessionInfo`.
        let reopened = EventLog::open(&path).unwrap();
        let info = reopened.session(child_id, &runs).unwrap().unwrap();
        assert_eq!(info.created_by, Some(creator_id));
        assert_eq!(info.title, "Clean title");
    }

    #[test]
    fn create_agent_chat_validates_inputs_and_announces_capability() {
        let (daemon, ws_addr) = start_daemon_with_handle();
        let mut ws = connect(&ws_addr, "hemlig").unwrap();

        // Daemon announces can_create_chat: true in Sessions.
        send(&mut ws, &ClientMsg::Sessions);
        match recv(&mut ws) {
            ServerMsg::Sessions {
                can_create_chat, ..
            } => assert!(can_create_chat),
            other => panic!("unexpected: {other:?}"),
        }

        let existing_dir = tmp("create-validate");
        let call_create =
            |ws: &mut _, creation: sc_core::protocol::VmChatCreation| -> (bool, String) {
                let req_id = Uuid::new_v4();
                send(
                    ws,
                    &ClientMsg::CreateAgentChat {
                        request_id: req_id,
                        creation: Box::new(creation),
                    },
                );
                loop {
                    match recv(ws) {
                        ServerMsg::ChatReply {
                            request_id,
                            ok,
                            text,
                        } if request_id == req_id => return (ok, text),
                        ServerMsg::Sessions { .. } => continue,
                        other => panic!("unexpected: {other:?}"),
                    }
                }
            };

        let make = |workdir: String, chat: sc_core::protocol::NewComputerChat| {
            sc_core::protocol::VmChatCreation {
                workdir,
                chat,
                title: "Task".into(),
                caller_id: Uuid::new_v4(),
                caller_title: "Caller".into(),
                caller_location: "Local".into(),
                caller_agent: None,
                restrict_approvals: false,
                wait_seconds: 0,
            }
        };
        let valid_chat = sc_core::protocol::NewComputerChat {
            project_id: Uuid::new_v4(),
            provider: Provider::Claude,
            model: None,
            effort: None,
            workflow: None,
            mode: RunMode::Manual,
            yolo: true,
            text: "Hello".into(),
        };

        // 1. Non-existent or relative workdir rejected.
        let (ok, text) = call_create(
            &mut ws,
            make(
                existing_dir.join("does-not-exist").display().to_string(),
                valid_chat.clone(),
            ),
        );
        assert!(!ok, "{text}");
        assert!(text.contains("does not exist"), "{text}");

        let (ok, text) = call_create(&mut ws, make("relative/path".into(), valid_chat.clone()));
        assert!(!ok, "{text}");

        // 2. Unknown workflow rejected.
        let mut bad_wf = valid_chat.clone();
        bad_wf.workflow = Some("no-such-workflow-xyz".into());
        let (ok, text) = call_create(&mut ws, make(existing_dir.display().to_string(), bad_wf));
        assert!(!ok, "{text}");
        assert!(
            text.contains("Unknown workflow") || text.contains("Agent is not installed"),
            "{text}"
        );

        // 3. Invalid model ID and effort rejected; Codex + Plan is accepted.
        let mut bad_model = valid_chat.clone();
        bad_model.model = Some("--bad-flag".into());
        let (ok, text) = call_create(&mut ws, make(existing_dir.display().to_string(), bad_model));
        assert!(!ok, "{text}");

        let mut bad_effort = valid_chat.clone();
        bad_effort.effort = Some("extreme".into());
        let (ok, text) = call_create(
            &mut ws,
            make(existing_dir.display().to_string(), bad_effort),
        );
        assert!(!ok, "{text}");

        let mut codex_plan = valid_chat;
        codex_plan.provider = Provider::Codex;
        codex_plan.mode = RunMode::Plan;
        let (ok, text) = call_create(
            &mut ws,
            make(existing_dir.display().to_string(), codex_plan),
        );
        #[cfg(unix)]
        assert!(ok, "{text}");
        #[cfg(not(unix))]
        {
            let _ = ok;
            assert!(!text.contains("Invalid mode"), "{text}");
        }

        drop(daemon);
    }

    #[cfg(unix)]
    #[test]
    fn vm_create_chat_and_remote_create_agent_chat_e2e() {
        fake_agents();
        let data_dir = tmp("vm-create-e2e-data");
        let work_a = tmp("vm-create-work-a");
        let work_b = tmp("vm-create-work-b");
        let daemon = Daemon::new(&data_dir, None).unwrap();
        let ws_addr = serve_daemon(daemon.clone());
        let bridge_addr = daemon.bridge_addr().to_string();
        let mut ws = connect(&ws_addr, "hemlig").unwrap();

        // 1. Desktop -> VM via ClientMsg::CreateAgentChat:
        //    forces Full access OFF even if yolo: true, restrict_approvals forces Auto -> Manual,
        //    sets clean title, wraps message with format_incoming, saves created_by, broadcasts Sessions.
        let caller_id = Uuid::new_v4();
        let req_id = Uuid::new_v4();
        send(
            &mut ws,
            &ClientMsg::CreateAgentChat {
                request_id: req_id,
                creation: Box::new(sc_core::protocol::VmChatCreation {
                    workdir: work_a.display().to_string(),
                    chat: sc_core::protocol::NewComputerChat {
                        project_id: Uuid::new_v4(),
                        provider: Provider::Claude,
                        model: Some("sonnet".into()),
                        effort: Some("high".into()),
                        workflow: Some("solo".into()),
                        mode: RunMode::Auto,
                        yolo: true,
                        text: "FOLLOW build project".into(),
                    },
                    title: "Build project".into(),
                    caller_id,
                    caller_title: "Desktop Leader".into(),
                    caller_location: "MyPC".into(),
                    caller_agent: None,
                    restrict_approvals: true,
                    wait_seconds: 15,
                }),
            },
        );
        let mut saw_sessions_with_creator = false;
        let reply_text = loop {
            match recv(&mut ws) {
                ServerMsg::Sessions {
                    sessions,
                    can_create_chat,
                    ..
                } => {
                    assert!(can_create_chat);
                    if sessions.iter().any(|s| {
                        s.created_by == Some(caller_id)
                            && s.title == "Build project"
                            && !s.yolo
                            && s.mode == RunMode::Manual
                    }) {
                        saw_sessions_with_creator = true;
                    }
                }
                ServerMsg::ChatReply {
                    request_id,
                    ok,
                    text,
                } if request_id == req_id => {
                    assert!(ok, "{text}");
                    break text;
                }
                other => panic!("unexpected: {other:?}"),
            }
        };
        assert!(saw_sessions_with_creator);
        let created_id = Uuid::parse_str(
            reply_text
                .lines()
                .find_map(|l| l.strip_prefix("chat_id: "))
                .expect("chat_id line"),
        )
        .unwrap();

        // Returned chat_id works with ChatRead and first message was wrapped with format_incoming.
        let read_req = Uuid::new_v4();
        send(
            &mut ws,
            &ClientMsg::ChatRead {
                request_id: read_req,
                caller_session_id: caller_id,
                caller_full_access: false,
                target_session_id: created_id,
                limit: 10,
                wait_seconds: 0,
            },
        );
        let read_text = loop {
            match recv(&mut ws) {
                ServerMsg::ChatReply {
                    request_id,
                    ok,
                    text,
                } if request_id == read_req => {
                    assert!(ok, "{text}");
                    break text;
                }
                ServerMsg::Sessions { .. } => continue,
                other => panic!("unexpected: {other:?}"),
            }
        };
        assert!(read_text.contains("[Message from chat"), "{read_text}");
        assert!(read_text.contains("Desktop Leader"), "{read_text}");
        let first = daemon
            .log
            .lock()
            .unwrap()
            .after(created_id, 0)
            .into_iter()
            .find_map(|m| match m {
                ServerMsg::Event {
                    event: AgentEvent::User { sender, .. },
                    ..
                } => sender,
                _ => None,
            });
        assert_eq!(
            first.map(|s| s.label()).as_deref(),
            Some("Agent · Desktop Leader")
        );

        // 2. VM agent ListProjects & CreateChat: seed a main chat in work_b.
        let mut main_run = spec("seed");
        main_run.workdir = work_b.display().to_string();
        let main_id = main_run.session_id;
        daemon.log.lock().unwrap().record_start(&main_run).unwrap();

        // Attach a live running turn + bridge token to `main_id` in Plan + Full access mode.
        let token = daemon.chat_link.mint_token(main_id, true);
        {
            let mut run = dummy_run(true);
            run.mode = RunMode::Plan;
            run.bridge_token = Some(token.clone());
            daemon.runs.lock().unwrap().insert(main_id, run);
        }

        let list_resp = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: token.clone(),
                op: BridgeOp::ListProjects,
            },
        );
        assert!(list_resp.ok, "{}", list_resp.text);
        let listed: Vec<serde_json::Value> = serde_json::from_str(&list_resp.text).unwrap();
        let work_a_pid = listed
            .iter()
            .find(|p| p["path"] == work_a.display().to_string())
            .expect("work_a listed")["project_id"]
            .as_str()
            .unwrap()
            .parse::<Uuid>()
            .unwrap();

        // Create 3 chats in the same turn -> all succeed; 4th fails (limit of 3).
        let mut last_created = None;
        for i in 0..3 {
            let resp = bridge_call(
                &bridge_addr,
                &BridgeRequest {
                    token: token.clone(),
                    op: BridgeOp::CreateChat(sc_core::chat_link::CreateChat {
                        project_id: work_a_pid,
                        message: format!("task {i}"),
                        agent: None,
                        model: None,
                        effort: None,
                        workflow: None,
                        title: Some(format!("Sub {i}")),
                        wait_seconds: 15,
                    }),
                },
            );
            assert!(resp.ok, "create {i}: {}", resp.text);
            let id = Uuid::parse_str(
                resp.text
                    .lines()
                    .find_map(|l| l.strip_prefix("chat_id: "))
                    .unwrap(),
            )
            .unwrap();
            let runs = daemon.runs.lock().unwrap();
            let info = daemon
                .log
                .lock()
                .unwrap()
                .session(id, &runs)
                .unwrap()
                .unwrap();
            // Plan + Full access -> Plan, Full access OFF!
            assert_eq!(info.mode, RunMode::Plan);
            assert!(!info.yolo);
            assert_eq!(info.created_by, Some(main_id));
            last_created = Some(id);
        }
        let fourth = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: token.clone(),
                op: BridgeOp::CreateChat(sc_core::chat_link::CreateChat {
                    project_id: work_a_pid,
                    message: "task 4".into(),
                    agent: None,
                    model: None,
                    effort: None,
                    workflow: None,
                    title: None,
                    wait_seconds: 0,
                }),
            },
        );
        assert!(!fourth.ok);
        assert!(fourth.text.contains("at most three"), "{}", fourth.text);

        // New turn mints a new token -> limit resets.
        daemon.chat_link.revoke_token(&token);
        let token2 = daemon.chat_link.mint_token(main_id, false);
        daemon
            .runs
            .lock()
            .unwrap()
            .get_mut(&main_id)
            .unwrap()
            .bridge_token = Some(token2.clone());
        let reset_resp = bridge_call(
            &bridge_addr,
            &BridgeRequest {
                token: token2,
                op: BridgeOp::CreateChat(sc_core::chat_link::CreateChat {
                    project_id: work_a_pid,
                    message: "after reset".into(),
                    agent: None,
                    model: None,
                    effort: None,
                    workflow: None,
                    title: None,
                    wait_seconds: 15,
                }),
            },
        );
        assert!(reset_resp.ok, "{}", reset_resp.text);
        daemon.runs.lock().unwrap().clear();
        drop(ws);
        drop(daemon);

        // 3. After daemon restart, an agent-created chat STILL cannot create chats!
        let restarted = Daemon::new(&data_dir, None).unwrap();
        let child_id = last_created.unwrap();
        let child_tok = restarted.chat_link.mint_token(child_id, false);
        {
            let mut run = dummy_run(false);
            run.bridge_token = Some(child_tok.clone());
            restarted.runs.lock().unwrap().insert(child_id, run);
        }
        let blocked = bridge_call(
            restarted.bridge_addr(),
            &BridgeRequest {
                token: child_tok,
                op: BridgeOp::CreateChat(sc_core::chat_link::CreateChat {
                    project_id: work_a_pid,
                    message: "nested".into(),
                    agent: None,
                    model: None,
                    effort: None,
                    workflow: None,
                    title: None,
                    wait_seconds: 0,
                }),
            },
        );
        assert!(!blocked.ok);
        assert!(
            blocked
                .text
                .contains(sc_core::chat_link::CREATED_CHAT_LIMIT),
            "{}",
            blocked.text
        );
        restarted.runs.lock().unwrap().clear();
    }

    #[test]
    fn vm_bridge_list_projects_and_created_by_refusal_after_restart() {
        let data_dir = tmp("vm-bridge-list-restart");
        let work_a = tmp("vm-bridge-work-a");
        let work_b = tmp("vm-bridge-work-b");
        let daemon = Daemon::new(&data_dir, None).unwrap();

        let mut s_a = spec("chat a");
        s_a.workdir = work_a.display().to_string();
        let id_a = s_a.session_id;
        let mut s_b = spec("chat b");
        s_b.workdir = work_b.display().to_string();
        let id_b = s_b.session_id;
        {
            let log = daemon.log.lock().unwrap();
            log.record_start(&s_a).unwrap();
            log.record_start_inner(&s_b, true, Some("Agent child"), Some(id_a))
                .unwrap();
        }

        // Token without a running turn is refused.
        let idle_tok = daemon.chat_link.mint_token(id_a, false);
        let idle_resp = bridge_call(
            daemon.bridge_addr(),
            &BridgeRequest {
                token: idle_tok.clone(),
                op: BridgeOp::ListProjects,
            },
        );
        assert!(!idle_resp.ok);
        daemon.chat_link.revoke_token(&idle_tok);

        // Running main chat sees the folders of existing VM chats.
        let tok_a = daemon.chat_link.mint_token(id_a, false);
        {
            let mut run = dummy_run(false);
            run.bridge_token = Some(tok_a.clone());
            daemon.runs.lock().unwrap().insert(id_a, run);
        }
        let list_resp = bridge_call(
            daemon.bridge_addr(),
            &BridgeRequest {
                token: tok_a.clone(),
                op: BridgeOp::ListProjects,
            },
        );
        assert!(list_resp.ok, "{}", list_resp.text);
        let projects: Vec<serde_json::Value> = serde_json::from_str(&list_resp.text).unwrap();
        let pid_a = projects
            .iter()
            .find(|p| p["path"] == work_a.display().to_string())
            .expect("work_a listed")["project_id"]
            .as_str()
            .unwrap()
            .parse::<Uuid>()
            .unwrap();
        assert!(
            projects
                .iter()
                .any(|p| p["path"] == work_b.display().to_string())
        );

        // Unknown project_id is refused with error mentioning list_projects.
        let unknown = bridge_call(
            daemon.bridge_addr(),
            &BridgeRequest {
                token: tok_a,
                op: BridgeOp::CreateChat(sc_core::chat_link::CreateChat {
                    project_id: Uuid::new_v4(),
                    message: "hi".into(),
                    agent: None,
                    model: None,
                    effort: None,
                    workflow: None,
                    title: None,
                    wait_seconds: 0,
                }),
            },
        );
        assert!(!unknown.ok);
        assert!(unknown.text.contains("list_projects"), "{}", unknown.text);
        daemon.runs.lock().unwrap().clear();
        drop(daemon);

        // After daemon restart, agent-created chat `id_b` still cannot create chats.
        let restarted = Daemon::new(&data_dir, None).unwrap();
        let tok_b = restarted.chat_link.mint_token(id_b, false);
        {
            let mut run = dummy_run(false);
            run.bridge_token = Some(tok_b.clone());
            restarted.runs.lock().unwrap().insert(id_b, run);
        }
        let denied = bridge_call(
            restarted.bridge_addr(),
            &BridgeRequest {
                token: tok_b,
                op: BridgeOp::CreateChat(sc_core::chat_link::CreateChat {
                    project_id: pid_a,
                    message: "nested".into(),
                    agent: None,
                    model: None,
                    effort: None,
                    workflow: None,
                    title: None,
                    wait_seconds: 0,
                }),
            },
        );
        assert!(!denied.ok);
        assert_eq!(denied.text, sc_core::chat_link::CREATED_CHAT_LIMIT);
        restarted.runs.lock().unwrap().clear();
    }
}

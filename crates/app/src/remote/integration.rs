use super::*;
use crate::sync::Destination;
use sc_core::{Provider, Role, Target, config::Config};
use sc_store::{Store, sync::ServerStore};
use std::os::unix::fs::PermissionsExt;

const TOKEN: &str = "test-token";

fn serve(runtime: &tokio::runtime::Runtime, router: axum::Router) -> u16 {
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        port
    })
}

fn send(ws: &mut Socket, msg: ClientMsg) {
    ws.send(tungstenite::Message::Text(
        serde_json::to_string(&msg).unwrap().into(),
    ))
    .unwrap();
}

fn recv(ws: &mut Socket) -> ServerMsg {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        match ws.read() {
            Ok(tungstenite::Message::Text(text)) => return serde_json::from_str(&text).unwrap(),
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) => {}
            other => panic!("Unexpected daemon response: {other:?}"),
        }
    }
    panic!("Daemon timed out")
}

#[test]
fn phone_chat_reaches_another_desktop() {
    // Isolate the fake CLI override from all other tests in this process.
    if std::env::var_os("SC_TEST_PHONE_CHILD").is_none() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("claude");
        std::fs::write(&fake,r#"#!/bin/sh
IFS= read -r prompt || exit 1
echo '{"type":"system","subtype":"init","session_id":"conversation"}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"from VM"}]},"parent_tool_use_id":null}'
echo '{"type":"result","is_error":false,"usage":{}}'
"#).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "remote::integration::phone_chat_reaches_another_desktop",
                "--nocapture",
            ])
            .env("SC_TEST_PHONE_CHILD", "1")
            .env("SIMPLECODING_CLAUDE_PATH", fake)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let daemon = simplecoding_daemon::Daemon::new(dir.path(), None).unwrap();
    let daemon_port = serve(&rt, simplecoding_daemon::router(daemon, TOKEN));
    let sync_port = serve(
        &rt,
        simplecoding_server::router(ServerStore::in_memory().unwrap(), TOKEN),
    );
    let vm = RemoteTarget {
        name: "test".into(),
        ssh_host: "-".into(),
        daemon_port,
        sync_port,
        sync: true,
        token: Some(TOKEN.into()),
        identity_file: None,
        local_port: 0,
    };
    let config = Config {
        targets: vec![vm.clone()],
        token: Some("wrong".into()),
        server_url: Some("invalid".into()),
        ..Default::default()
    };
    let destination = Destination::from_config(&config).unwrap();
    let mut phone = connect_ws(daemon_port, TOKEN).unwrap();
    let store = Store::in_memory().unwrap();
    let second = Store::in_memory().unwrap();
    let id = Uuid::new_v4();
    let mut after = 0;
    for prompt in ["first", "again"] {
        send(
            &mut phone,
            ClientMsg::Start {
                run: RunSpec {
                    continue_on_reset: None,
                    session_id: id,
                    provider: Provider::Claude,
                    model: Some("sonnet".into()),
                    workdir: dir.path().display().to_string(),
                    prompt: prompt.into(),
                    resume: None,
                    yolo: true,
                    delegation: false,
                    effort: None,
                    instructions: None,
                    edits_only: false,
                    hidden: false,
                    mode: Default::default(),
                    images: Vec::new(),
                    attachments: Vec::new(),
                    account: None,
                },
            },
        );
        while !matches!(recv(&mut phone), ServerMsg::Done { .. }) {}
        let (mut desktop, _tunnel) = dial(&vm, TOKEN).unwrap();
        send(&mut desktop, ClientMsg::Sessions);
        let ServerMsg::Sessions { sessions, .. } = recv(&mut desktop) else {
            panic!("Expected sessions")
        };
        let info = &sessions[0];
        let attach = import::discover(&store, &vm.name, info, false)
            .unwrap()
            .unwrap();
        assert_eq!(
            attach,
            ClientMsg::Attach {
                session_id: id,
                after_seq: after
            }
        );
        send(&mut desktop, attach);
        let mut imports = import::Imports::default();
        loop {
            let (seq, out) = match recv(&mut desktop) {
                ServerMsg::Event { seq, event, .. } => (seq, RunOutput::Event(event)),
                ServerMsg::Done { seq, status, .. } => (seq, RunOutput::Exit(status)),
                other => panic!("{other:?}"),
            };
            if imports.accept(&store, &vm.name, id, seq, out).unwrap() == import::Accepted::Done {
                break;
            }
        }
        after = info.last_seq;
        assert_eq!(stored_seq(&store, id).unwrap(), after);
        assert!(
            import::discover(&store, &vm.name, info, false)
                .unwrap()
                .is_none()
        );
        let s = store.session(id).unwrap().unwrap();
        assert_eq!(s.leader, Provider::Claude);
        assert_eq!(s.model.as_deref(), Some("sonnet"));
        assert_eq!(s.conversation_id.as_deref(), Some("conversation"));
        assert_eq!(s.title, "first");
        assert!(s.yolo);
        assert_eq!(
            s.target,
            Target::Remote {
                name: "test".into()
            }
        );
        assert_eq!(store.projects().unwrap().len(), 1);
        assert!(destination.sync(&store).unwrap().pushed > 0);
        assert!(destination.sync(&second).unwrap().pulled > 0);
        assert_eq!(second.messages(id).unwrap(), store.messages(id).unwrap());
    }
    let messages = second.messages(id).unwrap();
    let chat: Vec<_> = messages
        .iter()
        .filter(|m| m.role != Role::Info)
        .map(|m| (m.role, m.body.as_str()))
        .collect();
    assert_eq!(
        chat,
        [
            (Role::User, "first"),
            (Role::Assistant, "from VM"),
            (Role::User, "again"),
            (Role::Assistant, "from VM")
        ]
    );
}

/// Test-only desktop with one local Claude chat. Run in its own process so
/// adapter discovery and the fixture database are isolated from the real app.
#[test]
#[ignore = "started by computer_chat_roundtrip and Android CI"]
fn computer_host() {
    use crate::chat::Transcript;
    use sc_core::{Project, Session};
    let dir = std::path::PathBuf::from(std::env::var_os("SC_HOST_DIR").unwrap());
    let store = Store::open(&dir.join("desktop.db")).unwrap();
    let p = Project::new(dir.to_str().unwrap(), Target::Local);
    store.upsert_project(&p).unwrap();
    let mut s = Session::new(&p, Provider::Claude);
    s.title = "Desktop test".into();
    s.conversation_id = Some("c1".into());
    store.upsert_session(&s).unwrap();
    let mut transcript = Transcript::new(s.id);
    store
        .add_message(&transcript.prompt(None, "Desktop history"))
        .unwrap();
    let vm = RemoteTarget {
        name: "CI".into(),
        ssh_host: "-".into(),
        identity_file: None,
        daemon_port: std::env::var("SC_HOST_PORT").unwrap().parse().unwrap(),
        sync: false,
        sync_port: 0,
        local_port: 0,
        token: None,
    };
    let (mut ws, _tunnel) = dial(&vm, &std::env::var("SIMPLECODING_TOKEN").unwrap()).unwrap();
    let mut relay = relay::Relay::default();
    let caps = relay::capabilities(
        std::slice::from_ref(&p),
        &Default::default(),
        false,
        false,
        false,
        &Provider::ALL,
    );
    send(&mut ws, relay::registration(&store, caps.clone()).unwrap());
    send(
        &mut ws,
        ClientMsg::ComputerSessions {
            sessions: relay::sessions(&store.sessions().unwrap(), &store.owned_sessions().unwrap()),
        },
    );
    loop {
        let msg = match ws.read() {
            Ok(tungstenite::Message::Text(text)) => serde_json::from_str(&text).unwrap(),
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            _ => return,
        };
        let (request_id, id, action) = if let ServerMsg::ComputerNewChat { request_id, chat } = msg
        {
            s = match relay::prepare_session(&store, &caps, &Default::default(), false, &chat) {
                Ok(s) => s,
                Err(message) => {
                    send(
                        &mut ws,
                        ClientMsg::ComputerError {
                            request_id,
                            message: message.into(),
                        },
                    );
                    continue;
                }
            };
            s.title = crate::app::title_from(&chat.text);
            store.upsert_session(&s).unwrap();
            transcript = Transcript::new(s.id);
            send(
                &mut ws,
                ClientMsg::ComputerChatCreated {
                    request_id,
                    session: relay::sessions(std::slice::from_ref(&s), &[s.id].into()).remove(0),
                },
            );
            send(
                &mut ws,
                ClientMsg::ComputerSessions {
                    sessions: relay::sessions(
                        &store.sessions().unwrap(),
                        &store.owned_sessions().unwrap(),
                    ),
                },
            );
            (request_id, s.id, Action::Send(chat.text, Vec::new()))
        } else if let Some(req) = relay::request(msg) {
            req
        } else {
            continue;
        };
        if let Err(message) = relay::validate(
            store.session(id).unwrap().as_ref(),
            store.owned_sessions().unwrap().contains(&id),
            false,
            false,
            &action,
            &Default::default(),
        ) {
            send(
                &mut ws,
                ClientMsg::ComputerError {
                    request_id,
                    message: message.into(),
                },
            );
            continue;
        }
        assert_eq!(id, s.id);
        relay.watch(id);
        match action {
            Action::Open { .. } => send(&mut ws, relay::history(request_id, &s, &transcript)),
            Action::Send(text, _) => {
                store.add_message(&transcript.prompt(None, &text)).unwrap();
                send(
                    &mut ws,
                    relay
                        .output(
                            id,
                            &RunOutput::Event(AgentEvent::User {
                                sender: None,
                                during_work: false,
                                text: text.clone(),
                            }),
                        )
                        .unwrap(),
                );
                let spec = relay::turn(&s, text, crate::workflow::instructions(None));
                let (cmd, parser) = sc_adapters::prepare(&spec, None).unwrap();
                let (tx, rx) = mpsc::channel();
                let _run = sc_adapters::process::spawn(cmd, parser, move |out| {
                    let _ = tx.send(out);
                })
                .unwrap();
                for out in rx {
                    let messages = match &out {
                        RunOutput::Event(e) => transcript.apply(e),
                        RunOutput::Delivered(_) => Vec::new(),
                        RunOutput::Exit(status) => transcript.finish(*status),
                    };
                    for m in messages {
                        store.add_message(&m).unwrap();
                    }
                    send(&mut ws, relay.output(id, &out).unwrap());
                    if matches!(out, RunOutput::Exit(_)) {
                        break;
                    }
                }
            }
            Action::Archive(archived) => {
                store.update_session(id, |s| s.archived = archived).unwrap();
                send(
                    &mut ws,
                    ClientMsg::ComputerSessions {
                        sessions: relay::sessions(
                            &store.sessions().unwrap(),
                            &store.owned_sessions().unwrap(),
                        ),
                    },
                );
            }
            Action::Answer(_)
            | Action::Cancel
            | Action::Enqueue(..)
            | Action::Remove(_)
            | Action::SendNow(_)
            | Action::Delete
            | Action::Settings(_) => {}
        }
    }
}

#[test]
fn computer_chat_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let daemon = simplecoding_daemon::Daemon::new(dir.path(), None).unwrap();
    let port = serve(&rt, simplecoding_daemon::router(daemon.clone(), TOKEN));
    let mut phone = connect_ws(port, TOKEN).unwrap();
    send(&mut phone, ClientMsg::ListComputers);
    assert!(matches!(recv(&mut phone),ServerMsg::Computers{computers} if computers.is_empty()));
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "remote::integration::computer_host",
            "--nocapture",
        ])
        .env("SC_HOST_DIR", dir.path())
        .env("SC_HOST_PORT", port.to_string())
        .env("SIMPLECODING_TOKEN", TOKEN)
        .env(
            "SIMPLECODING_CLAUDE_PATH",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../.github/android-e2e/claude"
            ),
        )
        .env_remove("CLAUDE_LOG")
        .spawn()
        .unwrap();
    let ServerMsg::Computers { computers } = recv(&mut phone) else {
        panic!()
    };
    let computer_id = computers[0].computer_id;
    assert!(computers[0].online);
    let ServerMsg::ComputerSessions { sessions, .. } = recv(&mut phone) else {
        panic!()
    };
    let session_id = sessions[0].session_id;
    send(
        &mut phone,
        ClientMsg::ComputerOpen {
            computer_id,
            session_id,
        },
    );
    assert!(
        matches!(recv(&mut phone),ServerMsg::ComputerHistory{items,..} if items[0].text=="Desktop history")
    );
    send(
        &mut phone,
        ClientMsg::ComputerSend {
            computer_id,
            session_id,
            text: "hello".into(),
            attachments: Vec::new(),
        },
    );
    let mut reply = false;
    loop {
        match recv(&mut phone) {
            ServerMsg::ComputerEvent {
                event: AgentEvent::Text { text },
                ..
            } => reply = text == "Echo: hello",
            ServerMsg::ComputerDone { status, .. } => {
                assert_eq!(status, sc_core::RunStatus::Done);
                break;
            }
            _ => {}
        }
    }
    assert!(reply);
    let db = Store::open(&dir.path().join("desktop.db")).unwrap();
    let messages = db.messages(session_id).unwrap();
    for (role, text) in [(Role::User, "hello"), (Role::Assistant, "Echo: hello")] {
        assert!(messages.iter().any(|m| m.role == role && m.body == text));
    }
    let project_id = computers[0].capabilities.projects[0].project_id;
    let create = |yolo| ClientMsg::ComputerNewChat {
        computer_id,
        chat: sc_core::protocol::NewComputerChat {
            project_id,
            provider: Provider::Claude,
            model: None,
            workflow: None,
            effort: None,
            yolo,
            mode: Default::default(),
            text: "first turn".into(),
        },
    };
    send(&mut phone, create(true));
    assert!(
        matches!(recv(&mut phone),ServerMsg::Error{message} if message.contains("Allow Full access"))
    );
    send(&mut phone, create(false));
    let ServerMsg::ComputerChatCreated { session, .. } = recv(&mut phone) else {
        panic!()
    };
    assert_ne!(session.session_id, session_id);
    assert_eq!(session.title, "first turn");
    send(
        &mut phone,
        ClientMsg::ComputerOpen {
            computer_id,
            session_id: session.session_id,
        },
    );
    assert!(
        matches!(recv(&mut phone),ServerMsg::ComputerSessions{sessions,..} if sessions.len()==2)
    );
    // The hub subscribes immediately. The host can still be finishing
    // the first turn when the open request reaches its socket.
    loop {
        match recv(&mut phone) {
            ServerMsg::ComputerHistory {
                session_id, items, ..
            } => {
                assert_eq!(session_id, session.session_id);
                assert!(items.iter().any(|i| i.text == "Echo: first turn"));
                break;
            }
            ServerMsg::ComputerEvent { session_id, .. }
            | ServerMsg::ComputerDone { session_id, .. } => {
                assert_eq!(session_id, session.session_id)
            }
            other => panic!("Unexpected reply: {other:?}"),
        }
    }
    assert_eq!(
        db.session(session.session_id).unwrap().unwrap().project_id,
        project_id
    );
    assert!(daemon.running().is_empty());
    child.kill().unwrap();
    child.wait().unwrap();
}

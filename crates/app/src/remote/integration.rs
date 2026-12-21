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
                },
            },
        );
        while !matches!(recv(&mut phone), ServerMsg::Done { .. }) {}
        let (mut desktop, _tunnel) = dial(&vm, TOKEN).unwrap();
        send(&mut desktop, ClientMsg::Sessions);
        let ServerMsg::Sessions { sessions } = recv(&mut desktop) else {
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
            if imports.accept(&store, &vm.name, id, seq, out).unwrap() {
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

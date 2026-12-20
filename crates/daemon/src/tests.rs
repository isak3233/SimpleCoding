use super::*;
use sc_core::Provider;
use std::net::TcpStream;
use tungstenite::client::IntoClientRequest;
use tungstenite::{WebSocket as Client, stream::MaybeTlsStream};

const FAKE_CLAUDE: &str = r#"#!/bin/sh
case "$*" in *SOV*) sleep 30;; esac
echo '{"type":"system","subtype":"init","session_id":"c1"}'
echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"hej"}},"parent_tool_use_id":null}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"hej från VM"}]},"parent_tool_use_id":null}'
echo '{"type":"result","is_error":false,"usage":{}}'
"#;

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("sc-daemon-{name}-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// Startar en daemon på en ledig port med en falsk `claude`. Returnerar adressen.
fn start_daemon() -> String {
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
        // Säkert: sätts en gång innan någon annan tråd läser den.
        unsafe { std::env::set_var("SIMPLECODING_CLAUDE_PATH", &fake) };
    });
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
        1,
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

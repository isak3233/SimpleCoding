//! Körning på en VM via `simplecoding-daemon` och en SSH-tunnel (SPEC avsnitt 9).
//!
//! Appen startar själv `ssh -N -L <lokal port>:127.0.0.1:<daemonport> <värd>` och pratar
//! WebSocket med daemonen genom tunneln. Med `ssh_host = "-"` ansluter appen direkt till
//! `127.0.0.1:<daemonport>` (när daemonen kör på samma dator, t.ex. för test).

use crate::app::{App, post};
use sc_adapters::process::RunOutput;
use sc_core::config::RemoteTarget;
use sc_core::protocol::{ClientMsg, RunSpec, ServerMsg};
use std::collections::HashMap;
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use uuid::Uuid;

/// En öppen anslutning till en daemon.
pub struct Connection {
    tx: mpsc::Sender<ClientMsg>,
    tunnel: Option<Child>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(mut c) = self.tunnel.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[derive(Default)]
pub struct Remotes {
    connections: HashMap<String, Connection>,
}

/// Handtag för en körning på VM:en.
pub struct RemoteRun {
    session_id: Uuid,
    tx: mpsc::Sender<ClientMsg>,
}

impl RemoteRun {
    pub fn cancel(&self) {
        let _ = self.tx.send(ClientMsg::Cancel {
            session_id: self.session_id,
        });
    }
}

fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

/// Startar SSH-tunneln och väntar tills porten svarar.
fn open_tunnel(t: &RemoteTarget) -> Result<(u16, Option<Child>), String> {
    if t.ssh_host == "-" {
        return Ok((t.daemon_port, None));
    }
    let port = if t.local_port != 0 {
        t.local_port
    } else {
        free_port().map_err(|e| e.to_string())?
    };
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-N",
        "-o",
        "ExitOnForwardFailure=yes",
        "-o",
        "BatchMode=yes",
        "-o",
        "ServerAliveInterval=30",
        "-L",
        &format!("{port}:127.0.0.1:{}", t.daemon_port),
        &t.ssh_host,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    sc_adapters::process::hide_console(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Kunde inte starta ssh: {e}"))?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if let Ok(Some(status)) = child.try_wait() {
            let mut err = String::new();
            if let Some(mut e) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut e, &mut err);
            }
            return Err(format!(
                "SSH-tunneln till {} stängdes ({status}): {}",
                t.ssh_host,
                err.trim()
            ));
        }
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Ok((port, Some(child)));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = child.kill();
    Err(format!(
        "SSH-tunneln till {} svarade inte inom 20 s",
        t.ssh_host
    ))
}

type Socket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>;

fn connect_ws(port: u16, token: &str) -> Result<Socket, String> {
    let mut req = format!("ws://127.0.0.1:{port}/ws")
        .into_client_request()
        .map_err(|e| e.to_string())?;
    req.headers_mut().insert(
        "Authorization",
        format!("Bearer {token}")
            .parse()
            .map_err(|_| "ogiltig token".to_string())?,
    );
    let (ws, _) = tungstenite::connect(req).map_err(|e| match e {
        tungstenite::Error::Http(r) if r.status() == 401 => {
            "Daemonen nekade token (401). Samma token måste finnas i båda config.toml.".to_string()
        }
        e => format!("Kunde inte ansluta till daemonen: {e}"),
    })?;
    if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
    }
    Ok(ws)
}

fn seq_key(id: Uuid) -> String {
    format!("remote_seq:{id}")
}

/// Läser från daemonen och skickar köade meddelanden, tills anslutningen bryts.
fn pump(mut ws: Socket, rx: mpsc::Receiver<ClientMsg>, target: String) {
    loop {
        loop {
            match rx.try_recv() {
                Ok(msg) => {
                    let text = serde_json::to_string(&msg).unwrap_or_default();
                    if ws.send(tungstenite::Message::Text(text.into())).is_err() {
                        return lost(target, "kunde inte skicka");
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = ws.close(None);
                    return;
                }
            }
        }
        match ws.read() {
            Ok(tungstenite::Message::Text(t)) => {
                if let Ok(msg) = serde_json::from_str::<ServerMsg>(&t) {
                    post(move |app| handle(app, msg));
                }
            }
            Ok(tungstenite::Message::Close(_)) => return lost(target, "daemonen stängde"),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return lost(target, &e.to_string()),
        }
    }
}

fn lost(target: String, why: &str) {
    let why = why.to_string();
    post(move |app| {
        app.remote.connections.remove(&target);
        app.status(format!(
            "Anslutningen till VM:en {target} bröts ({why}). Körningar där fortsätter; skicka igen eller starta om appen för att koppla på."
        ));
    });
}

fn handle(app: &mut App, msg: ServerMsg) {
    match msg {
        ServerMsg::Event {
            session_id,
            seq,
            event,
        } => {
            let _ = app.store.set_meta(&seq_key(session_id), &seq.to_string());
            app.remote_event(session_id, RunOutput::Event(event));
        }
        ServerMsg::Done {
            session_id,
            seq,
            status,
        } => {
            let _ = app.store.set_meta(&seq_key(session_id), &seq.to_string());
            if app.has_run(session_id) {
                app.remote_event(session_id, RunOutput::Exit(status));
            }
        }
        ServerMsg::Task { task } => {
            // Uppgiften refererar till en session som finns lokalt.
            let _ = app.store.upsert_task(&task);
            app.show_tasks();
        }
        ServerMsg::Running { .. } => {}
        ServerMsg::Error { message } => app.status(format!("Daemonen: {message}")),
    }
}

/// Hämtar (eller öppnar) anslutningen till en VM.
fn connection(app: &mut App, name: &str) -> Result<mpsc::Sender<ClientMsg>, String> {
    if let Some(c) = app.remote.connections.get(name) {
        return Ok(c.tx.clone());
    }
    let target = app
        .config
        .target(name)
        .cloned()
        .ok_or_else(|| format!("VM:en {name} finns inte i inställningarna."))?;
    let token = target
        .token
        .clone()
        .or_else(|| app.config.token.clone())
        .ok_or("Ingen token i inställningarna (samma som i daemonens config.toml).")?;
    app.status(format!("Ansluter till {name}…"));
    let (port, tunnel) = open_tunnel(&target)?;
    let ws = connect_ws(port, &token)?;
    let (tx, rx) = mpsc::channel();
    let target_name = name.to_string();
    std::thread::spawn(move || pump(ws, rx, target_name));
    app.remote.connections.insert(
        name.into(),
        Connection {
            tx: tx.clone(),
            tunnel,
        },
    );
    app.status("");
    Ok(tx)
}

pub fn start(app: &mut App, name: &str, run: RunSpec) -> Result<RemoteRun, String> {
    let tx = connection(app, name)?;
    let session_id = run.session_id;
    tx.send(ClientMsg::Start { run })
        .map_err(|_| "Anslutningen till daemonen är stängd.".to_string())?;
    Ok(RemoteRun { session_id, tx })
}

/// Kopplar på körningar som pågick på en VM när appen stängdes.
pub fn reattach(app: &mut App) {
    let running: Vec<(Uuid, String)> = app
        .sessions()
        .iter()
        .filter(|s| s.status == sc_core::RunStatus::Running)
        .filter_map(|s| match &s.target {
            sc_core::Target::Remote { name } => Some((s.id, name.clone())),
            _ => None,
        })
        .collect();
    for (id, name) in running {
        match connection(app, &name) {
            Ok(tx) => {
                let after_seq = app
                    .store
                    .meta(&seq_key(id))
                    .ok()
                    .flatten()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let _ = tx.send(ClientMsg::Attach {
                    session_id: id,
                    after_seq,
                });
                app.attach_remote(id, RemoteRun { session_id: id, tx });
            }
            Err(e) => app.status(e),
        }
    }
}

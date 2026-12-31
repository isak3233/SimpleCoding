//! Körning på en VM via `simplecoding-daemon` och en SSH-tunnel (SPEC avsnitt 9).
//!
//! Appen startar själv `ssh -N -L <lokal port>:127.0.0.1:<daemonport> <värd>` och pratar
//! WebSocket med daemonen genom tunneln. Med `ssh_host = "-"` ansluter appen direkt till
//! `127.0.0.1:<daemonport>` (när daemonen kör på samma dator, t.ex. för test).

mod import;
pub(crate) mod notes_sync;
pub(crate) mod outbox;
pub(crate) mod rules_sync;
pub(crate) mod workflow_sync;
use crate::activity;
use crate::app::{App, post};
use crate::relay::{self, Action};
use sc_adapters::process::RunOutput;
use sc_core::config::RemoteTarget;
use sc_core::protocol::{ClientMsg, RunSpec, ServerMsg};
use sc_core::{AgentEvent, RunMode};
use std::collections::{HashMap, HashSet};
use std::net::TcpStream;
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use uuid::Uuid;

/// En öppen anslutning till en daemon.
pub struct Connection {
    tx: mpsc::Sender<ClientMsg>,
    _tunnel: Tunnel,
    id: Uuid,
    last_poll: Instant,
    imports: import::Imports,
    replay_through: HashMap<Uuid, u64>,
    following: HashSet<Uuid>,
    checked_tasks: HashSet<Uuid>,
    relay: relay::Relay,
    /// Turer startade med `StartPlan`, ifall daemonen är för gammal för det.
    plan_starts: HashSet<Uuid>,
    /// Daemonen känner inte till körlägen.
    lacks_plan: bool,
    /// En kö har kommit, så daemonens ålder är känd.
    queue_seen: bool,
    /// Skickade `SetSettings` utan svar.
    unsaved: HashMap<Uuid, u32>,
    /// Daemonen känner inte till `SetSettings`.
    lacks_settings: bool,
    /// Första chattlistan har kommit.
    listed: bool,
    /// Chattar med väntande godkännande att notisa om när historiken har kommit, och de
    /// godkännanden som appen redan kände till.
    pending_notice: HashMap<Uuid, Vec<String>>,
    /// Meddelanden i utkorgen som skickas igen när chattens kö har kommit.
    resend: HashMap<Uuid, Vec<Uuid>>,
    /// Raderade chattar som VM:en redan ombetts ta bort.
    delete_sent: HashSet<Uuid>,
    /// Daemonen kan inte radera chattar.
    lacks_delete: bool,
    /// Rapporterna om hur länge datorn stått orörd.
    activity: activity::Reporter,
    /// Daemonen känner inte till `computer_push`.
    lacks_computer_push: bool,
    /// Öppnade hjälpagenter vars historik inte kommit än: har något kommit?
    helper_waiting: HashMap<Uuid, bool>,
    /// Att agenttjänsten är för gammal har sagts.
    told_helpers: bool,
    wf: workflow_sync::State,
    rules: rules_sync::State,
    notes: notes_sync::State,
    /// Senaste `ServerMsg::Sessions`-snapshot från denna VM (för bl.a. `list_chats`).
    can_create_chat: bool,
    remote_sessions: HashMap<Uuid, sc_core::protocol::SessionInfo>,
}

impl Connection {
    fn await_approval(&mut self, store: &sc_store::Store, id: Uuid) {
        self.pending_notice.entry(id).or_insert_with(|| {
            let card = store.approval_card(id).unwrap_or_default();
            card.pending.into_iter().map(|r| r.id).collect()
        });
    }
}

pub struct Tunnel {
    pub port: u16,
    child: Option<Child>,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[derive(Default)]
pub struct Remotes {
    connections: HashMap<String, Connection>,
    started: HashSet<Uuid>,
    reconnect: HashMap<String, Instant>,
    connecting: HashSet<String>,
    imported: bool,
    refresh: bool,
    /// VM:ar vars gamla agenttjänst redan har nämnts.
    told_delete: HashSet<String>,
    /// Senaste svaren från VM:arna: (VM, mapp) och chat.
    pub folder_trust: HashMap<(String, String), FolderTrust>,
    pub allowed_tools: HashMap<Uuid, Vec<String>>,
    /// Pågående chat-till-chat-anrop (Local → VM) som väntar på `ServerMsg::ChatReply`.
    pub(crate) pending_chat_replies: HashMap<Uuid, (String, mpsc::Sender<(bool, String)>)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FolderTrust {
    /// Mappen har egna Claude-inställningar (hooks, MCP-servrar).
    pub has_settings: bool,
    pub trusted: bool,
}

fn check_create_support(name: &str, supported: Option<bool>) -> Result<(), String> {
    match supported {
        None => Err(format!("VM {name} is not connected.")),
        Some(false) => Err("Update the agent service on the VM to create chats there.".into()),
        Some(true) => Ok(()),
    }
}

impl Remotes {
    /// Stänger anslutningen (t.ex. efter att daemonen startats om), så att nästa körning
    /// ansluter på nytt.
    pub fn forget(&mut self, name: &str) {
        self.connections.remove(name);
        self.reconnect.remove(name);
        self.fail_pending_chat_replies(name, &format!("Connection to VM {name} was closed."));
    }

    pub fn is_connected(&self, name: &str) -> bool {
        self.connections.contains_key(name)
    }

    /// Anslutningen har brutits eller misslyckats och har inte kommit tillbaka.
    pub fn is_unreachable(&self, name: &str) -> bool {
        !self.is_connected(name) && self.reconnect.contains_key(name)
    }

    /// `false` om det inte finns någon anslutning att skicka på.
    pub(crate) fn send(&self, name: &str, msg: ClientMsg) -> bool {
        self.connections
            .get(name)
            .is_some_and(|c| c.tx.send(msg).is_ok())
    }

    /// Känner VM:ens agenttjänst till "Continue when usage resets"? Före första svaret
    /// antas det.
    pub fn supports_continue(&self, name: &str, id: Uuid) -> bool {
        self.connections.get(name).is_none_or(|c| {
            !c.lacks_settings
                && c.remote_sessions.get(&id).map_or_else(
                    || {
                        c.remote_sessions
                            .values()
                            .all(|i| i.continue_on_reset.is_some())
                    },
                    |i| i.continue_on_reset.is_some(),
                )
        })
    }

    pub(crate) fn check_create_chat(&self, name: &str) -> Result<(), String> {
        check_create_support(name, self.connections.get(name).map(|c| c.can_create_chat))
    }

    pub fn remote_session_info(
        &self,
        name: &str,
        id: Uuid,
    ) -> Option<&sc_core::protocol::SessionInfo> {
        self.connections
            .get(name)
            .and_then(|c| c.remote_sessions.get(&id))
    }

    pub(crate) fn fail_pending_chat_replies(&mut self, name: &str, reason: &str) {
        let mut failed = Vec::new();
        self.pending_chat_replies.retain(|_, (vm, tx)| {
            if vm == name {
                failed.push(tx.clone());
                false
            } else {
                true
            }
        });
        for tx in failed {
            let _ = tx.send((false, reason.to_string()));
        }
    }

    pub(crate) fn send_chat_if_connected(
        &mut self,
        name: &str,
        request_id: Uuid,
        msg: &ClientMsg,
    ) -> Option<mpsc::Receiver<(bool, String)>> {
        let c = self.connections.get(name)?;
        let (tx, rx) = mpsc::channel();
        if c.tx.send(msg.clone()).is_err() {
            return None;
        }
        self.pending_chat_replies
            .insert(request_id, (name.to_string(), tx));
        Some(rx)
    }

    /// Är händelsen äldre än anslutningen (uppspelad historik)? `None` = lokal körning.
    pub fn replayed(&self, id: Uuid, seq: Option<u64>) -> bool {
        seq.is_some_and(|seq| {
            self.connections
                .values()
                .any(|c| c.replay_through.get(&id).is_some_and(|last| seq <= *last))
        })
    }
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
            wakeup_only: false,
        });
    }
}

fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

/// Visas när VM:ens agenttjänst är för gammal för plan-läget.
pub const NO_PLAN: &str = "Update the agent service on the VM to use plan mode.";

/// Visas när VM:ens agenttjänst inte kan byta inställningar under en körning.
pub const NO_SETTINGS: &str = "Update the agent service on the VM to change settings during a run.";

/// Har VM:en inte bekräftat ett byte av modell, nivå, workflow eller Full access? Värdet
/// är "w" om workflowet är med.
fn settings_key(id: Uuid) -> String {
    format!("vm_settings:{id}")
}

fn unsaved_settings(app: &App, id: Uuid) -> Option<String> {
    let value = app.store.meta(&settings_key(id)).ok().flatten();
    value.filter(|v| !v.is_empty())
}

fn settings_saved(app: &mut App, id: Uuid) {
    if unsaved_settings(app, id).is_some()
        && let Err(e) = app.store.set_meta(&settings_key(id), "")
    {
        app.status(e.to_string());
    }
}

/// Ett byte som gäller köade meddelanden. Går det inte att skicka nu görs det vid nästa
/// anslutning.
pub fn settings_changed(app: &mut App, name: &str, id: Uuid, workflow: bool) {
    mark_unsaved(app, id, if workflow { "w" } else { "" });
    send_settings(app, name, id);
}

/// "Continue when usage resets" ändrades: VM:en schemalägger, så den ska få det direkt.
pub fn continue_changed(app: &mut App, name: &str, id: Uuid) {
    mark_unsaved(app, id, "c");
    if let Err(e) = connection(app, name) {
        app.status(format!(
            "{e} The change is sent when the VM can be reached."
        ));
    }
    send_settings(app, name, id);
}

/// Värdet är flaggor: "w" = workflowet är med, "c" = "Continue when usage resets".
fn mark_unsaved(app: &mut App, id: Uuid, flag: &str) {
    let mut value = unsaved_settings(app, id).unwrap_or_else(|| "1".into());
    if !value.contains(flag) {
        value.push_str(flag);
    }
    if let Err(e) = app.store.set_meta(&settings_key(id), &value) {
        app.status(e.to_string());
    }
}

fn send_settings(app: &mut App, name: &str, id: Uuid) {
    let Some(value) = unsaved_settings(app, id) else {
        return;
    };
    let Ok(Some(s)) = app.store.session(id) else {
        return;
    };
    let settings = sc_core::protocol::ChatSettings {
        model: Some(s.model.unwrap_or_default()),
        effort: Some(s.effort.unwrap_or_default()),
        yolo: Some(s.yolo),
        workflow: value.contains('w').then(|| s.workflow.unwrap_or_default()),
        mode: None,
        continue_on_reset: value.contains('c').then_some(s.continue_on_reset),
    };
    if let Some(c) = app.remote.connections.get_mut(name) {
        let msg = ClientMsg::SetSettings {
            session_id: id,
            settings,
        };
        if c.tx.send(msg).is_ok() {
            *c.unsaved.entry(id).or_default() += 1;
        }
    }
}

/// Har VM:en vägrat `SetSettings` för ett byte i chatten?
pub fn settings_refused(app: &App, name: &str, id: Uuid) -> bool {
    unsaved_settings(app, id).is_some()
        && app
            .remote
            .connections
            .get(name)
            .is_some_and(|c| c.lacks_settings)
}

/// Har VM:en vägrat ett meddelande om körlägen?
pub fn lacks_plan(app: &App, name: &str) -> bool {
    app.remote
        .connections
        .get(name)
        .is_some_and(|c| c.lacks_plan)
}

/// En äldre daemon startade inte turerna. Utan detta skulle chattarna stå som körande.
fn plan_rejected(app: &mut App, name: &str) {
    let Some(c) = app.remote.connections.get_mut(name) else {
        return;
    };
    c.lacks_plan = true;
    let rejected = std::mem::take(&mut c.plan_starts);
    for id in &rejected {
        c.following.remove(id);
        app.remote.started.remove(id);
    }
    for id in rejected {
        if app.has_run(id) {
            app.on_output(
                id,
                RunOutput::Event(AgentEvent::Error {
                    quota: false,
                    message: NO_PLAN.into(),
                }),
            );
            app.on_output(id, RunOutput::Exit(sc_core::RunStatus::Error));
        }
    }
}

/// Startar SSH-tunneln och väntar tills porten svarar.
pub fn open_tunnel(t: &RemoteTarget, local: u16, remote: u16) -> Result<Tunnel, String> {
    if t.ssh_host == "-" {
        return Ok(Tunnel {
            port: remote,
            child: None,
        });
    }
    let port = if local != 0 {
        local
    } else {
        free_port().map_err(|e| e.to_string())?
    };
    let mut cmd = tunnel_command(t, port, remote)?;
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start ssh: {e}"))?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if let Ok(Some(status)) = child.try_wait() {
            let mut err = String::new();
            if let Some(mut e) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut e, &mut err);
            }
            return Err(format!(
                "SSH tunnel to {} closed ({status}): {}",
                t.ssh_host,
                err.trim()
            ));
        }
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Ok(Tunnel {
                port,
                child: Some(child),
            });
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(format!(
        "SSH tunnel to {} timed out after 20 seconds",
        t.ssh_host
    ))
}

fn tunnel_command(
    t: &RemoteTarget,
    port: u16,
    remote: u16,
) -> Result<std::process::Command, String> {
    let mut cmd = crate::vm_setup::command(t)?;
    cmd.args([
        "-N",
        "-o",
        "ExitOnForwardFailure=yes",
        "-o",
        "BatchMode=yes",
        "-o",
        "ServerAliveInterval=30",
        "-L",
        &format!("127.0.0.1:{port}:127.0.0.1:{remote}"),
        "--",
        &t.ssh_host,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    Ok(cmd)
}

/// Installationen lämnar ut daemonens token även om den redan är installerad.
const FIX_TOKEN: &str = "Open Settings, edit the VM and click Install or update on VM.";

pub(crate) type Socket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>;

pub(crate) fn connect_ws(port: u16, token: &str) -> Result<Socket, String> {
    let mut req = format!("ws://127.0.0.1:{port}/ws")
        .into_client_request()
        .map_err(|e| e.to_string())?;
    req.headers_mut()
        .insert("x-simplecoding-client", "desktop".parse().unwrap());
    req.headers_mut().insert(
        "Authorization",
        format!("Bearer {token}")
            .parse()
            .map_err(|_| "invalid token".to_string())?,
    );
    let stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("Could not connect to daemon: {e}"))?;
    let timeout = Some(Duration::from_secs(15));
    stream
        .set_read_timeout(timeout)
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(timeout)
        .map_err(|e| e.to_string())?;
    let (ws, _) = tungstenite::client(req, tungstenite::stream::MaybeTlsStream::Plain(stream))
        .map_err(|e| match e {
            tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))
                if r.status() == 401 =>
            {
                format!("Daemon rejected token (401). {FIX_TOKEN}")
            }
            e => format!("Could not connect to daemon: {e}"),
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
fn pump(mut ws: Socket, rx: mpsc::Receiver<ClientMsg>, target: String, id: Uuid) {
    loop {
        loop {
            match rx.try_recv() {
                Ok(msg) => {
                    let text = serde_json::to_string(&msg).unwrap_or_default();
                    if ws.send(tungstenite::Message::Text(text.into())).is_err() {
                        return lost(target, id, "send failed");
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
                    let name = target.clone();
                    post(move |app| {
                        if app
                            .remote
                            .connections
                            .get(&name)
                            .is_some_and(|c| c.id == id)
                        {
                            handle(app, &name, msg);
                        }
                    });
                }
            }
            Ok(tungstenite::Message::Close(_)) => {
                return lost(target, id, "daemon closed the connection");
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return lost(target, id, &e.to_string()),
        }
    }
}

fn lost(target: String, id: Uuid, why: &str) {
    let why = why.to_string();
    post(move |app| {
        if app
            .remote
            .connections
            .get(&target)
            .is_some_and(|c| c.id == id)
        {
            if editing_vm(app, &target) {
                app.window.set_vm_update_enabled(false);
                app.window.set_vm_update_supported(false);
            }
            app.remote.connections.remove(&target);
            app.remote.reconnect.insert(target.clone(), Instant::now());
            app.remote.fail_pending_chat_replies(
                &target,
                &format!("Disconnected from VM {target} ({why})."),
            );
            app.status(format!(
                "Disconnected from VM {target} ({why}). Will reconnect."
            ));
        }
    });
}

fn dial(t: &RemoteTarget, token: &str) -> Result<(Socket, Tunnel), String> {
    let tunnel = open_tunnel(t, t.local_port, t.daemon_port)?;
    Ok((connect_ws(tunnel.port, token)?, tunnel))
}

pub(crate) fn dial_params(app: &App, name: &str) -> Result<(RemoteTarget, String), String> {
    let target = app
        .config
        .target(name)
        .cloned()
        .ok_or_else(|| format!("VM {name} is missing from settings."))?;
    let token = target
        .token
        .clone()
        .or_else(|| app.config.token.clone())
        .ok_or_else(|| format!("VM {name} has no daemon token. {FIX_TOKEN}"))?;
    Ok((target, token))
}

pub(crate) fn dial_for_chat(
    target: &RemoteTarget,
    token: &str,
) -> Result<(Socket, Tunnel), String> {
    dial(target, token)
}

pub(crate) fn finish_chat_connect(
    app: &mut App,
    name: &str,
    pair: (Socket, Tunnel),
    request_id: Uuid,
    msg: ClientMsg,
) -> Result<mpsc::Receiver<(bool, String)>, String> {
    if !app.remote.connections.contains_key(name) {
        register(app, name, pair);
    }
    app.remote
        .send_chat_if_connected(name, request_id, &msg)
        .ok_or_else(|| format!("Daemon connection to {name} closed."))
}

fn register(app: &mut App, name: &str, (ws, tunnel): (Socket, Tunnel)) -> mpsc::Sender<ClientMsg> {
    let (tx, rx) = mpsc::channel();
    let target = name.to_string();
    let id = Uuid::new_v4();
    std::thread::spawn(move || pump(ws, rx, target, id));
    connected(app, name, tx.clone(), tunnel, id);
    tx
}

pub(crate) fn show_update(w: &crate::MainWindow, status: &sc_core::protocol::UpdateStatus) {
    w.set_vm_update_label(status.label().into());
    w.set_vm_update_enabled(status.actionable());
    w.set_vm_update_waiting(status.state == sc_core::protocol::UpdateState::Waiting);
    w.set_vm_update_button(status.button().into());
    w.set_vm_automatic(status.automatic);
    w.set_vm_update_supported(status.supported);
}
pub fn vm_update(app: &mut App, action: sc_core::protocol::UpdateAction) {
    let Some(t) = app
        .config
        .targets
        .get(app.window.get_vm_index() as usize)
        .cloned()
    else {
        return;
    };
    if let Some(c) = app.remote.connections.get(&t.name) {
        let _ = c.tx.send(ClientMsg::vm_update(action));
    } else {
        app.window.set_vm_update_supported(false);
        if t.token.as_ref().or(app.config.token.as_ref()).is_none() {
            app.window
                .set_vm_update_label("Save a daemon token to connect to the VM service.".into());
            return;
        }
        app.window.set_vm_update_label("Connecting…".into());
        ensure_connected(app, t);
    }
}
fn editing_vm(app: &App, name: &str) -> bool {
    app.window.get_editing()
        && app
            .config
            .targets
            .get(app.window.get_vm_index() as usize)
            .is_some_and(|t| t.name == name)
}
fn connected(app: &mut App, name: &str, tx: mpsc::Sender<ClientMsg>, tunnel: Tunnel, id: Uuid) {
    app.remote.reconnect.remove(name);
    app.remote.connections.insert(
        name.into(),
        Connection {
            tx: tx.clone(),
            _tunnel: tunnel,
            id,
            last_poll: Instant::now(),
            imports: Default::default(),
            replay_through: Default::default(),
            following: Default::default(),
            checked_tasks: Default::default(),
            relay: Default::default(),
            plan_starts: Default::default(),
            lacks_plan: false,
            queue_seen: false,
            unsaved: Default::default(),
            lacks_settings: false,
            listed: false,
            pending_notice: Default::default(),
            resend: Default::default(),
            delete_sent: Default::default(),
            lacks_delete: false,
            activity: Default::default(),
            lacks_computer_push: false,
            helper_waiting: Default::default(),
            told_helpers: false,
            wf: Default::default(),
            rules: Default::default(),
            notes: Default::default(),
            can_create_chat: false,
            remote_sessions: Default::default(),
        },
    );
    if editing_vm(app, name) {
        let _ = tx.send(ClientMsg::vm_update(
            sc_core::protocol::UpdateAction::Status,
        ));
    }
    let _ = tx.send(ClientMsg::Sessions);
    // Före omsändningen, så att köade meddelanden körs med de valda inställningarna.
    for id in chats_on(app, name) {
        send_settings(app, name, id);
    }
    prepare_resend(app, name);
    follow_current(app);
    workflow_sync::start(app, name);
    rules_sync::start(app, name);
    app.rules_connected(name);
    notes_sync::sync_vm(app, name);
    if let Some(s) = app.current_session()
        && matches!(&s.target, sc_core::Target::Remote { name: n } if n == name)
    {
        app.ask_chat_permissions(s.id);
    }
    refresh_relay(app);
}

/// En anslutning utan daemon: testet läser det som skulle skickas.
#[cfg(test)]
pub(crate) fn connect_for_test(app: &mut App, name: &str) -> mpsc::Receiver<ClientMsg> {
    let (tx, rx) = mpsc::channel();
    let tunnel = Tunnel {
        port: 0,
        child: None,
    };
    connected(app, name, tx, tunnel, Uuid::new_v4());
    rx
}

fn chats_on(app: &App, name: &str) -> Vec<Uuid> {
    app.sessions_and_helpers()
        .filter(|s| matches!(&s.target, sc_core::Target::Remote { name: n } if n == name))
        .map(|s| s.id)
        .collect()
}

fn has_outbox(app: &App, name: &str) -> bool {
    chats_on(app, name)
        .into_iter()
        .any(|id| !outbox::load(&app.store, id).is_empty())
}

/// Chattens kö hämtas först, så att det daemonen redan fått inte skickas igen. En äldre
/// daemon kan bara känna igen det så.
fn prepare_resend(app: &mut App, name: &str) {
    for id in chats_on(app, name) {
        let ids: Vec<Uuid> = outbox::load(&app.store, id)
            .0
            .iter()
            .map(|m| m.id)
            .collect();
        let after_seq = stored_seq(&app.store, id).unwrap_or_default();
        let Some(c) = app.remote.connections.get_mut(name) else {
            return;
        };
        if !ids.is_empty() {
            c.resend.insert(id, ids);
            c.following.insert(id);
            let _ = c.tx.send(ClientMsg::Attach {
                session_id: id,
                after_seq,
            });
        }
    }
}

/// Skickar det i utkorgen som daemonens kö inte bekräftat.
fn resend(app: &mut App, name: &str, session_id: Uuid, old_daemon: bool) {
    let plan = app
        .sessions()
        .iter()
        .any(|s| s.id == session_id && s.mode == RunMode::Plan);
    let unsaved = unsaved_settings(app, session_id).is_some();
    let Some(c) = app.remote.connections.get_mut(name) else {
        return;
    };
    // Utan svar på bytet väntar meddelandena. En äldre daemon svarar aldrig.
    if unsaved {
        if c.lacks_settings && c.resend.remove(&session_id).is_some() {
            app.status(NO_SETTINGS);
        }
        return;
    }
    let Some(ids) = c.resend.remove(&session_id) else {
        return;
    };
    if plan {
        // En äldre daemon skulle kunna köra meddelandet på riktigt.
        if old_daemon || c.lacks_plan {
            app.status(NO_PLAN);
            return;
        }
        let mode = RunMode::Plan;
        let _ = c.tx.send(ClientMsg::SetMode { session_id, mode });
    }
    for m in outbox::load(&app.store, session_id).0 {
        if ids.contains(&m.id) {
            let _ = c.tx.send(ClientMsg::QueueAdd {
                session_id,
                text: m.text,
                source: m.source,
                id: Some(m.id),
                attachments: Vec::new(),
            });
        }
    }
}

/// Triggers `ROADMAP.md` / `FIXES.md` synchronization on one or all connected VMs.
pub fn sync_project_notes(app: &mut App, only_vm: Option<&str>) {
    let names: Vec<String> = match only_vm {
        Some(n) => vec![n.to_string()],
        None => app.remote.connections.keys().cloned().collect(),
    };
    for name in names {
        notes_sync::sync_vm(app, &name);
    }
}

/// Sends a `ProjectNotesRead` request to a connected VM (returns `false` if unavailable/unsupported).
pub fn read_vm_notes(app: &mut App, vm: &str, workdir: &str) -> bool {
    let Some(c) = app.remote.connections.get(vm) else {
        return false;
    };
    if c.notes.unsupported {
        return false;
    }
    c.tx.send(ClientMsg::ProjectNotesRead {
        workdir: workdir.to_string(),
    })
    .is_ok()
}

/// Sends a `ProjectNotesWrite` request to a connected VM (returns `false` if unavailable/unsupported).
pub fn write_vm_notes(
    app: &mut App,
    vm: &str,
    workdir: &str,
    roadmap: Option<String>,
    fixes: Option<String>,
) -> bool {
    let Some(c) = app.remote.connections.get(vm) else {
        return false;
    };
    if c.notes.unsupported {
        return false;
    }
    c.tx.send(ClientMsg::ProjectNotesWrite {
        workdir: workdir.to_string(),
        roadmap,
        fixes,
    })
    .is_ok()
}

/// Sends a git request to a connected VM (returns `false` if offline).
pub fn send_git_request(app: &mut App, vm: &str, msg: ClientMsg) -> bool {
    let Some(c) = app.remote.connections.get(vm) else {
        return false;
    };
    c.tx.send(msg).is_ok()
}

/// Lägger i kön på VM:en. Meddelandet ligger kvar i utkorgen tills daemonen har det.
pub fn queue_add_with_attachments(
    app: &mut App,
    name: &str,
    session_id: Uuid,
    text: String,
    source: sc_core::queue::Source,
    attachments: Vec<sc_core::protocol::ImageAttachment>,
) {
    // Ansluter före utkorgen, så att en ny anslutning inte skickar meddelandet två gånger.
    let tx = connection(app, name);
    let id = match outbox::add(&app.store, session_id, text.clone(), source) {
        Ok(id) => id,
        Err(e) => {
            app.status(format!("Cannot save the queued message: {e}"));
            Uuid::new_v4()
        }
    };
    let items = app.queued.remove(&session_id).unwrap_or_default().0;
    let items = outbox::load(&app.store, session_id).with_unsent(items);
    app.queued.insert(session_id, sc_core::queue::Queue(items));
    let unsaved = unsaved_settings(app, session_id).is_some();
    let plan = app
        .store
        .session(session_id)
        .ok()
        .flatten()
        .is_some_and(|s| s.mode == RunMode::Plan);
    let sent = tx.and_then(|tx| {
        let Some(c) = app.remote.connections.get_mut(name) else {
            return Err("Daemon connection closed.".into());
        };
        // Utan att följa chatten kommer ingen kö som bekräftar.
        if c.following.insert(session_id) {
            let after_seq = stored_seq(&app.store, session_id).unwrap_or_default();
            let _ = tx.send(ClientMsg::Attach {
                session_id,
                after_seq,
            });
        }
        // Äldre meddelanden väntar på att skickas igen: det här går efter dem.
        if let Some(ids) = c.resend.get_mut(&session_id) {
            ids.push(id);
            return Ok(());
        }
        // Först ska VM:en ha svarat på bytet, eller visat att den kan plan-läget.
        if unsaved || (plan && !c.queue_seen) {
            c.resend.insert(session_id, vec![id]);
            let after_seq = stored_seq(&app.store, session_id).unwrap_or_default();
            return tx
                .send(ClientMsg::Attach {
                    session_id,
                    after_seq,
                })
                .map_err(|_| "Daemon connection closed.".to_string());
        }
        tx.send(ClientMsg::QueueAdd {
            session_id,
            text,
            source,
            id: Some(id),
            attachments,
        })
        .map_err(|_| "Daemon connection closed.".to_string())
    });
    if let Err(e) = sent {
        app.status(format!(
            "{e} The message is saved and is sent when the VM can be reached."
        ));
        app.remote
            .reconnect
            .entry(name.into())
            .or_insert_with(|| Instant::now() + POLL);
    }
}

/// Användaren har raderat chatten: även VM:ens historik ska bort. Utan markeringen, som
/// för chattar raderade i äldre versioner, göms den bara.
fn erase_key(id: Uuid) -> String {
    format!("remote_erase:{id}")
}

fn erases(app: &App, id: Uuid) -> bool {
    app.store
        .meta(&erase_key(id))
        .is_ok_and(|v| v.as_deref() == Some("1"))
}

/// Ber VM:en ta bort chattarna som användaren raderat. Går det inte nu görs det när VM:en
/// listar dem igen.
pub fn delete_sessions(app: &mut App, name: &str, ids: &[Uuid]) {
    if ids.is_empty() {
        return;
    }
    for &id in ids {
        if let Err(e) = app.store.set_meta(&erase_key(id), "1") {
            app.status(e.to_string());
        }
    }
    if let Err(e) = connection(app, name) {
        app.status(e);
        return;
    }
    send_deletes(app, name, ids);
}

fn send_deletes(app: &mut App, name: &str, ids: &[Uuid]) {
    let ids: Vec<(Uuid, bool)> = ids.iter().map(|&id| (id, !erases(app, id))).collect();
    let Some(c) = app.remote.connections.get_mut(name) else {
        return;
    };
    for (session_id, keep_history) in ids {
        if !c.lacks_delete && c.delete_sent.insert(session_id) {
            let _ = c.tx.send(ClientMsg::DeleteSession {
                session_id,
                keep_history,
            });
        }
    }
}

/// Chattar som raderats här men finns kvar på VM:en tas bort där, och de som raderats
/// på VM:en (t.ex. från telefonen) tas bort här.
fn reconcile_deleted(
    app: &mut App,
    name: &str,
    sessions: &[sc_core::protocol::SessionInfo],
    deleted: &[Uuid],
) {
    let mut stale: Vec<Uuid> = sessions
        .iter()
        .map(|s| s.session_id)
        .filter(|id| app.store.session_deleted(*id).unwrap_or(false))
        .collect();
    // En annan dator kan ha gömt chatten innan användarens radering hann fram. När den
    // har skickats och VM:en listar den som raderad är saken klar.
    for &id in deleted {
        if !erases(app, id) {
            continue;
        }
        let sent = app.remote.connections.get(name);
        if sent.is_some_and(|c| c.delete_sent.contains(&id)) {
            let _ = app.store.set_meta(&erase_key(id), "");
        } else {
            stale.push(id);
        }
    }
    send_deletes(app, name, &stale);
    for &id in deleted {
        let here =
            app.store.session(id).ok().flatten().is_some_and(
                |s| matches!(&s.target, sc_core::Target::Remote { name: n } if n == name),
            );
        if !here {
            continue;
        }
        if let Some(c) = app.remote.connections.get_mut(name) {
            c.following.remove(&id);
            c.resend.remove(&id);
            c.plan_starts.remove(&id);
        }
        app.remote.started.remove(&id);
        app.remove_chat(id);
    }
}

const POLL: Duration = Duration::from_secs(60);

/// En anslutning för import får aldrig blockera UI-tråden.
pub fn ensure_connected(app: &mut App, t: RemoteTarget) {
    if app.remote.connections.contains_key(&t.name) || app.remote.connecting.contains(&t.name) {
        return;
    }
    let Some(token) = t.token.clone().or_else(|| app.config.token.clone()) else {
        return;
    };
    app.remote.connecting.insert(t.name.clone());
    std::thread::spawn(move || {
        let result = dial(&t, &token);
        post(move |app| {
            app.remote.connecting.remove(&t.name);
            if app.config.target(&t.name) != Some(&t)
                || app.remote.connections.contains_key(&t.name)
            {
                return;
            }
            match result {
                Ok(pair) => {
                    let tx = register(app, &t.name, pair);
                    for id in running_on(app, &t.name) {
                        attach_run(app, id, tx.clone());
                    }
                }
                Err(e) => {
                    app.remote
                        .reconnect
                        .insert(t.name.clone(), Instant::now() + POLL);
                    if editing_vm(app, &t.name)
                        && app.window.get_vm_update_button() != "Restarting…"
                    {
                        app.window
                            .set_vm_update_label(format!("Cannot reach VM service: {e}").into());
                    }
                    app.status(format!("Cannot import chats from {}: {e}", t.name));
                }
            }
        });
    });
}

pub fn poll(app: &mut App) {
    refresh_relay(app);
    // Coalesce a full replay into one refresh and upload per timer tick.
    if std::mem::take(&mut app.remote.refresh) || app.remote.imported {
        app.store_reloaded();
    }
    if std::mem::take(&mut app.remote.imported) {
        crate::sync::start_with(app, true);
    }
    for c in app.remote.connections.values_mut() {
        if c.last_poll.elapsed() >= POLL {
            c.last_poll = Instant::now();
            let _ = c.tx.send(ClientMsg::Sessions);
        }
    }
    report_activity(app);
    let retry: Vec<_> = app
        .remote
        .reconnect
        .iter()
        .filter(|(_, at)| Instant::now() >= **at)
        .filter_map(|(name, _)| app.config.target(name).cloned())
        .collect();
    for t in retry {
        ensure_connected(app, t);
    }
}

/// Talar om för VM:arna hur länge datorn stått orörd, så att telefonen får vänta.
fn report_activity(app: &mut App) {
    let now = Instant::now();
    let due: Vec<_> = app
        .remote
        .connections
        .iter_mut()
        .filter_map(|(name, c)| c.activity.due(now).then(|| (name.clone(), c.id)))
        .collect();
    if due.is_empty() {
        return;
    }
    // Att fråga systemet får aldrig hålla upp fönstret.
    std::thread::spawn(move || {
        let idle = activity::idle();
        post(move |app| {
            for (name, id) in due {
                if let Some(c) = app.remote.connections.get_mut(&name)
                    && c.id == id
                    && let Some(idle_secs) = c.activity.report(Instant::now(), idle)
                {
                    let _ = c.tx.send(ClientMsg::DesktopActivity { idle_secs });
                }
            }
        });
    });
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
        .ok_or_else(|| format!("VM {name} is missing from settings."))?;
    let token = target
        .token
        .clone()
        .or_else(|| app.config.token.clone())
        .ok_or_else(|| format!("VM {name} has no daemon token. {FIX_TOKEN}"))?;
    app.status(format!("Connecting to {name}..."));
    let tx = register(app, name, dial(&target, &token)?);
    app.status("");
    Ok(tx)
}

// Attach even when the transcript is up to date. Queue changes have no event sequence.
pub fn follow_current(app: &mut App) {
    let Some(s) = app.current_session() else {
        return;
    };
    let sc_core::Target::Remote { name } = &s.target else {
        return;
    };
    let session_id = s.id;
    let parent = s.parent;
    let name = name.clone();
    // En hjälpagents uppgiftsrad kommer med chatten som startade den.
    for session_id in [Some(session_id), parent].into_iter().flatten() {
        if !app.has_run(session_id)
            && let Some(c) = app.remote.connections.get_mut(&name)
            && c.following.insert(session_id)
        {
            let after_seq = stored_seq(&app.store, session_id).unwrap_or_default();
            let _ = c.tx.send(ClientMsg::Attach {
                session_id,
                after_seq,
            });
        }
    }
}

/// En hjälpagents chat på en VM har öppnats.
pub fn open_helper(app: &mut App, name: &str, id: Uuid) {
    if let Err(e) = connection(app, name) {
        app.status(e);
        return;
    }
    let after_seq = stored_seq(&app.store, id).unwrap_or_default();
    let running = !app.has_run(id)
        && matches!(app.store.task(id), Ok(Some(t)) if t.status == sc_core::RunStatus::Running);
    let Some(c) = app.remote.connections.get_mut(name) else {
        return;
    };
    if after_seq == 0 {
        c.helper_waiting.insert(id, false);
    }
    // En körande hjälpagent följs som en körning, så att den går att stoppa.
    if running {
        let tx = c.tx.clone();
        c.following.insert(id);
        attach_run(app, id, tx);
    } else {
        // Skickas även om chatten redan följs: en äldre daemon känns igen på svaret.
        c.following.insert(id);
        let _ = c.tx.send(ClientMsg::Attach {
            session_id: id,
            after_seq,
        });
    }
}

/// Historiken för en hjälpagent ska ha kommit före kön. Kom ingen är daemonen för gammal:
/// då visas uppgiftsraden, och det går inte att skriva.
fn helper_replayed(app: &mut App, name: &str, id: Uuid) {
    let Some(c) = app.remote.connections.get_mut(name) else {
        return;
    };
    if c.helper_waiting.remove(&id) != Some(false) {
        return;
    }
    let told = std::mem::replace(&mut c.told_helpers, true);
    app.read_only_helpers.insert(id);
    // Körningen som `open_helper` lade upp skulle annars aldrig ta slut.
    app.end_helper_run(id);
    app.show_task_rows(id);
    if !told {
        app.status(crate::app::helpers::OLD_AGENT_SERVICE);
    }
}

pub fn queue_request(app: &mut App, name: &str, msg: ClientMsg) {
    if let Err(e) = connection(app, name)
        .and_then(|tx| tx.send(msg).map_err(|_| "Daemon connection closed.".into()))
    {
        app.status(e);
    }
}
/// Som `queue_request`, men bara om VM:en redan är ansluten. Får aldrig blockera UI-tråden.
pub fn ask(app: &App, name: &str, msg: ClientMsg) -> bool {
    app.remote
        .connections
        .get(name)
        .is_some_and(|c| c.tx.send(msg).is_ok())
}
pub fn publish_queue(app: &App, session_id: Uuid) {
    for c in app
        .remote
        .connections
        .values()
        .filter(|c| c.relay.watching(session_id))
    {
        let items = app.queued.get(&session_id).cloned().unwrap_or_default().0;
        let _ = c.tx.send(ClientMsg::ComputerQueue { session_id, items });
    }
}
pub fn start(app: &mut App, name: &str, run: RunSpec) -> Result<RemoteRun, String> {
    let tx = connection(app, name)?;
    let session_id = run.session_id;
    let c = app.remote.connections.get_mut(name).unwrap();
    c.following.insert(session_id);
    if run.mode == RunMode::Plan {
        c.plan_starts.insert(session_id);
    }
    // Turen bär alla inställningar. Det som väntat på dem skickas efter den.
    c.unsaved.remove(&session_id);
    let waiting = c.resend.contains_key(&session_id);
    tx.send(ClientMsg::start(run))
        .map_err(|_| "Daemon connection closed.".to_string())?;
    if waiting {
        let after_seq = stored_seq(&app.store, session_id).unwrap_or_default();
        let _ = tx.send(ClientMsg::Attach {
            session_id,
            after_seq,
        });
    }
    settings_saved(app, session_id);
    app.remote.started.insert(session_id);
    Ok(RemoteRun { session_id, tx })
}

fn running_on(app: &App, name: &str) -> Vec<Uuid> {
    app.sessions_and_helpers()
        .filter(|s| {
            !s.archived
                && !app.read_only_helpers.contains(&s.id)
                && s.status == sc_core::RunStatus::Running
                && matches!(&s.target, sc_core::Target::Remote {name:n} if n == name)
        })
        .map(|s| s.id)
        .collect()
}

fn attach_run(app: &mut App, id: Uuid, tx: mpsc::Sender<ClientMsg>) {
    let after_seq = stored_seq(&app.store, id).unwrap_or_default();
    // Även efter en omstart ska en äldre daemon märkas för en hjälpagent.
    if after_seq == 0
        && app.parent_of(id).is_some()
        && let Some(name) = app.vm_of(id)
        && let Some(c) = app.remote.connections.get_mut(&name)
    {
        c.helper_waiting.insert(id, false);
    }
    let _ = tx.send(ClientMsg::Attach {
        session_id: id,
        after_seq,
    });
    app.attach_remote(id, RemoteRun { session_id: id, tx });
}

pub fn reattach(app: &mut App) {
    refresh_relay(app);
    for t in app.config.targets.clone() {
        if !running_on(app, &t.name).is_empty() || has_outbox(app, &t.name) {
            ensure_connected(app, t);
        }
    }
}

pub fn stored_seq(store: &sc_store::Store, id: Uuid) -> sc_store::Result<u64> {
    Ok(store
        .meta(&seq_key(id))?
        .and_then(|v| v.parse().ok())
        .unwrap_or_default())
}

#[cfg(all(test, unix))]
pub(crate) fn reports_activity(app: &App, name: &str) -> bool {
    !app.remote.connections[name].activity.is_off()
}

#[cfg(test)]
pub(crate) fn handle_for_test(app: &mut App, name: &str, msg: ServerMsg) {
    handle(app, name, msg);
}

fn handle(app: &mut App, name: &str, msg: ServerMsg) {
    let result = match msg {
        ServerMsg::Queue {
            session_id,
            items,
            received,
        } => {
            if let Some(c) = app.remote.connections.get_mut(name) {
                c.queue_seen = true;
                // Bara äldre daemoner utelämnar `received`, och de kan inte plan-läget.
                c.lacks_plan |= received.is_none();
            }
            // Daemonen skickar kön efter historiken, så godkännandekortet är nu aktuellt.
            if let Some(known) = app
                .remote
                .connections
                .get_mut(name)
                .and_then(|c| c.pending_notice.remove(&session_id))
            {
                crate::desktop::notify_pending(app, session_id, &known);
            }
            if app.vm_of(session_id).as_deref() == Some(name) {
                helper_replayed(app, name, session_id);
                app.remote
                    .connections
                    .get_mut(name)
                    .unwrap()
                    .following
                    .insert(session_id);
                let confirmed =
                    outbox::confirm_queue(&app.store, session_id, &items, received.as_deref());
                resend(app, name, session_id, received.is_none());
                let items = outbox::load(&app.store, session_id).with_unsent(items);
                app.queued.insert(session_id, sc_core::queue::Queue(items));
                app.show_extras();
                confirmed
            } else {
                Ok(())
            }
        }
        ServerMsg::ComputerNewChat { request_id, chat } => {
            create_phone_chat(app, name, request_id, chat);
            Ok(())
        }
        ServerMsg::ComputerWorkflow { request_id, op } => {
            handle_phone_workflow(app, name, request_id, op);
            Ok(())
        }
        ServerMsg::ComputerRules { request_id, id, op } => {
            handle_phone_rules(app, name, request_id, id, op);
            Ok(())
        }
        ServerMsg::Rules {
            id,
            computer_id: None,
            reply,
        } => {
            if !rules_sync::reply(app, name, id, &reply) {
                app.rules_reply(id, reply);
            }
            Ok(())
        }
        // Datorn frågar aldrig en annan dator.
        ServerMsg::Rules { .. } => Ok(()),
        ServerMsg::ComputerClose { session_id } => {
            if let Some(c) = app.remote.connections.get_mut(name) {
                c.relay.close(session_id);
            }
            Ok(())
        }
        ServerMsg::Sessions {
            sessions,
            deleted,
            can_create_chat,
        } => {
            let first = app
                .remote
                .connections
                .get_mut(name)
                .is_some_and(|c| !std::mem::replace(&mut c.listed, true));
            if let Some(c) = app.remote.connections.get_mut(name) {
                c.can_create_chat = can_create_chat;
                c.remote_sessions = sessions.iter().map(|s| (s.session_id, s.clone())).collect();
            }
            reconcile_deleted(app, name, &sessions, &deleted);
            for info in sessions {
                // Körningar som appen redan följer: efter en återanslutning är allt fram till
                // hit historik.
                if first
                    && app.has_run(info.session_id)
                    && let Some(c) = app.remote.connections.get_mut(name)
                {
                    c.replay_through.insert(info.session_id, info.last_seq);
                    if info.needs_approval {
                        c.await_approval(&app.store, info.session_id);
                    }
                }
                let was_archived = app
                    .store
                    .session(info.session_id)
                    .ok()
                    .flatten()
                    .map(|s| s.archived);
                match import::discover(&app.store, name, &info, app.has_run(info.session_id)) {
                    Ok(Some(attach)) => {
                        let c = app.remote.connections.get_mut(name).unwrap();
                        c.replay_through.insert(info.session_id, info.last_seq);
                        if info.needs_approval {
                            c.await_approval(&app.store, info.session_id);
                        }
                        app.remote.refresh = true;
                        let _ = app.remote.connections[name].tx.send(attach);
                    }
                    Ok(None) => {
                        if !app.has_run(info.session_id)
                            && (info.active_helpers() > 0
                                || app
                                    .store
                                    .has_running_tasks(info.session_id)
                                    .unwrap_or(false))
                            && import::belongs_to(&app.store, name, info.session_id, None)
                                .unwrap_or(false)
                            && let Some(c) = app.remote.connections.get_mut(name)
                            && c.checked_tasks.insert(info.session_id)
                        {
                            let after_seq =
                                stored_seq(&app.store, info.session_id).unwrap_or_default();
                            let _ = c.tx.send(ClientMsg::Attach {
                                session_id: info.session_id,
                                after_seq,
                            });
                        }
                    }
                    Err(e) => {
                        app.status(format!("Cannot import VM chat: {e}"));
                        continue;
                    }
                }
                sync_continue(app, name, &info);
                if was_archived.is_some()
                    && app
                        .store
                        .session(info.session_id)
                        .ok()
                        .flatten()
                        .map(|s| s.archived)
                        != was_archived
                {
                    app.remote.imported = true;
                }
            }
            if app.sync_task_counts() {
                app.refresh_sidebar();
                if app.current_session().is_some() {
                    app.show_chat();
                }
            }
            app.show_footer();
            Ok(())
        }
        ServerMsg::Event {
            session_id,
            seq,
            event,
            at,
        } => {
            if let AgentEvent::User { text, .. } = &event
                && app.vm_of(session_id).as_deref() == Some(name)
                && let Err(e) = outbox::confirm_user(&app.store, session_id, text, at)
            {
                app.status(format!("Cannot save VM chat: {e}"));
            }
            output(app, name, session_id, seq, RunOutput::Event(event))
        }
        ServerMsg::Done {
            session_id,
            seq,
            status,
            ..
        } => output(app, name, session_id, seq, RunOutput::Exit(status)),
        ServerMsg::VmUpdate { status } => {
            if editing_vm(app, name) {
                show_update(&app.window, &status);
            }
            Ok(())
        }
        ServerMsg::Error { message } if message.contains("unknown variant `vm_update`") => {
            if editing_vm(app, name) {
                app.window
                    .set_vm_update_label(sc_core::protocol::OLD_VM_UPDATE.into());
                app.window.set_vm_update_supported(false);
            }
            Ok(())
        }
        ServerMsg::SettingsSaved { session_id } => {
            if let Some(c) = app.remote.connections.get_mut(name)
                && let Some(n) = c.unsaved.get_mut(&session_id)
            {
                *n -= 1;
                if *n == 0 {
                    c.unsaved.remove(&session_id);
                    settings_saved(app, session_id);
                }
            }
            Ok(())
        }
        ServerMsg::Task { task } => import::save_task(&app.store, name, &task).map(|saved| {
            if saved {
                if app.read_only_helpers.contains(&task.id) {
                    app.end_helper_run(task.id);
                }
                if app.sync_task_counts() {
                    app.refresh_sidebar();
                    if app
                        .current_session()
                        .is_some_and(|s| s.id == task.session_id)
                    {
                        app.show_chat();
                    }
                }
                if task.status != sc_core::RunStatus::Running {
                    crate::sync::start_with(app, true);
                }
            }
        }),
        ServerMsg::FolderTrust {
            path,
            has_settings,
            trusted,
            error,
        } => {
            let key = (name.to_string(), path.clone());
            if let Some(e) = error {
                app.remote.folder_trust.remove(&key);
                app.status(format!("Cannot check the folder on {name}: {e}"));
            } else {
                app.remote.folder_trust.insert(
                    key,
                    FolderTrust {
                        has_settings,
                        trusted,
                    },
                );
            }
            if app.current_session().is_some_and(|s| {
                matches!(&s.target, sc_core::Target::Remote { name: n } if n == name)
                    && s.workdir == path
            }) {
                app.refresh_permissions();
            }
            Ok(())
        }
        ServerMsg::AllowedTools { session_id, .. }
            if workflow_sync::marker(app, name, session_id) =>
        {
            Ok(())
        }
        ServerMsg::AllowedTools { session_id, tools } => {
            if app.vm_of(session_id).as_deref() == Some(name) {
                app.remote.allowed_tools.insert(session_id, tools);
                if app.current_session().is_some_and(|s| s.id == session_id) {
                    app.refresh_permissions();
                }
            }
            Ok(())
        }
        ServerMsg::ChatReply {
            request_id,
            ok,
            text,
        } => {
            if let Some((_, tx)) = app.remote.pending_chat_replies.remove(&request_id) {
                let _ = tx.send((ok, text));
            }
            Ok(())
        }
        ServerMsg::ComputerChatSend {
            request_id,
            caller_session_id,
            caller_title,
            caller_location,
            caller_agent,
            caller_full_access,
            session_id,
            message,
            wait_seconds,
        } => {
            handle_vm_chat_send(
                app,
                name,
                request_id,
                caller_session_id,
                caller_title,
                caller_location,
                caller_agent,
                caller_full_access,
                session_id,
                message,
                wait_seconds,
            );
            Ok(())
        }
        ServerMsg::ComputerChatRead {
            request_id,
            caller_session_id,
            caller_full_access,
            session_id,
            limit,
            wait_seconds,
        } => {
            handle_vm_chat_read(
                app,
                name,
                request_id,
                caller_session_id,
                caller_full_access,
                session_id,
                limit,
                wait_seconds,
            );
            Ok(())
        }
        ServerMsg::Workflows {
            computer_id: None,
            workflows,
        } => {
            workflow_sync::listed(app, name, workflows);
            Ok(())
        }
        ServerMsg::WorkflowText {
            computer_id: None,
            id,
            content,
        } => {
            workflow_sync::text(app, name, id, content);
            Ok(())
        }
        ServerMsg::ProjectNotes {
            workdir,
            roadmap,
            fixes,
            error,
        } => {
            notes_sync::received(app, name, workdir, roadmap, fixes, error);
            Ok(())
        }
        ServerMsg::ProjectNotesSaved { .. } => Ok(()),
        ServerMsg::GitBranches {
            workdir,
            is_repo,
            current,
            branches,
            error,
        } => {
            app.apply_git_branches(&workdir, is_repo, current, branches, error);
            Ok(())
        }
        ServerMsg::GitChanges {
            workdir,
            is_repo,
            branch,
            base_ref,
            files,
            error,
        } => {
            app.apply_git_changes(&workdir, is_repo, branch, base_ref, files, error);
            Ok(())
        }
        ServerMsg::GitFileDiff {
            workdir,
            path,
            diff,
            truncated,
            whole,
            error,
        } => {
            app.apply_git_file_diff(&workdir, &path, diff, truncated, whole, error);
            Ok(())
        }
        ServerMsg::GitHubActions { workdir, reply } => {
            app.apply_actions(Some(name), &workdir, reply);
            Ok(())
        }
        ServerMsg::Error { ref message }
            if message.contains("unknown variant `github_actions`") =>
        {
            app.actions_unsupported(name);
            Ok(())
        }
        ServerMsg::ComputerGitBranches {
            request_id,
            session_id,
        } => {
            let owned = app
                .store
                .owned_sessions()
                .is_ok_and(|o| o.contains(&session_id));
            let reply = if let Some(s) = app
                .session(session_id)
                .filter(|s| s.target == sc_core::Target::Local && owned)
            {
                let info = sc_adapters::git::branch_info(std::path::Path::new(&s.workdir));
                ClientMsg::ComputerGitBranchesReply {
                    request_id,
                    workdir: s.workdir.clone(),
                    is_repo: info.is_repo,
                    current: info.current,
                    branches: info.branches,
                    error: info.error,
                }
            } else {
                ClientMsg::ComputerGitBranchesReply {
                    request_id,
                    workdir: String::new(),
                    is_repo: false,
                    current: String::new(),
                    branches: Vec::new(),
                    error: Some("Chat not found on this computer.".into()),
                }
            };
            if let Some(c) = app.remote.connections.get(name) {
                let _ = c.tx.send(reply);
            }
            Ok(())
        }
        ServerMsg::ComputerGitSwitchBranch {
            request_id,
            session_id,
            branch,
        } => {
            let owned = app
                .store
                .owned_sessions()
                .is_ok_and(|o| o.contains(&session_id));
            let reply = if let Some(workdir) = app
                .session(session_id)
                .filter(|s| s.target == sc_core::Target::Local && owned)
                .map(|s| s.workdir.clone())
            {
                let info = sc_adapters::git::switch_branch(std::path::Path::new(&workdir), &branch);
                if app
                    .current_session()
                    .is_some_and(|cur| cur.id == session_id)
                {
                    app.apply_git_branches(
                        &workdir,
                        info.is_repo,
                        info.current.clone(),
                        info.branches.clone(),
                        info.error.clone(),
                    );
                }
                ClientMsg::ComputerGitBranchesReply {
                    request_id,
                    workdir,
                    is_repo: info.is_repo,
                    current: info.current,
                    branches: info.branches,
                    error: info.error,
                }
            } else {
                ClientMsg::ComputerGitBranchesReply {
                    request_id,
                    workdir: String::new(),
                    is_repo: false,
                    current: String::new(),
                    branches: Vec::new(),
                    error: Some("Chat not found on this computer.".into()),
                }
            };
            if let Some(c) = app.remote.connections.get(name) {
                let _ = c.tx.send(reply);
            }
            Ok(())
        }
        ServerMsg::ComputerNotesRequest {
            request_id,
            session_id,
        } => {
            let owned = app
                .store
                .owned_sessions()
                .is_ok_and(|o| o.contains(&session_id));
            let reply = if let Some(s) = app
                .session(session_id)
                .filter(|s| s.target == sc_core::Target::Local && owned)
            {
                let dir = std::path::Path::new(&s.workdir);
                if !sc_core::is_standalone_project(s.project_id, &s.target) {
                    sc_core::notes::ensure_project_files(dir);
                }
                let roadmap = std::fs::read_to_string(dir.join(sc_core::notes::ROADMAP_FILE))
                    .unwrap_or_default();
                let fixes = std::fs::read_to_string(dir.join(sc_core::notes::FIXES_FILE))
                    .unwrap_or_default();
                ClientMsg::ComputerNotesReply {
                    request_id,
                    workdir: s.workdir.clone(),
                    roadmap,
                    fixes,
                    error: None,
                }
            } else {
                ClientMsg::ComputerNotesReply {
                    request_id,
                    workdir: String::new(),
                    roadmap: String::new(),
                    fixes: String::new(),
                    error: Some("Chat not found on this computer.".into()),
                }
            };
            if let Some(c) = app.remote.connections.get(name) {
                let _ = c.tx.send(reply);
            }
            Ok(())
        }
        ServerMsg::ComputerNotesWrite {
            request_id,
            session_id,
            roadmap,
            fixes,
        } => {
            let owned = app
                .store
                .owned_sessions()
                .is_ok_and(|o| o.contains(&session_id));
            let reply = if let Some(s) = app
                .session(session_id)
                .filter(|s| s.target == sc_core::Target::Local && owned)
            {
                let workdir = s.workdir.clone();
                let dir = std::path::Path::new(&workdir);
                let mut err: Option<String> = None;
                for (fname, content) in [
                    (sc_core::notes::ROADMAP_FILE, roadmap),
                    (sc_core::notes::FIXES_FILE, fixes),
                ] {
                    if let Some(text) = content {
                        if text.len() > sc_core::notes::MAX_BYTES {
                            err = Some(format!("{fname} is too large."));
                            break;
                        }
                        if let Err(e) = std::fs::write(dir.join(fname), text) {
                            err = Some(format!("Could not write {fname}: {e}"));
                            break;
                        }
                    }
                }
                if err.is_none() {
                    let cur_r = std::fs::read_to_string(dir.join(sc_core::notes::ROADMAP_FILE))
                        .unwrap_or_default();
                    let cur_f = std::fs::read_to_string(dir.join(sc_core::notes::FIXES_FILE))
                        .unwrap_or_default();
                    app.on_notes_synced(&workdir, &workdir, cur_r, cur_f);
                    sync_project_notes(app, None);
                }
                ClientMsg::ComputerNotesSaved {
                    request_id,
                    workdir,
                    error: err,
                }
            } else {
                ClientMsg::ComputerNotesSaved {
                    request_id,
                    workdir: String::new(),
                    error: Some("Chat not found on this computer.".into()),
                }
            };
            if let Some(c) = app.remote.connections.get(name) {
                let _ = c.tx.send(reply);
            }
            Ok(())
        }
        ServerMsg::Running { .. }
        | ServerMsg::Dir { .. }
        | ServerMsg::Usage { .. }
        | ServerMsg::Workflows { .. }
        | ServerMsg::WorkflowText { .. } => Ok(()),
        // Före de andra: felet räknar upp alla meddelanden daemonen känner till.
        ServerMsg::Error { ref message } if message.contains("unknown variant `rules`") => {
            rules_sync::unsupported(app, name);
            app.rules_unsupported(name);
            Ok(())
        }
        // En äldre daemon: sluta rapportera på den här anslutningen.
        ServerMsg::Error { ref message }
            if message.contains("unknown variant `desktop_activity`") =>
        {
            if let Some(c) = app.remote.connections.get_mut(name) {
                c.activity.unsupported();
            }
            Ok(())
        }
        ServerMsg::Error { ref message }
            if message.contains("unknown variant `computer_push`")
                || message.contains("unknown variant `computer_push_resolved`") =>
        {
            if let Some(c) = app.remote.connections.get_mut(name) {
                c.lacks_computer_push = true;
            }
            Ok(())
        }
        ServerMsg::Error { ref message } if workflow_sync::failed(app, name, message) => Ok(()),
        ServerMsg::Error { ref message } if notes_sync::failed(app, name, message) => Ok(()),
        // Först: felet räknar upp alla meddelanden daemonen känner till.
        ServerMsg::Error { ref message } if message.contains("unknown variant `set_settings`") => {
            if let Some(c) = app.remote.connections.get_mut(name) {
                c.lacks_settings = true;
            }
            // Utan körning går bytet med nästa meddelande ändå.
            let chats = chats_on(app, name).into_iter();
            if chats
                .into_iter()
                .any(|id| app.has_run(id) && unsaved_settings(app, id).is_some())
            {
                app.status(NO_SETTINGS);
            }
            Ok(())
        }
        ServerMsg::Error { ref message }
            if message.contains("unknown variant `delete_session`") =>
        {
            if let Some(c) = app.remote.connections.get_mut(name) {
                c.lacks_delete = true;
            }
            if app.remote.told_delete.insert(name.into()) {
                app.status("Update the agent service on the VM to delete chats there.");
            }
            Ok(())
        }
        ServerMsg::Error { ref message } if message.contains("unknown variant `start_plan`") => {
            plan_rejected(app, name);
            Ok(())
        }
        ServerMsg::Error { ref message } if message.contains("unknown variant `set_mode`") => {
            if let Some(c) = app.remote.connections.get_mut(name) {
                c.lacks_plan = true;
            }
            app.status(NO_PLAN);
            Ok(())
        }
        ServerMsg::Error { ref message }
            if message.contains("unknown variant `chat_send`")
                || message.contains("unknown variant `chat_read`") =>
        {
            app.remote.fail_pending_chat_replies(
                name,
                &format!(
                    "The daemon on {name} does not support chat-to-chat yet. Update it in Settings."
                ),
            );
            Ok(())
        }
        ServerMsg::Error { ref message }
            if [
                "register_computer",
                "computer_sessions",
                "unregister_computer",
                // Äldre daemoner: knapparna för VM-chattar visas då inte.
                "`folder_trust`",
                "`allowed_tools`",
                "`archive`",
            ]
            .iter()
            .any(|tag| message.contains(tag)) =>
        {
            Ok(())
        }
        ServerMsg::Error { message } => {
            app.status(format!("Daemon: {message}"));
            Ok(())
        }
        other => {
            if let Some((request, id, action)) = relay::request(other) {
                phone(app, name, request, id, action);
            }
            Ok(())
        }
    };
    if let Err(e) = result {
        app.status(format!("Cannot save VM chat: {e}"));
    }
}

/// Valet kan ha ändrats på VM:en, t.ex. från telefonen. Ett eget byte som inte nått fram
/// går före.
fn sync_continue(app: &mut App, name: &str, info: &sc_core::protocol::SessionInfo) {
    let id = info.session_id;
    let Some(on) = info.continue_on_reset else {
        return;
    };
    if unsaved_settings(app, id).is_some_and(|v| v.contains('c')) {
        return;
    }
    let Ok(Some(mut s)) = app.store.session(id) else {
        return;
    };
    if s.continue_on_reset == on
        || !matches!(&s.target, sc_core::Target::Remote { name: n } if n == name)
    {
        return;
    }
    s.continue_on_reset = on;
    match app.store.upsert_session(&s) {
        Ok(()) => app.reload(),
        Err(e) => app.status(e.to_string()),
    }
}

fn output(app: &mut App, name: &str, id: Uuid, seq: u64, out: RunOutput) -> sc_store::Result<()> {
    if !import::belongs_to(&app.store, name, id, app.helper_run_owner(id))? {
        return Ok(());
    }
    if let Some(got) = app
        .remote
        .connections
        .get_mut(name)
        .and_then(|c| c.helper_waiting.get_mut(&id))
    {
        *got = true;
        app.read_only_helpers.remove(&id);
    }
    // A user event following Done can start an unattended daemon turn. Give
    // it a live Stop handle, while keeping historical imports side-effect free.
    if !app.has_run(id)
        && matches!(
            &out,
            RunOutput::Event(AgentEvent::User {
                during_work: false,
                ..
            })
        )
        && seq == stored_seq(&app.store, id)?.saturating_add(1)
        && app.remote.connections[name].following.contains(&id)
        // Uppspelad historik för en avslutad hjälpagent är ingen körning.
        && !app.remote.connections[name].helper_waiting.contains_key(&id)
        && app.session(id).is_some_and(|s| {
            !s.archived && matches!(&s.target,sc_core::Target::Remote{name:n} if n==name)
        })
    {
        app.attach_remote(
            id,
            RemoteRun {
                session_id: id,
                tx: app.remote.connections[name].tx.clone(),
            },
        );
    }
    if app.has_run(id) {
        if seq <= stored_seq(&app.store, id)? {
            return Ok(());
        }
        let own = matches!(out, RunOutput::Event(AgentEvent::User { .. }))
            && app.remote.started.remove(&id);
        if matches!(out, RunOutput::Exit(_)) {
            app.remote.started.remove(&id);
            app.remote
                .connections
                .get_mut(name)
                .unwrap()
                .following
                .insert(id);
        }
        app.store.set_meta(&seq_key(id), &seq.to_string())?;
        if !own {
            app.output_at(id, Some(seq), out);
        }
    } else if app.remote.connections.contains_key(name) {
        app.remote.refresh |= matches!(out, RunOutput::Event(AgentEvent::User { .. }));
        if matches!(out, RunOutput::Exit(_)) {
            app.remote.started.remove(&id);
        }
        let live = !app.remote.replayed(id, Some(seq));
        if let RunOutput::Event(
            e @ (AgentEvent::ApprovalRequested { .. } | AgentEvent::ApprovalResolved { .. }),
        ) = &out
        {
            if let AgentEvent::ApprovalRequested { request } = e
                && live
                && app.may_notify(id)
                && app.store.session(id)?.is_some_and(|s| {
                    !s.archived && matches!(&s.target,sc_core::Target::Remote{name:n} if n==name)
                })
            {
                crate::desktop::notify_approval(app, id, request);
            }
            app.remote.refresh = true;
        }
        let ask_perms = matches!(out, RunOutput::Exit(_))
            || matches!(
                &out,
                RunOutput::Event(AgentEvent::ApprovalResolved { answer, .. }) if answer.always_for_chat
            );
        let exit = match &out {
            RunOutput::Exit(status) => Some(*status),
            _ => None,
        };
        let Some(c) = app.remote.connections.get_mut(name) else {
            return Ok(());
        };
        // `accept` svarar `Done` för en ny avslutad tur och `Notice` för en fristående notis efter Done.
        let accepted = c.imports.accept(&app.store, name, id, seq, out)?;
        let done = accepted == import::Accepted::Done;
        app.remote.imported |= done;
        app.remote.refresh |= accepted == import::Accepted::Notice;
        // En körning som appen följer utan att ha startat den. Kön fortsätter direkt.
        if done
            && live
            && app.may_notify(id)
            && let Some(status) = exit
            && app.queued.get(&id).is_none_or(|q| q.is_empty())
            && !(status == sc_core::RunStatus::Done && app.suppresses_done_notice(id, false))
        {
            crate::desktop::notify_run(app, id, status);
        }
        if ask_perms && app.current_session().is_some_and(|s| s.id == id) {
            app.ask_chat_permissions(id);
        }
    }
    Ok(())
}

pub fn poll_helpers(app: &mut App) {
    for c in app.remote.connections.values_mut() {
        for msg in c.relay.task_updates(&app.store) {
            let _ = c.tx.send(msg);
        }
    }
}

pub fn refresh_relay(app: &mut App) {
    let targets: Vec<RemoteTarget> = if app.config.disable_computer_relay {
        Vec::new()
    } else {
        app.config.targets.clone()
    };
    let target_names: HashSet<String> = targets.iter().map(|t| t.name.clone()).collect();
    for (name, c) in &mut app.remote.connections {
        if (c.relay.advertised.is_some() || c.relay.capabilities.is_some())
            && !target_names.contains(name)
        {
            let _ = c.tx.send(ClientMsg::UnregisterComputer);
            c.relay = Default::default();
        }
    }
    if targets.is_empty() {
        return;
    }
    for t in &targets {
        if !app.remote.connections.contains_key(&t.name)
            && !app.remote.reconnect.contains_key(&t.name)
        {
            ensure_connected(app, t.clone());
        }
    }
    let connected: Vec<String> = targets
        .iter()
        .filter(|t| app.remote.connections.contains_key(&t.name))
        .map(|t| t.name.clone())
        .collect();
    if connected.is_empty() {
        return;
    }
    let owned = app.store.owned_sessions().unwrap_or_default();
    let mut sessions = relay::sessions(app.sessions(), &owned);
    for s in &mut sessions {
        s.needs_approval = app.needs_approval(s.session_id);
        let (total, running) = app.task_counts_for(s.session_id);
        s.helper_total = total as u32;
        s.helper_active = running as u32;
        s.helper_running = app.waiting_count_for(s.session_id) as u32;
        s.wakeup_at = app
            .store
            .wakeup(s.session_id)
            .ok()
            .flatten()
            .map(|w| w.wake_at);
    }
    let mut computed_caps: Option<sc_core::protocol::ComputerCapabilities> = None;
    for name in connected {
        let needs_caps = {
            let c = app.remote.connections.get(&name).unwrap();
            c.relay
                .checked
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(5))
                || c.relay.capabilities.as_ref().is_some_and(|caps| {
                    caps.allow_yolo != app.config.allow_phone_yolo
                        || caps.allow_approvals != app.config.allow_phone_approvals
                        || caps.allow_workflows != app.config.allow_phone_workflows
                        || caps.allow_rules != app.config.allow_phone_rules
                })
        };
        if needs_caps {
            if computed_caps.is_none() {
                let Ok(projects) = relay::own_projects(&app.store) else {
                    return;
                };
                let mut caps = relay::capabilities(
                    &projects,
                    &app.catalog,
                    app.config.allow_phone_yolo,
                    app.config.allow_phone_approvals,
                    app.config.allow_phone_workflows,
                    &app.config.enabled_providers(),
                );
                caps.allow_rules = app.config.allow_phone_rules;
                for p in &mut caps.providers {
                    (p.default_model, p.default_effort) =
                        app.store.default_model(&sc_core::Target::Local, p.provider);
                }
                computed_caps = Some(caps);
            }
            let caps = computed_caps.as_ref().unwrap();
            let c = app.remote.connections.get_mut(&name).unwrap();
            c.relay.checked = Some(Instant::now());
            if c.relay.capabilities.as_ref() != Some(caps) {
                match relay::registration(&app.store, caps.clone()) {
                    Ok(msg) => {
                        c.relay.capabilities = Some(caps.clone());
                        let _ = c.tx.send(msg);
                    }
                    Err(e) => {
                        app.status(e.to_string());
                        return;
                    }
                }
            }
        }
        let mut sessions = sessions.clone();
        for s in &mut sessions {
            // Bara för chatten telefonen har öppen: frågan går till databasen.
            if app
                .remote
                .connections
                .get(&name)
                .is_some_and(|c| c.relay.watching(s.session_id))
            {
                (s.used_model, s.used_effort) = app.used_now(s.session_id);
            }
        }
        let c = app.remote.connections.get_mut(&name).unwrap();
        if c.relay.advertised.as_ref() != Some(&sessions) {
            c.relay.advertised = Some(sessions.clone());
            let _ = c.tx.send(ClientMsg::ComputerSessions { sessions });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_vm_chat_send(
    app: &mut App,
    name: &str,
    request_id: Uuid,
    caller_session_id: Uuid,
    caller_title: String,
    caller_location: String,
    caller_agent: Option<sc_core::Provider>,
    caller_full_access: bool,
    session_id: Uuid,
    message: String,
    wait_seconds: u64,
) {
    let Some(c) = app.remote.connections.get(name) else {
        return;
    };
    let tx = c.tx.clone();
    if app.config.disable_computer_relay || c.relay.advertised.is_none() {
        let _ = tx.send(ClientMsg::ComputerChatReply {
            request_id,
            ok: false,
            text: "Computer relay is disabled on this desktop.".into(),
        });
        return;
    }
    let location = if caller_location.trim().is_empty() {
        format!("vm:{name}")
    } else {
        caller_location
    };
    match crate::chat_link::start_local_send(
        app,
        caller_session_id,
        &caller_title,
        &location,
        caller_agent,
        caller_full_access,
        session_id,
        &message,
        wait_seconds,
    ) {
        crate::chat_link::LocalSendOutcome::Immediate(resp) => {
            let _ = tx.send(ClientMsg::ComputerChatReply {
                request_id,
                ok: resp.ok,
                text: resp.text,
            });
        }
        crate::chat_link::LocalSendOutcome::Wait(wait) => {
            std::thread::spawn(move || {
                let resp = crate::chat_link::await_local_send(wait);
                let _ = tx.send(ClientMsg::ComputerChatReply {
                    request_id,
                    ok: resp.ok,
                    text: resp.text,
                });
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_vm_chat_read(
    app: &mut App,
    name: &str,
    request_id: Uuid,
    caller_session_id: Uuid,
    caller_full_access: bool,
    session_id: Uuid,
    limit: usize,
    wait_seconds: u64,
) {
    let Some(c) = app.remote.connections.get(name) else {
        return;
    };
    let tx = c.tx.clone();
    if app.config.disable_computer_relay || c.relay.advertised.is_none() {
        let _ = tx.send(ClientMsg::ComputerChatReply {
            request_id,
            ok: false,
            text: "Computer relay is disabled on this desktop.".into(),
        });
        return;
    }
    match crate::chat_link::start_local_read(
        app,
        caller_session_id,
        caller_full_access,
        session_id,
        limit,
        wait_seconds,
    ) {
        crate::chat_link::LocalReadOutcome::Immediate(resp) => {
            let _ = tx.send(ClientMsg::ComputerChatReply {
                request_id,
                ok: resp.ok,
                text: resp.text,
            });
        }
        crate::chat_link::LocalReadOutcome::Wait(wait) => {
            std::thread::spawn(move || {
                let resp = crate::chat_link::await_local_read(wait);
                let _ = tx.send(ClientMsg::ComputerChatReply {
                    request_id,
                    ok: resp.ok,
                    text: resp.text,
                });
            });
        }
    }
}

fn create_phone_chat(
    app: &mut App,
    name: &str,
    request_id: Uuid,
    chat: sc_core::protocol::NewComputerChat,
) {
    let Some(c) = app.remote.connections.get(name) else {
        return;
    };
    let tx = c.tx.clone();
    let reject = |message: &str| {
        let _ = tx.send(ClientMsg::ComputerError {
            request_id,
            message: message.into(),
        });
    };
    let Some(advertised) = c
        .relay
        .capabilities
        .as_ref()
        .filter(|_| !app.config.disable_computer_relay)
    else {
        return reject("Phone access is disabled");
    };
    let mut session = match relay::prepare_session(
        &app.store,
        advertised,
        &app.catalog,
        app.config.allow_phone_yolo,
        &chat,
    ) {
        Ok(s) => s,
        Err(e) => return reject(e),
    };
    session.continue_on_reset = app.store.continue_default();
    let id = session.id;
    if let Err(e) = app.insert_chat(session) {
        return reject(&format!("Could not create chat: {e}"));
    }
    app.send_from_phone(id, chat.text.trim().into());
    if let Some(session) = relay::sessions(app.sessions(), &[id].into())
        .into_iter()
        .find(|s| s.session_id == id)
    {
        let _ = tx.send(ClientMsg::ComputerChatCreated {
            request_id,
            session,
        });
    }
    refresh_relay(app);
}

fn handle_phone_workflow(
    app: &mut App,
    name: &str,
    request_id: Uuid,
    op: sc_core::protocol::WorkflowOp,
) {
    let Some(c) = app.remote.connections.get(name) else {
        return;
    };
    let tx = c.tx.clone();
    if app.config.disable_computer_relay || c.relay.capabilities.is_none() {
        let _ = tx.send(ClientMsg::ComputerError {
            request_id,
            message: "Phone access is disabled".into(),
        });
        return;
    }
    let Some(dir) = app.wf_global_dir() else {
        let _ = tx.send(ClientMsg::ComputerError {
            request_id,
            message: "Could not locate the workflows folder.".into(),
        });
        return;
    };
    let (reply, mutated) =
        relay::handle_workflow(&dir, app.config.allow_phone_workflows, request_id, op);
    let _ = tx.send(reply);
    if mutated {
        if let Some(c) = app.remote.connections.get_mut(name) {
            c.relay.checked = None;
        }
        app.refresh_workflows();
        app.show_toolbar();
        refresh_relay(app);
        workflow_sync::sync_all(app);
    }
}

fn handle_phone_rules(
    app: &mut App,
    name: &str,
    request_id: Uuid,
    id: Uuid,
    op: sc_core::rules::RuleOp,
) {
    let Some(c) = app.remote.connections.get(name) else {
        return;
    };
    let tx = c.tx.clone();
    let reply = if app.config.disable_computer_relay || c.relay.capabilities.is_none() {
        sc_core::rules::RuleReply::error("Phone access is disabled")
    } else {
        app.rules_for_phone(op)
    };
    let _ = tx.send(ClientMsg::ComputerRulesReply {
        request_id,
        id,
        reply,
    });
}

fn phone(app: &mut App, name: &str, request_id: Uuid, id: Uuid, action: Action) {
    let running_yolo = app.runs_with_full_access(id);
    let plan = matches!(&action, Action::Answer(a) if app.answers_plan(id, &a.id));
    // En hjälpagent från före den här versionen får sin chat när telefonen öppnar den.
    if app.store.session(id).ok().flatten().is_none()
        && let Ok(Some(task)) = app.store.task(id)
        && app
            .store
            .owned_sessions()
            .is_ok_and(|o| o.contains(&task.session_id))
    {
        app.ensure_helper(id);
    }
    let stored = app.store.session(id).ok().flatten();
    let parent = stored.as_ref().and_then(|s| s.parent);
    let leader_yolo = parent.is_some_and(|p| app.runs_with_full_access(p));
    let Some(c) = app
        .remote
        .connections
        .get_mut(name)
        .filter(|c| c.relay.advertised.is_some())
    else {
        return;
    };
    let tx = c.tx.clone();
    let owned = app.store.owned_sessions().unwrap_or_default();
    let leader = parent.and_then(|p| app.store.session(p).ok().flatten());
    let valid = relay::validate_chat(
        stored.as_ref(),
        owned.contains(&id),
        running_yolo,
        parent.map(|p| relay::Leader {
            session: leader.as_ref(),
            owned: owned.contains(&p),
            running_yolo: leader_yolo,
        }),
        plan,
        &action,
        &app.config,
    );
    if let Err(message) = valid {
        let _ = tx.send(ClientMsg::ComputerError {
            request_id,
            message: message.into(),
        });
        return;
    }
    if !matches!(
        action,
        Action::Archive(_) | Action::Delete | Action::Settings(_)
    ) {
        c.relay.watch(id);
    }
    let Some(s) = stored else { return };
    if app.session(id) != Some(&s) {
        app.reload();
    }
    if app.session(id) != Some(&s) {
        let _ = tx.send(ClientMsg::ComputerError {
            request_id,
            message: "Chat changed".into(),
        });
        return;
    }
    match action {
        Action::Open { helpers } => {
            if helpers && let Some(c) = app.remote.connections.get_mut(name) {
                c.relay.watch_tasks(id);
                for msg in c.relay.task_updates(&app.store) {
                    let _ = c.tx.send(msg);
                }
            }
            let t = app.transcript(id).clone();
            let _ = tx.send(relay::history_with_store(
                request_id,
                &s,
                &t,
                Some(&app.store),
            ));
            publish_queue(app, id);
        }
        Action::Answer(answer) => app.answer_approval(id, answer, "Phone"),
        Action::Send(text, attachments) => {
            app.send_from_phone_with_attachments(id, text, attachments);
        }
        Action::Enqueue(text, source, attachments) => {
            app.enqueue_from_with_attachments(id, text, source, true, attachments);
        }
        Action::Remove(key) => app.queue_action(id, key, false),
        Action::SendNow(key) => app.send_now_from_phone(id, key),
        Action::Cancel => app.stop_chat(id),
        Action::Archive(archived) => app.archive_chat(id, archived),
        Action::Delete => app.delete_chat(id),
        Action::Settings(settings) => {
            if let Err(message) = app.apply_phone_settings(id, settings) {
                let _ = tx.send(ClientMsg::ComputerError {
                    request_id,
                    message: message.into(),
                });
            }
            refresh_relay(app);
        }
    }
}

pub fn publish(app: &mut App, id: Uuid, out: &RunOutput) {
    if !app
        .session(id)
        .is_some_and(|s| s.target == sc_core::Target::Local && !s.archived)
    {
        return;
    }
    for c in app.remote.connections.values_mut() {
        if let Some(msg) = c.relay.output(id, out) {
            let _ = c.tx.send(msg);
        }
    }
}

/// Sends a push notification event for a local chat to all connected daemons with computer relay active.
pub fn push_computer(
    app: &App,
    session_id: Uuid,
    kind: sc_core::protocol::PushKind,
    request_id: Option<String>,
) {
    if app.config.disable_computer_relay {
        return;
    }
    let Some(session) = app
        .session(session_id)
        .filter(|s| s.target == sc_core::Target::Local && !s.archived)
    else {
        return;
    };
    let msg = ClientMsg::ComputerPush {
        session_id,
        kind,
        title: session.title.clone(),
        request_id,
    };
    for c in app.remote.connections.values() {
        if !c.lacks_computer_push && c.relay.capabilities.is_some() {
            let _ = c.tx.send(msg.clone());
        }
    }
}

/// Clears a held push notification for a local chat on all connected daemons.
pub fn push_computer_resolved(app: &App, session_id: Uuid, request_id: Option<String>) {
    if app.config.disable_computer_relay {
        return;
    }
    let msg = ClientMsg::ComputerPushResolved {
        session_id,
        request_id,
    };
    for c in app.remote.connections.values() {
        if !c.lacks_computer_push && c.relay.capabilities.is_some() {
            let _ = c.tx.send(msg.clone());
        }
    }
}

#[cfg(all(test, unix))]
mod integration;

#[test]
fn sync_tunnel_forwards_loopback_only() {
    let t = sc_core::config::targets_from_text("one user@vm")
        .unwrap()
        .remove(0);
    let command = tunnel_command(&t, 41001, 9091).unwrap();
    let args: Vec<_> = command.get_args().map(|s| s.to_str().unwrap()).collect();
    assert!(args.ends_with(&["-L", "127.0.0.1:41001:127.0.0.1:9091", "--", "user@vm"]));
    assert!(args.contains(&"ExitOnForwardFailure=yes"));
    assert!(args.contains(&"BatchMode=yes"));
}

#[test]
fn fail_pending_chat_replies_only_notifies_disconnected_vm() {
    let mut remotes = Remotes::default();
    let req_a = Uuid::new_v4();
    let req_b = Uuid::new_v4();
    let (tx_a, rx_a) = mpsc::channel();
    let (tx_b, rx_b) = mpsc::channel();
    remotes
        .pending_chat_replies
        .insert(req_a, ("vm-a".into(), tx_a));
    remotes
        .pending_chat_replies
        .insert(req_b, ("vm-b".into(), tx_b));

    remotes.fail_pending_chat_replies("vm-a", "Disconnected from VM vm-a");

    assert_eq!(
        rx_a.try_recv().unwrap(),
        (false, "Disconnected from VM vm-a".into())
    );
    assert!(rx_b.try_recv().is_err());
    assert!(!remotes.pending_chat_replies.contains_key(&req_a));
    assert!(remotes.pending_chat_replies.contains_key(&req_b));
}

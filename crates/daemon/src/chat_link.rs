//! Chat-to-chat bridge, waiter registry, access control, and VM ↔ Desktop routing.

use super::*;
use sc_core::Sender;
use sc_core::chat_link::{
    BridgeOp, BridgeRequest, BridgeResponse, BridgeTokens, CREATED_CHAT_LIMIT, CallerAuth,
    ChatSummary, CreateChat, DEFAULT_READ_LIMIT, MAX_READ_LIMIT, MAX_TRANSCRIPT_CHARS,
    MAX_WAIT_SECS, UNKNOWN_PROJECT, cap_reply_chars, check_access, configure_session,
    constant_time_eq, extract_transcript_from_events, extract_turn_reply, format_chat_list,
    format_chat_messages, format_incoming, format_projects, title_from,
};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::time::{Duration, Instant};

const MAX_BRIDGE_REQ_BYTES: usize = 2 * 1024 * 1024;
const BRIDGE_IO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub(super) enum WaitSignal {
    User { seq: u64, text: String },
    ApprovalRequested { seq: u64 },
    Done { seq: u64, status: RunStatus },
    QueueChanged,
    AccessDenied,
    Deleted,
}

const CHAT_DELETED: &str = "The target chat was deleted.";

struct ChatWaiter {
    id: Uuid,
    tx: mpsc::Sender<WaitSignal>,
}

pub(super) struct WaiterGuard<'a> {
    link: &'a ChatLink,
    session_id: Uuid,
    waiter_id: Uuid,
}

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        self.link.unregister_waiter(self.session_id, self.waiter_id);
    }
}

pub(super) type PendingComputerMap = Mutex<HashMap<Uuid, (Uuid, mpsc::Sender<(bool, String)>)>>;

pub(super) struct ChatLink {
    addr: String,
    shutdown: Arc<AtomicBool>,
    tokens: BridgeTokens,
    waiters: Mutex<HashMap<Uuid, Vec<ChatWaiter>>>,
    pending_computer: Arc<PendingComputerMap>,
}

impl ChatLink {
    pub(super) fn new() -> anyhow::Result<(ChatLink, TcpListener)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        Ok((
            ChatLink {
                addr,
                shutdown: Arc::new(AtomicBool::new(false)),
                tokens: BridgeTokens::default(),
                waiters: Mutex::new(HashMap::new()),
                pending_computer: Arc::new(Mutex::new(HashMap::new())),
            },
            listener,
        ))
    }

    pub(super) fn start_accept_thread(daemon: &Arc<Daemon>, listener: TcpListener) {
        let weak = Arc::downgrade(daemon);
        let shutdown = daemon.chat_link.shutdown.clone();
        let _ = std::thread::Builder::new()
            .name("chat-link-bridge".into())
            .spawn(move || accept_loop(weak, shutdown, listener));
    }

    pub(super) fn addr(&self) -> &str {
        &self.addr
    }

    pub(super) fn pending_computer_handle(&self) -> Arc<PendingComputerMap> {
        self.pending_computer.clone()
    }

    /// Mints a per-run capability token with 244 random bits (two UUIDv4s, 64 hex chars).
    pub(super) fn mint_token(&self, session_id: Uuid, full_access: bool) -> String {
        self.tokens.mint(session_id, full_access)
    }

    pub(super) fn revoke_token(&self, token: &str) {
        self.tokens.revoke(token);
    }

    #[cfg(test)]
    pub(super) fn active_token_count(&self) -> usize {
        self.tokens.active_count()
    }

    pub(super) fn authenticate(&self, token: &str) -> Option<CallerAuth> {
        if token.is_empty() {
            return None;
        }
        self.tokens.verify(token)
    }

    pub(super) fn reserve_creation(&self, token: &str) -> Result<(), &'static str> {
        self.tokens.reserve_creation(token)
    }

    pub(super) fn release_creation(&self, token: &str) {
        self.tokens.release_creation(token);
    }

    pub(super) fn register_waiter(
        &self,
        session_id: Uuid,
    ) -> (WaiterGuard<'_>, mpsc::Receiver<WaitSignal>) {
        let waiter_id = Uuid::new_v4();
        let (tx, rx) = mpsc::channel();
        let mut waiters = self.waiters.lock().unwrap();
        if !self.shutdown.load(Ordering::SeqCst) {
            waiters
                .entry(session_id)
                .or_default()
                .push(ChatWaiter { id: waiter_id, tx });
        }
        (
            WaiterGuard {
                link: self,
                session_id,
                waiter_id,
            },
            rx,
        )
    }

    fn unregister_waiter(&self, session_id: Uuid, waiter_id: Uuid) {
        let mut waiters = self.waiters.lock().unwrap();
        if let Some(list) = waiters.get_mut(&session_id) {
            list.retain(|w| w.id != waiter_id);
            if list.is_empty() {
                waiters.remove(&session_id);
            }
        }
    }

    pub(super) fn notify_waiters(&self, session_id: Uuid, signal: WaitSignal) {
        let mut waiters = self.waiters.lock().unwrap();
        if let Some(list) = waiters.get_mut(&session_id) {
            list.retain(|w| w.tx.send(signal.clone()).is_ok());
            if list.is_empty() {
                waiters.remove(&session_id);
            }
        }
    }

    pub(super) fn notify_server_msg(&self, msg: &ServerMsg) {
        let (session_id, signal) = match msg {
            ServerMsg::Event {
                session_id,
                seq,
                event: AgentEvent::User { text, .. },
                ..
            } => (
                *session_id,
                WaitSignal::User {
                    seq: *seq,
                    text: text.clone(),
                },
            ),
            ServerMsg::Event {
                session_id,
                seq,
                event: AgentEvent::ApprovalRequested { .. },
                ..
            } => (*session_id, WaitSignal::ApprovalRequested { seq: *seq }),
            ServerMsg::Done {
                session_id,
                seq,
                status,
                ..
            } => (
                *session_id,
                WaitSignal::Done {
                    seq: *seq,
                    status: *status,
                },
            ),
            _ => return,
        };
        self.notify_waiters(session_id, signal);
    }

    pub(super) fn register_pending_computer(
        &self,
        request_id: Uuid,
        computer_id: Uuid,
    ) -> mpsc::Receiver<(bool, String)> {
        let (tx, rx) = mpsc::channel();
        self.pending_computer
            .lock()
            .unwrap()
            .insert(request_id, (computer_id, tx));
        rx
    }

    pub(super) fn remove_pending_computer(&self, request_id: Uuid) {
        self.pending_computer.lock().unwrap().remove(&request_id);
    }

    /// Delivers a reply only if `computer_id` matches the computer that owns `request_id`.
    pub(super) fn deliver_computer_reply(
        &self,
        computer_id: Uuid,
        request_id: Uuid,
        ok: bool,
        text: String,
    ) -> bool {
        let tx = {
            let mut pending = self.pending_computer.lock().unwrap();
            if pending
                .get(&request_id)
                .is_some_and(|(cid, _)| *cid == computer_id)
            {
                pending.remove(&request_id).map(|(_, tx)| tx)
            } else {
                None
            }
        };
        if let Some(tx) = tx {
            let _ = tx.send((ok, text));
            true
        } else {
            false
        }
    }

    pub(super) fn stop(&self) {
        if !self.shutdown.swap(true, Ordering::SeqCst)
            && let Ok(addr) = self.addr.parse::<SocketAddr>()
        {
            let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(100));
        }
        self.waiters.lock().unwrap().clear();
        let senders: Vec<_> = {
            let mut pending = self.pending_computer.lock().unwrap();
            pending.drain().map(|(_, (_, tx))| tx).collect()
        };
        for tx in senders {
            let _ = tx.send((false, "Daemon shutting down.".into()));
        }
    }
}

impl Drop for ChatLink {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn fail_computer_pending(pending: &PendingComputerMap, computer_id: Uuid, reason: &str) {
    let senders: Vec<_> = {
        let mut map = pending.lock().unwrap();
        let ids: Vec<Uuid> = map
            .iter()
            .filter(|(_, (cid, _))| *cid == computer_id)
            .map(|(req_id, _)| *req_id)
            .collect();
        ids.into_iter()
            .filter_map(|req_id| map.remove(&req_id).map(|(_, tx)| tx))
            .collect()
    };
    for tx in senders {
        let _ = tx.send((false, reason.to_string()));
    }
}

fn accept_loop(weak: Weak<Daemon>, shutdown: Arc<AtomicBool>, listener: TcpListener) {
    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                let Some(daemon) = weak.upgrade() else {
                    break;
                };
                std::thread::spawn(move || handle_connection(daemon, stream));
            }
            Err(err) => {
                if shutdown.load(Ordering::SeqCst) || weak.strong_count() == 0 {
                    break;
                }
                if err.kind() != std::io::ErrorKind::Interrupted {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
}

fn handle_connection(daemon: Arc<Daemon>, mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(BRIDGE_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(BRIDGE_IO_TIMEOUT));

    let mut line = String::new();
    let read_res = {
        let mut reader = BufReader::new(&stream).take((MAX_BRIDGE_REQ_BYTES + 1) as u64);
        reader.read_line(&mut line)
    };
    let n = match read_res {
        Ok(n) => n,
        Err(_) => return,
    };
    if n == 0 {
        return;
    }

    let response = if line.len() > MAX_BRIDGE_REQ_BYTES {
        BridgeResponse {
            ok: false,
            text: "Bridge request exceeds maximum size.".into(),
        }
    } else {
        match serde_json::from_str::<BridgeRequest>(&line) {
            Ok(req) => daemon.handle_bridge_request(req),
            Err(e) => BridgeResponse {
                ok: false,
                text: format!("Invalid bridge request: {e}"),
            },
        }
    };

    if let Ok(mut payload) = serde_json::to_string(&response) {
        payload.push('\n');
        let _ = stream.write_all(payload.as_bytes());
        let _ = stream.flush();
    }
}

fn project_name(workdir: &str) -> String {
    let trimmed = workdir.trim().trim_end_matches(['/', '\\']);
    let name = trimmed
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(trimmed);
    if name.is_empty() {
        workdir.to_string()
    } else {
        name.to_string()
    }
}

fn summary_from_session(session: &SessionInfo, location: String) -> ChatSummary {
    ChatSummary {
        session_id: session.session_id,
        location,
        title: session.title.clone(),
        project: project_name(&session.workdir),
        provider: session.provider,
        full_access: session.yolo,
        running: session.running,
        needs_approval: session.needs_approval,
        archived: session.archived,
        online: true,
    }
}

fn normalize_read_limit(limit: usize) -> usize {
    if limit == 0 {
        DEFAULT_READ_LIMIT
    } else {
        limit.clamp(1, MAX_READ_LIMIT)
    }
}

fn resolve_vm_workflow(workdir: &Path, id: &str) -> Result<String, &'static str> {
    let proj_dir = sc_core::workflows::project_dir(workdir);
    if sc_core::workflows::exists(&proj_dir, id) {
        return sc_core::workflows::read(&proj_dir, id).map_err(|_| "Unknown workflow");
    }
    if let Some(global) = sc_core::workflows::global_dir() {
        sc_core::workflows::ensure_defaults(&global);
        if sc_core::workflows::exists(&global, id) {
            return sc_core::workflows::read(&global, id).map_err(|_| "Unknown workflow");
        }
    }
    Err("Unknown workflow")
}

impl Daemon {
    pub fn bridge_addr(&self) -> &str {
        self.chat_link.addr()
    }

    fn handle_bridge_request(self: &Arc<Self>, req: BridgeRequest) -> BridgeResponse {
        let Some(auth) = self.chat_link.authenticate(&req.token) else {
            return BridgeResponse {
                ok: false,
                text: "Unauthorized chat-to-chat bridge token.".into(),
            };
        };
        let outcome = match req.op {
            BridgeOp::ListProjects => self.handle_bridge_list_projects(auth, &req.token),
            BridgeOp::CreateChat(request) => {
                self.handle_bridge_create_chat(auth, &req.token, request)
            }
            BridgeOp::ListChats { include_archived } => {
                self.handle_bridge_list_chats(auth, include_archived)
            }
            BridgeOp::SendToChat {
                target_session_id,
                message,
                wait_seconds,
            } => self.handle_bridge_send_to_chat(auth, target_session_id, &message, wait_seconds),
            BridgeOp::ReadChat {
                target_session_id,
                limit,
                wait_seconds,
            } => self.handle_bridge_read_chat(auth, target_session_id, limit, wait_seconds),
            BridgeOp::SendImage { path, caption } => {
                self.handle_bridge_send_image(auth, &path, caption)
            }
        };
        match outcome {
            Ok(text) => BridgeResponse { ok: true, text },
            Err(text) => BridgeResponse { ok: false, text },
        }
    }

    fn vm_caller(
        &self,
        auth: CallerAuth,
        token: &str,
    ) -> Result<(SessionInfo, RunMode, bool, bool), String> {
        let runs = self.runs.lock().unwrap();
        let run = runs
            .get(&auth.session_id)
            .ok_or_else(|| "The caller turn has ended.".to_string())?;
        if !run
            .bridge_token
            .as_deref()
            .is_some_and(|t| constant_time_eq(t.as_bytes(), token.as_bytes()))
        {
            return Err("The caller turn has ended.".into());
        }
        let session = self
            .log
            .lock()
            .unwrap()
            .session(auth.session_id, &runs)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Only a running main chat can use project tools.".to_string())?;
        Ok((
            session,
            run.mode,
            run.yolo || auth.full_access,
            run.restrict_approvals,
        ))
    }

    fn vm_projects(&self) -> Result<Vec<Project>, String> {
        let runs = self.runs.lock().unwrap();
        let sessions = self
            .log
            .lock()
            .unwrap()
            .sessions(&runs)
            .map_err(|e| e.to_string())?;
        let mut seen = HashSet::new();
        let mut projects = Vec::new();
        for s in sessions {
            let path = s.workdir.trim();
            if path.is_empty() || !seen.insert(path.to_string()) {
                continue;
            }
            let mut project = Project::new(path, Target::Remote { name: "vm".into() });
            project.id = Uuid::new_v5(&Uuid::NAMESPACE_URL, path.as_bytes());
            projects.push(project);
        }
        Ok(projects)
    }

    fn handle_bridge_send_image(
        &self,
        auth: CallerAuth,
        raw_path: &str,
        caption: Option<String>,
    ) -> Result<String, String> {
        let runs = self.runs.lock().unwrap();
        let info = self
            .log
            .lock()
            .unwrap()
            .sessions(&runs)
            .map_err(|e| format!("Database error: {e}"))?
            .into_iter()
            .find(|s| s.session_id == auth.session_id)
            .ok_or_else(|| "Session not found.".to_string())?;
        drop(runs);
        let p = Path::new(raw_path);
        let resolved = if p.is_absolute() {
            p.to_path_buf()
        } else {
            Path::new(&info.workdir).join(p)
        };
        let image = sc_core::attachments::read_image_file(&resolved)?;
        self.emit(auth.session_id, info.provider, |seq| ServerMsg::Event {
            at: sc_core::now(),
            session_id: auth.session_id,
            seq,
            event: AgentEvent::Image {
                caption: caption.unwrap_or_default(),
                image,
            },
        });
        Ok(format!("Image sent to chat: {}", resolved.display()))
    }

    fn handle_bridge_list_projects(&self, auth: CallerAuth, token: &str) -> Result<String, String> {
        self.vm_caller(auth, token)?;
        let projects = self.vm_projects()?;
        Ok(format_projects(&projects))
    }

    fn handle_bridge_create_chat(
        self: &Arc<Self>,
        auth: CallerAuth,
        token: &str,
        request: CreateChat,
    ) -> Result<String, String> {
        let (caller, mode, full, restrict_approvals) = self.vm_caller(auth, token)?;
        if caller.created_by.is_some() {
            return Err(CREATED_CHAT_LIMIT.into());
        }
        let projects = self.vm_projects()?;
        let project = projects
            .into_iter()
            .find(|p| p.id == request.project_id)
            .ok_or(UNKNOWN_PROJECT)?;
        self.chat_link.reserve_creation(token)?;
        let mut defaults = Session::new(&project, caller.provider);
        defaults.model.clone_from(&caller.model);
        defaults.effort.clone_from(&caller.effort);
        defaults.workflow.clone_from(&caller.workflow);
        defaults.continue_on_reset = caller.continue_on_reset.unwrap_or(false);
        let mut chat = request.settings(&defaults, mode, full, !restrict_approvals);
        if request.workflow.is_none()
            && chat
                .workflow
                .as_deref()
                .is_some_and(|id| resolve_vm_workflow(Path::new(&project.path), id).is_err())
        {
            chat.workflow = None;
        }
        let creation = sc_core::protocol::VmChatCreation {
            workdir: project.path.clone(),
            chat,
            title: request.chat_title(),
            caller_id: caller.session_id,
            caller_title: caller.title.clone(),
            caller_location: "vm".into(),
            caller_agent: Some(caller.provider),
            restrict_approvals,
            wait_seconds: request.wait_seconds.min(MAX_WAIT_SECS),
        };
        let result = self.create_vm_agent_chat(creation, full);
        if result.is_err() {
            self.chat_link.release_creation(token);
        }
        result
    }

    pub(super) fn handle_remote_create_chat(
        self: &Arc<Self>,
        creation: sc_core::protocol::VmChatCreation,
    ) -> Result<String, String> {
        self.create_vm_agent_chat(creation, false)
    }

    fn create_vm_agent_chat(
        self: &Arc<Self>,
        mut creation: sc_core::protocol::VmChatCreation,
        caller_full_access: bool,
    ) -> Result<String, String> {
        let workdir = creation.workdir.trim().to_string();
        let dir = Path::new(&workdir);
        if workdir.is_empty() || !dir.is_absolute() || !dir.canonicalize().is_ok_and(|p| p.is_dir())
        {
            return Err("Project folder does not exist on the VM.".into());
        }
        // The daemon always enforces Full access OFF and approval restrictions itself.
        creation.chat.yolo = false;
        if creation.restrict_approvals && creation.chat.mode == RunMode::Auto {
            creation.chat.mode = RunMode::Manual;
        }
        let (workflow_known, instructions) = match creation.chat.workflow.as_deref() {
            None => (true, None),
            Some(id) => match resolve_vm_workflow(dir, id) {
                Ok(text) => (
                    true,
                    Some(sc_core::workflows::format_instructions(Some(&text))),
                ),
                Err(_) => (false, None),
            },
        };
        let mut project = Project::new(&workdir, Target::Local);
        project.id = Uuid::new_v5(&Uuid::NAMESPACE_URL, workdir.as_bytes());
        let installed = sc_adapters::discover::is_installed(creation.chat.provider.program());
        let session = configure_session(&project, &creation.chat, installed, workflow_known)?;
        let title = if creation.title.trim().is_empty() {
            title_from(&creation.chat.text)
        } else {
            title_from(&creation.title)
        };
        let formatted = format_incoming(
            &creation.caller_title,
            creation.caller_id,
            &creation.caller_location,
            &creation.chat.text,
        );
        let new_id = session.id;
        let spec = RunSpec {
            session_id: new_id,
            workdir,
            provider: session.leader,
            model: session.model,
            yolo: false,
            prompt: formatted,
            resume: None,
            delegation: true,
            effort: session.effort,
            instructions,
            edits_only: false,
            hidden: false,
            mode: session.mode,
            continue_on_reset: None,
            images: Vec::new(),
            attachments: Vec::new(),
            account: None,
        };
        let wait = creation.wait_seconds.min(MAX_WAIT_SECS);
        let (_guard, waiter_rx) = self.chat_link.register_waiter(new_id);
        let start_seq = {
            let mut runs = self.runs.lock().unwrap();
            let start_seq = self.log.lock().unwrap().last_seq(new_id);
            self.start_locked_with(
                spec,
                &mut runs,
                StartOptions {
                    title: Some(title),
                    created_by: Some(creation.caller_id),
                    sender: Some(Sender::Chat {
                        agent: creation.caller_agent,
                        title: creation.caller_title.clone(),
                    }),
                    restrict_approvals: creation.restrict_approvals,
                    notify_sessions: true,
                    ..Default::default()
                },
            )?;
            start_seq
        };
        if wait == 0 {
            return Ok(format!(
                "chat_id: {new_id}\nstatus: running\n\nStill in progress. Call read_chat with chat_id \"{new_id}\" later to get the reply."
            ));
        }

        let verify_access_now = || -> Result<(), String> {
            let runs = self.runs.lock().unwrap();
            let target = self
                .log
                .lock()
                .unwrap()
                .session(new_id, &runs)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Chat not found on VM.".to_string())?;
            let target_full_access = target.yolo || runs.get(&new_id).is_some_and(|r| r.yolo);
            check_access(
                creation.caller_id,
                caller_full_access,
                new_id,
                target_full_access,
            )
        };

        let deadline = Instant::now() + Duration::from_secs(wait);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match waiter_rx.recv_timeout(remaining) {
                Ok(WaitSignal::Deleted) => return Err(CHAT_DELETED.into()),
                Ok(WaitSignal::ApprovalRequested { seq }) if seq > start_seq => {
                    return Ok(format!(
                        "chat_id: {new_id}\nstatus: waiting_for_approval\n\nTarget chat is waiting for user approval. Call read_chat later."
                    ));
                }
                Ok(WaitSignal::Done { seq, status }) if seq > start_seq => {
                    verify_access_now()?;
                    let reply = self.turn_reply_between(new_id, start_seq, Some(seq));
                    let reply_text = if reply.is_empty() {
                        "(no text reply)".to_string()
                    } else {
                        reply
                    };
                    return Ok(format!(
                        "chat_id: {new_id}\nstatus: {}\n\nreply:\n{reply_text}",
                        status.id()
                    ));
                }
                Ok(_) => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("Daemon is shutting down.".into());
                }
            }
        }

        verify_access_now()?;
        let partial = self.turn_reply_between(new_id, start_seq, None);
        let mut text = format!(
            "chat_id: {new_id}\nstatus: running\n\nStill in progress. Call read_chat with chat_id \"{new_id}\" later to get the reply."
        );
        if !partial.is_empty() {
            text.push_str(&format!("\n\npartial reply so far:\n{partial}"));
        }
        Ok(text)
    }

    pub(super) fn session_provider(&self, session_id: Uuid) -> Option<sc_core::Provider> {
        let template = self.log.lock().unwrap().template(session_id);
        template.ok().flatten().map(|t| t.provider)
    }

    pub(super) fn session_title(&self, session_id: Uuid) -> String {
        let runs = self.runs.lock().unwrap();
        self.session_title_locked(&runs, session_id)
    }

    pub(super) fn session_title_locked(
        &self,
        runs: &HashMap<Uuid, Run>,
        session_id: Uuid,
    ) -> String {
        self.log
            .lock()
            .unwrap()
            .session(session_id, runs)
            .ok()
            .flatten()
            .map(|s| s.title)
            .unwrap_or_default()
    }

    fn handle_bridge_list_chats(
        &self,
        auth: CallerAuth,
        include_archived: bool,
    ) -> Result<String, String> {
        let mut summaries = Vec::new();
        {
            let runs = self.runs.lock().unwrap();
            let vm_sessions = self
                .log
                .lock()
                .unwrap()
                .sessions(&runs)
                .map_err(|e| e.to_string())?;
            for s in vm_sessions {
                if s.archived && !include_archived {
                    continue;
                }
                let mut summary = summary_from_session(&s, "vm".into());
                summary.full_access |= runs.get(&s.session_id).is_some_and(|r| r.yolo);
                summaries.push(summary);
            }
        }

        let online_computers = self.relay.lock().unwrap().online_computer_sessions();
        for (_computer_id, computer_name, sessions) in online_computers {
            let location = format!("computer:{computer_name}");
            for s in sessions {
                if s.archived && !include_archived {
                    continue;
                }
                summaries.push(summary_from_session(&s, location.clone()));
            }
        }

        Ok(format_chat_list(
            auth.session_id,
            auth.full_access,
            &summaries,
        ))
    }

    fn handle_bridge_send_to_chat(
        self: &Arc<Self>,
        auth: CallerAuth,
        target_id: Uuid,
        message: &str,
        wait_seconds: u64,
    ) -> Result<String, String> {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return Err("Missing `message`.".into());
        }
        if auth.session_id == target_id {
            check_access(
                auth.session_id,
                auth.full_access,
                target_id,
                auth.full_access,
            )?;
        }

        let caller_title = self.session_title(auth.session_id);
        let caller_agent = self.session_provider(auth.session_id);
        if let Some(res) = self.send_to_vm_chat(
            auth.session_id,
            &caller_title,
            "vm",
            caller_agent,
            auth.full_access,
            target_id,
            trimmed,
            wait_seconds,
        ) {
            return res;
        }

        // Not a VM session — look up on online desktop computers.
        let Some(found) = self
            .relay
            .lock()
            .unwrap()
            .find_online_computer_for_session(target_id)
        else {
            return Err("Chat not found (or computer is offline).".into());
        };
        check_access(
            auth.session_id,
            auth.full_access,
            target_id,
            found.session.yolo,
        )?;
        if found.session.archived {
            return Err("Target chat is archived.".into());
        }
        if !found.allow_chat_link {
            return Err(format!(
                "The desktop app on {} does not support chat-to-chat yet. Update SimpleCoding on that computer.",
                found.computer_name
            ));
        }

        let wait = wait_seconds.min(MAX_WAIT_SECS);
        let request_id = Uuid::new_v4();
        let rx = self
            .chat_link
            .register_pending_computer(request_id, found.computer_id);
        let sent = self.relay.lock().unwrap().send_to_computer(
            found.computer_id,
            ServerMsg::ComputerChatSend {
                request_id,
                caller_session_id: auth.session_id,
                caller_title,
                caller_location: "vm".into(),
                caller_agent,
                caller_full_access: auth.full_access,
                session_id: target_id,
                message: trimmed.to_string(),
                wait_seconds: wait,
            },
        );
        if !sent {
            self.chat_link.remove_pending_computer(request_id);
            return Err("Computer disconnected.".into());
        }

        match rx.recv_timeout(Duration::from_secs(wait.saturating_add(15))) {
            Ok((true, text)) => Ok(text),
            Ok((false, err)) => Err(err),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.chat_link.remove_pending_computer(request_id);
                Err("Timed out waiting for response from computer.".into())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.chat_link.remove_pending_computer(request_id);
                Err("Computer disconnected.".into())
            }
        }
    }

    fn handle_bridge_read_chat(
        &self,
        auth: CallerAuth,
        target_id: Uuid,
        limit: usize,
        wait_seconds: u64,
    ) -> Result<String, String> {
        if auth.session_id == target_id {
            check_access(
                auth.session_id,
                auth.full_access,
                target_id,
                auth.full_access,
            )?;
        }

        let limit = normalize_read_limit(limit);
        if let Some(res) = self.read_vm_chat(
            auth.session_id,
            auth.full_access,
            target_id,
            limit,
            wait_seconds,
        ) {
            return res;
        }

        let Some(found) = self
            .relay
            .lock()
            .unwrap()
            .find_online_computer_for_session(target_id)
        else {
            return Err("Chat not found (or computer is offline).".into());
        };
        check_access(
            auth.session_id,
            auth.full_access,
            target_id,
            found.session.yolo,
        )?;
        if !found.allow_chat_link {
            return Err(format!(
                "The desktop app on {} does not support chat-to-chat yet. Update SimpleCoding on that computer.",
                found.computer_name
            ));
        }

        let wait = wait_seconds.min(MAX_WAIT_SECS);
        let request_id = Uuid::new_v4();
        let rx = self
            .chat_link
            .register_pending_computer(request_id, found.computer_id);
        let sent = self.relay.lock().unwrap().send_to_computer(
            found.computer_id,
            ServerMsg::ComputerChatRead {
                request_id,
                caller_session_id: auth.session_id,
                caller_full_access: auth.full_access,
                session_id: target_id,
                limit,
                wait_seconds: wait,
            },
        );
        if !sent {
            self.chat_link.remove_pending_computer(request_id);
            return Err("Computer disconnected.".into());
        }

        match rx.recv_timeout(Duration::from_secs(wait.saturating_add(15))) {
            Ok((true, text)) => Ok(text),
            Ok((false, err)) => Err(err),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.chat_link.remove_pending_computer(request_id);
                Err("Timed out waiting for response from computer.".into())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.chat_link.remove_pending_computer(request_id);
                Err("Computer disconnected.".into())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn handle_remote_chat_send(
        self: &Arc<Self>,
        caller_session_id: Uuid,
        caller_title: &str,
        caller_location: &str,
        caller_agent: Option<sc_core::Provider>,
        caller_full_access: bool,
        target_session_id: Uuid,
        message: &str,
        wait_seconds: u64,
    ) -> Result<String, String> {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return Err("Missing `message`.".into());
        }
        if caller_session_id == target_session_id {
            check_access(
                caller_session_id,
                caller_full_access,
                target_session_id,
                caller_full_access,
            )?;
        }
        self.send_to_vm_chat(
            caller_session_id,
            caller_title,
            caller_location,
            caller_agent,
            caller_full_access,
            target_session_id,
            trimmed,
            wait_seconds,
        )
        .unwrap_or_else(|| Err("Chat not found on VM.".into()))
    }

    pub(super) fn handle_remote_chat_read(
        &self,
        caller_session_id: Uuid,
        caller_full_access: bool,
        target_session_id: Uuid,
        limit: usize,
        wait_seconds: u64,
    ) -> Result<String, String> {
        if caller_session_id == target_session_id {
            check_access(
                caller_session_id,
                caller_full_access,
                target_session_id,
                caller_full_access,
            )?;
        }
        let limit = normalize_read_limit(limit);
        self.read_vm_chat(
            caller_session_id,
            caller_full_access,
            target_session_id,
            limit,
            wait_seconds,
        )
        .unwrap_or_else(|| Err("Chat not found on VM.".into()))
    }

    #[allow(clippy::too_many_arguments)]
    fn send_to_vm_chat(
        self: &Arc<Self>,
        caller_id: Uuid,
        caller_title: &str,
        caller_location: &str,
        caller_agent: Option<sc_core::Provider>,
        caller_full_access: bool,
        target_id: Uuid,
        message: &str,
        wait_seconds: u64,
    ) -> Option<Result<String, String>> {
        let formatted = format_incoming(caller_title, caller_id, caller_location, message);
        let sender = Sender::Chat {
            agent: caller_agent,
            title: caller_title.into(),
        };
        let wait = wait_seconds.min(MAX_WAIT_SECS);
        let (_guard, waiter_rx) = self.chat_link.register_waiter(target_id);
        let mut turn_start_seq: Option<u64>;
        let queued_id: Option<Uuid>;

        let already_needs_approval = {
            let mut runs = self.runs.lock().unwrap();
            let target = match self.log.lock().unwrap().session(target_id, &runs) {
                Ok(Some(t)) => t,
                Ok(None) => return None,
                Err(e) => return Some(Err(e.to_string())),
            };
            let target_full_access = target.yolo || runs.get(&target_id).is_some_and(|r| r.yolo);
            if let Err(e) =
                check_access(caller_id, caller_full_access, target_id, target_full_access)
            {
                return Some(Err(e));
            }
            if target.archived {
                return Some(Err("Target chat is archived.".into()));
            }

            if self.updater.restarting() {
                let queued = self.enqueue_chat_locked(
                    &runs,
                    target_id,
                    formatted.clone(),
                    !caller_full_access,
                    sender.clone(),
                );
                if let Err(e) = queued {
                    return Some(Err(e.to_string()));
                }
                if let Err(e) = self.log.lock().unwrap().0.execute(
                    "UPDATE sessions SET paused=0 WHERE session_id=?",
                    [target_id.to_string()],
                ) {
                    return Some(Err(e.to_string()));
                }
                return Some(Ok("Message queued during VM restart.".into()));
            }
            if let Some(run) = runs.get(&target_id) {
                let needs_approval = run.handle.needs_approval();
                let qid = match self.enqueue_chat_locked(
                    &runs,
                    target_id,
                    formatted.clone(),
                    !caller_full_access,
                    sender.clone(),
                ) {
                    Ok(id) => id,
                    Err(e) => return Some(Err(e.to_string())),
                };
                // Like any queued message, it goes into a running Claude turn between steps.
                if let Err(e) = self.hand_over_queued(&runs, target_id) {
                    eprintln!("Queue: {e}");
                }
                turn_start_seq = None;
                queued_id = Some(qid);
                needs_approval
            } else {
                let spec_opt = match self.log.lock().unwrap().template(target_id) {
                    Ok(s) => s,
                    Err(e) => return Some(Err(e.to_string())),
                };
                let Some(mut spec) = spec_opt else {
                    return Some(Err("Target chat has no saved configuration.".into()));
                };
                if let Err(e) = check_access(caller_id, caller_full_access, target_id, spec.yolo) {
                    return Some(Err(e));
                }
                let start_seq = self.log.lock().unwrap().last_seq(target_id);
                spec.prompt = formatted.clone();
                let opts = StartOptions {
                    sender: Some(sender.clone()),
                    ..Default::default()
                };
                if let Err(e) = self.start_locked_with(spec, &mut runs, opts) {
                    return Some(Err(e));
                }
                if let Err(e) = self.hand_over_queued(&runs, target_id) {
                    eprintln!("Queue: {e}");
                }
                turn_start_seq = Some(start_seq);
                queued_id = None;
                false
            }
        };

        if wait == 0 {
            let status = if queued_id.is_some() {
                "queued"
            } else {
                "running"
            };
            return Some(Ok(format!(
                "chat_id: {target_id}\nstatus: {status}\n\nStill in progress. Call read_chat with chat_id \"{target_id}\" later to get the reply."
            )));
        }

        if queued_id.is_some() && already_needs_approval {
            return Some(Ok(format!(
                "chat_id: {target_id}\nstatus: waiting_for_approval\n\nTarget chat is waiting for user approval. Call read_chat later."
            )));
        }

        let verify_access_now = || -> Result<(), String> {
            let runs = self.runs.lock().unwrap();
            let target = self
                .log
                .lock()
                .unwrap()
                .session(target_id, &runs)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Chat not found on VM.".to_string())?;
            let target_full_access = target.yolo || runs.get(&target_id).is_some_and(|r| r.yolo);
            check_access(caller_id, caller_full_access, target_id, target_full_access)
        };

        enum Step {
            Return(Result<String, String>),
            CheckQueue,
            Continue,
        }

        let handle_signal = |signal: WaitSignal, turn_start_seq: &mut Option<u64>| -> Step {
            match signal {
                WaitSignal::Deleted => Step::Return(Err(CHAT_DELETED.into())),
                WaitSignal::AccessDenied => {
                    if !caller_full_access {
                        Step::Return(Err(
                            "Access denied: target chat enabled Full access while the message was queued. Turn on Full access for this chat first."
                                .into(),
                        ))
                    } else if turn_start_seq.is_none() {
                        Step::CheckQueue
                    } else {
                        Step::Continue
                    }
                }
                WaitSignal::User { seq, text } => {
                    if turn_start_seq.is_none() && text == formatted {
                        *turn_start_seq = Some(seq);
                    }
                    Step::Continue
                }
                WaitSignal::ApprovalRequested { seq } => {
                    if turn_start_seq.is_none_or(|start| seq > start) {
                        Step::Return(Ok(format!(
                            "chat_id: {target_id}\nstatus: waiting_for_approval\n\nTarget chat is waiting for user approval. Call read_chat later."
                        )))
                    } else {
                        Step::Continue
                    }
                }
                WaitSignal::Done { seq, status } => {
                    if let Some(start) = *turn_start_seq {
                        if seq > start {
                            if let Err(e) = verify_access_now() {
                                return Step::Return(Err(e));
                            }
                            let reply = self.turn_reply_between(target_id, start, Some(seq));
                            let reply_text = if reply.is_empty() {
                                "(no text reply)".to_string()
                            } else {
                                reply
                            };
                            Step::Return(Ok(format!(
                                "chat_id: {target_id}\nstatus: {}\n\nreply:\n{reply_text}",
                                status.id()
                            )))
                        } else {
                            Step::Continue
                        }
                    } else {
                        Step::CheckQueue
                    }
                }
                WaitSignal::QueueChanged => {
                    if turn_start_seq.is_none() {
                        Step::CheckQueue
                    } else {
                        Step::Continue
                    }
                }
            }
        };

        let deadline = Instant::now() + Duration::from_secs(wait);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let signal = match waiter_rx.recv_timeout(remaining) {
                Ok(s) => s,
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Some(Err("Daemon is shutting down.".into()));
                }
            };
            let mut need_queue_check = match handle_signal(signal, &mut turn_start_seq) {
                Step::Return(res) => return Some(res),
                Step::CheckQueue => true,
                Step::Continue => false,
            };

            while need_queue_check
                && turn_start_seq.is_none()
                && let Some(qid) = queued_id
            {
                need_queue_check = false;
                // Acquiring `self.runs` synchronizes with `RunOutput::Exit` / `advance()` / `change()`,
                // ensuring any follow-up `User` or `AccessDenied` signal is already queued in `waiter_rx`.
                let (is_running, in_queue, paused) = {
                    let runs = self.runs.lock().unwrap();
                    let log = self.log.lock().unwrap();
                    let is_running = runs.contains_key(&target_id);
                    let in_queue = log
                        .queue(target_id)
                        .map(|q| q.0.iter().any(|m| m.id == qid))
                        .unwrap_or(false);
                    let paused = log.is_paused(target_id).unwrap_or(false);
                    (is_running, in_queue, paused)
                };

                loop {
                    match waiter_rx.try_recv() {
                        Ok(sig) => match handle_signal(sig, &mut turn_start_seq) {
                            Step::Return(res) => return Some(res),
                            Step::CheckQueue => need_queue_check = true,
                            Step::Continue => {}
                        },
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            return Some(Err("Daemon is shutting down.".into()));
                        }
                    }
                }

                if turn_start_seq.is_some() || need_queue_check {
                    continue;
                }
                if !in_queue {
                    return Some(Err("Queued message was removed before it could run.".into()));
                }
                if paused && !is_running {
                    return Some(Ok(format!(
                        "chat_id: {target_id}\nstatus: queued (paused)\n\nTarget chat is paused. Call read_chat later."
                    )));
                }
                if !is_running {
                    return Some(Ok(format!(
                        "chat_id: {target_id}\nstatus: queued\n\nQueued message did not start. Call read_chat later."
                    )));
                }
            }
        }

        if let Some(start) = turn_start_seq {
            if let Err(e) = verify_access_now() {
                return Some(Err(e));
            }
            let partial = self.turn_reply_between(target_id, start, None);
            let mut text = format!(
                "chat_id: {target_id}\nstatus: running\n\nStill in progress. Call read_chat with chat_id \"{target_id}\" later to get the reply."
            );
            if !partial.is_empty() {
                text.push_str(&format!("\n\npartial reply so far:\n{partial}"));
            }
            Some(Ok(text))
        } else {
            Some(Ok(format!(
                "chat_id: {target_id}\nstatus: queued\n\nStill in progress. Call read_chat with chat_id \"{target_id}\" later to get the reply."
            )))
        }
    }

    fn read_vm_chat(
        &self,
        caller_id: Uuid,
        caller_full_access: bool,
        target_id: Uuid,
        limit: usize,
        wait_seconds: u64,
    ) -> Option<Result<String, String>> {
        let wait = wait_seconds.min(MAX_WAIT_SECS);
        let (_guard, waiter_rx) = self.chat_link.register_waiter(target_id);

        let (is_running, already_needs_approval, start_seq) = {
            let runs = self.runs.lock().unwrap();
            let log = self.log.lock().unwrap();
            let target = match log.session(target_id, &runs) {
                Ok(Some(t)) => t,
                Ok(None) => return None,
                Err(e) => return Some(Err(e.to_string())),
            };
            let target_full_access = target.yolo || runs.get(&target_id).is_some_and(|r| r.yolo);
            if let Err(e) =
                check_access(caller_id, caller_full_access, target_id, target_full_access)
            {
                return Some(Err(e));
            }
            (
                runs.contains_key(&target_id),
                runs.get(&target_id)
                    .is_some_and(|r| r.handle.needs_approval()),
                log.last_seq(target_id),
            )
        };

        if wait > 0 && is_running && !already_needs_approval {
            let deadline = Instant::now() + Duration::from_secs(wait);
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match waiter_rx.recv_timeout(remaining) {
                    Ok(WaitSignal::Done { seq, .. }) if seq > start_seq => break,
                    Ok(WaitSignal::ApprovalRequested { seq }) if seq > start_seq => break,
                    Ok(WaitSignal::Deleted) => return Some(Err(CHAT_DELETED.into())),
                    Ok(WaitSignal::AccessDenied) if !caller_full_access => {
                        return Some(Err(
                            "Access denied: target chat has Full access enabled, but this chat does not. \
                             Turn on Full access for this chat first."
                                .into(),
                        ));
                    }
                    Ok(
                        WaitSignal::User { .. }
                        | WaitSignal::QueueChanged
                        | WaitSignal::Done { .. }
                        | WaitSignal::ApprovalRequested { .. }
                        | WaitSignal::AccessDenied,
                    ) => continue,
                    Err(mpsc::RecvTimeoutError::Timeout) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Some(Err("Daemon is shutting down.".into()));
                    }
                }
            }
        }

        // Re-read authoritative state after any wait (also re-verifies Full access invariant).
        let (summary, queued_count, msgs) = {
            let runs = self.runs.lock().unwrap();
            let log = self.log.lock().unwrap();
            let target = match log.session(target_id, &runs) {
                Ok(Some(t)) => t,
                Ok(None) => return Some(Err("Chat not found on VM.".into())),
                Err(e) => return Some(Err(e.to_string())),
            };
            let target_full_access = target.yolo || runs.get(&target_id).is_some_and(|r| r.yolo);
            if let Err(e) =
                check_access(caller_id, caller_full_access, target_id, target_full_access)
            {
                return Some(Err(e));
            }
            let queued = log.queue(target_id).map(|q| q.0.len()).unwrap_or(0);
            let msgs = log.after(target_id, 0);
            let mut summary = summary_from_session(&target, "vm".into());
            summary.full_access = target_full_access;
            (summary, queued, msgs)
        };

        let events: Vec<AgentEvent> = msgs
            .into_iter()
            .filter_map(|m| match m {
                ServerMsg::Event { event, .. } => Some(event),
                _ => None,
            })
            .collect();
        let lines = extract_transcript_from_events(&events, limit);
        Some(Ok(format_chat_messages(&summary, queued_count, &lines)))
    }

    pub(super) fn turn_reply_between(
        &self,
        target_id: Uuid,
        start_seq: u64,
        end_seq: Option<u64>,
    ) -> String {
        let msgs = self.log.lock().unwrap().after(target_id, start_seq);
        let mut events = Vec::new();
        for msg in msgs {
            match msg {
                ServerMsg::Event { seq, event, .. } => {
                    if end_seq.is_some_and(|end| seq > end) {
                        break;
                    }
                    events.push(event);
                }
                ServerMsg::Done { seq, .. } if end_seq.is_none_or(|end| seq >= end) => {
                    break;
                }
                _ => {}
            }
        }
        let reply = extract_turn_reply(&events);
        cap_reply_chars(&reply, MAX_TRANSCRIPT_CHARS)
    }
}

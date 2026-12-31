//! Desktop loopback bridge and execution for chat-to-chat communication
//! (Local↔Local, Local→VM, and VM→Local).

use crate::app::{App, post};
use crate::chat::Item;
use sc_core::chat_link::{
    BridgeOp, BridgeRequest, BridgeResponse, ChatSummary, ChatTranscriptLine, DEFAULT_READ_LIMIT,
    MAX_READ_LIMIT, MAX_TRANSCRIPT_CHARS, MAX_WAIT_SECS, check_access, format_chat_list,
    format_chat_messages, format_incoming,
};
use sc_core::config::RemoteTarget;
use sc_core::protocol::ClientMsg;
use sc_core::{Provider, Role, RunStatus, Sender, Session, Target};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use uuid::Uuid;

const MAX_REQUEST_BYTES: u64 = 1024 * 1024;
const UI_POST_TIMEOUT: Duration = Duration::from_secs(10);

use sc_core::chat_link::{
    BridgeTokens, CREATED_CHAT_LIMIT, CallerAuth, CreateChat, UNKNOWN_PROJECT, configure_session,
    format_projects,
};

/// RAII lease that revokes a bridge capability token as soon as the owning run ends or fails.
pub struct BridgeLease {
    bridge: Arc<ChatBridge>,
    token: String,
    pub(crate) phone: bool,
}

impl BridgeLease {
    pub fn token(&self) -> &str {
        &self.token
    }
}

impl Drop for BridgeLease {
    fn drop(&mut self) {
        self.bridge.revoke(&self.token);
    }
}

type BridgeHandler = Arc<dyn Fn(CallerAuth, BridgeOp, String) -> BridgeResponse + Send + Sync>;

/// Loopback TCP server used by local `simplecoding mcp` child processes to talk to other chats.
pub struct ChatBridge {
    addr: String,
    tokens: BridgeTokens,
    handler: BridgeHandler,
}

impl ChatBridge {
    /// Starts the loopback TCP bridge bound to `127.0.0.1:0` and routes verified calls to `App`.
    pub fn start() -> std::io::Result<Arc<ChatBridge>> {
        Self::start_with_handler(handle_bridge_op)
    }

    /// Starts the loopback TCP bridge with a custom request handler (used in tests).
    pub fn start_with_handler<F>(handler: F) -> std::io::Result<Arc<ChatBridge>>
    where
        F: Fn(CallerAuth, BridgeOp, String) -> BridgeResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let bridge = Arc::new(ChatBridge {
            addr,
            tokens: BridgeTokens::default(),
            handler: Arc::new(handler),
        });
        let server = bridge.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server = server.clone();
                std::thread::spawn(move || {
                    server.handle_connection(stream);
                });
            }
        });
        Ok(bridge)
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Mints a random hex capability token (two UUIDv4 values; 244 random bits) for a running turn.
    pub fn mint(&self, session_id: Uuid, full_access: bool) -> String {
        self.tokens.mint(session_id, full_access)
    }

    /// Mints a token wrapped in an RAII lease that revokes it automatically on drop.
    pub fn mint_lease(
        self: &Arc<Self>,
        session_id: Uuid,
        full_access: bool,
        phone: bool,
    ) -> BridgeLease {
        let token = self.mint(session_id, full_access);
        BridgeLease {
            bridge: self.clone(),
            phone,
            token,
        }
    }

    /// Verifies a capability token in constant time across all active tokens.
    pub fn verify(&self, token: &str) -> Option<CallerAuth> {
        self.tokens.verify(token)
    }

    /// Revokes a previously minted capability token.
    pub fn revoke(&self, token: &str) {
        self.tokens.revoke(token);
    }

    fn handle_connection(&self, mut stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

        let reader_stream = match stream.try_clone() {
            Ok(s) => s,
            Err(_) => return,
        };
        let mut reader = BufReader::new(reader_stream.take(MAX_REQUEST_BYTES));
        let mut line = String::new();
        let response = match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => match serde_json::from_str::<BridgeRequest>(&line) {
                Ok(req) => match self.verify(&req.token) {
                    Some(auth) => (self.handler)(auth, req.op, req.token),
                    None => BridgeResponse {
                        ok: false,
                        text: "Unauthorized chat bridge token.".into(),
                    },
                },
                Err(_) => BridgeResponse {
                    ok: false,
                    text: "Invalid chat bridge request.".into(),
                },
            },
            Err(_) => return,
        };

        if let Ok(mut payload) = serde_json::to_string(&response) {
            payload.push('\n');
            let _ = stream.write_all(payload.as_bytes());
            let _ = stream.flush();
        }
    }
}

/// Kind of chat-to-chat operation being validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatOpKind {
    Send,
    Read,
}

/// Validates access to a local target chat.
///
/// Enforces:
/// - Rejects self-chat (`caller_id == target_id`).
/// - Target must exist and be `Target::Local`.
/// - Target must be locally owned (not merely synced from another computer).
/// - For `Send`, target must not be archived.
/// - Full access invariant: a caller without Full access cannot send to or read from a target
///   that has Full access enabled (`session.yolo || running_yolo`).
///
/// Note: Intentionally independent of `allow_phone_yolo` (chat-to-chat is separate from phone access).
pub fn validate_local_chat_access(
    caller_id: Uuid,
    caller_full_access: bool,
    target_id: Uuid,
    session: Option<&Session>,
    owned: bool,
    running_yolo: bool,
    op: ChatOpKind,
) -> Result<(), String> {
    if caller_id == target_id {
        return Err("A chat cannot talk to itself.".into());
    }
    // A helper agent's chat is not a target.
    let Some(s) = session.filter(|s| s.parent.is_none()) else {
        return Err(format!("Chat {target_id} not found."));
    };
    if s.target != Target::Local {
        return Err("Target chat is not a local chat on this computer.".into());
    }
    if !owned {
        return Err(
            "Target chat was synced from another computer and is not owned locally.".into(),
        );
    }
    if op == ChatOpKind::Send && s.archived {
        return Err("Target chat is archived.".into());
    }
    let target_full_access = s.yolo || running_yolo;
    check_access(caller_id, caller_full_access, target_id, target_full_access)
}

/// Validates access from a local caller to a remote (VM) target chat before forwarding.
pub fn validate_remote_chat_access(
    caller_id: Uuid,
    caller_full_access: bool,
    target_id: Uuid,
    session: &Session,
    remote_yolo: Option<bool>,
    op: ChatOpKind,
) -> Result<(), String> {
    if caller_id == target_id {
        return Err("A chat cannot talk to itself.".into());
    }
    if session.parent.is_some() {
        return Err(format!("Chat {target_id} not found."));
    }
    if op == ChatOpKind::Send && session.archived {
        return Err("Target chat is archived.".into());
    }
    let target_full_access = session.yolo || remote_yolo.unwrap_or(false);
    check_access(caller_id, caller_full_access, target_id, target_full_access)
}

const QUEUED_ACCESS_DENIED_MSG: &str = "Access denied: target chat enabled Full access while the message was queued. Turn on Full access for this chat first.";

/// Events delivered from the UI thread to a background thread waiting on a local chat turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitEvent {
    Done {
        status: RunStatus,
        before_msg_count: usize,
        open_assistant_offset: Option<(usize, usize)>,
    },
    ApprovalRequested {
        before_msg_count: usize,
        open_assistant_offset: Option<(usize, usize)>,
        queued: bool,
    },
    Paused,
    AccessDenied,
}

/// Registered waiter stored on `App::chat_waiters` for a target chat.
pub struct ChatWaiter {
    pub id: Uuid,
    /// `Some(qid)` while waiting for queued item `qid` to start its turn; `None` once running.
    pub pending_queue_id: Option<Uuid>,
    pub before_msg_count: usize,
    /// Index and prior byte length of an already-open assistant bubble when a queued message
    /// was injected into a running Claude turn (`handle.inject`).
    pub open_assistant_offset: Option<(usize, usize)>,
    pub tx: mpsc::Sender<WaitEvent>,
}

fn notify_turn_done_waiters(
    chat_waiters: &mut HashMap<Uuid, Vec<ChatWaiter>>,
    session_id: Uuid,
    status: RunStatus,
) {
    let Some(waiters) = chat_waiters.get_mut(&session_id) else {
        return;
    };
    let mut remaining = Vec::new();
    for w in waiters.drain(..) {
        if w.pending_queue_id.is_none() {
            let _ = w.tx.send(WaitEvent::Done {
                status,
                before_msg_count: w.before_msg_count,
                open_assistant_offset: w.open_assistant_offset,
            });
        } else {
            remaining.push(w);
        }
    }
    if remaining.is_empty() {
        chat_waiters.remove(&session_id);
    } else {
        *waiters = remaining;
    }
}

/// Notifies active waiters (`pending_queue_id.is_none()`) when a turn finishes.
pub(crate) fn notify_turn_done(app: &mut App, session_id: Uuid, status: RunStatus) {
    notify_turn_done_waiters(&mut app.chat_waiters, session_id, status);
}

fn notify_approval_requested_waiters(
    chat_waiters: &mut HashMap<Uuid, Vec<ChatWaiter>>,
    session_id: Uuid,
) {
    let Some(waiters) = chat_waiters.remove(&session_id) else {
        return;
    };
    for w in waiters {
        let _ = w.tx.send(WaitEvent::ApprovalRequested {
            before_msg_count: w.before_msg_count,
            open_assistant_offset: w.open_assistant_offset,
            queued: w.pending_queue_id.is_some(),
        });
    }
}

/// Notifies all waiters (both active and queued) when a turn requests tool approval.
pub(crate) fn notify_approval_requested(app: &mut App, session_id: Uuid) {
    notify_approval_requested_waiters(&mut app.chat_waiters, session_id);
}

fn mark_queued_started_waiters(
    chat_waiters: &mut HashMap<Uuid, Vec<ChatWaiter>>,
    session_id: Uuid,
    queue_item_id: Uuid,
    before_msg_count: usize,
    open_assistant_offset: Option<(usize, usize)>,
) {
    let Some(waiters) = chat_waiters.get_mut(&session_id) else {
        return;
    };
    for w in waiters.iter_mut() {
        if w.pending_queue_id == Some(queue_item_id) {
            w.pending_queue_id = None;
            w.before_msg_count = before_msg_count;
            w.open_assistant_offset = open_assistant_offset;
        }
    }
}

/// Transitions any waiter waiting on `queue_item_id` into active turn-waiting state.
pub(crate) fn mark_queued_started(
    app: &mut App,
    session_id: Uuid,
    queue_item_id: Uuid,
    before_msg_count: usize,
    open_assistant_offset: Option<(usize, usize)>,
) {
    mark_queued_started_waiters(
        &mut app.chat_waiters,
        session_id,
        queue_item_id,
        before_msg_count,
        open_assistant_offset,
    );
}

/// Notifies waiters for a queued item that failed to start when dequeued.
pub(crate) fn notify_queued_failed(
    app: &mut App,
    session_id: Uuid,
    queue_item_id: Uuid,
    before_msg_count: usize,
) {
    let Some(waiters) = app.chat_waiters.get_mut(&session_id) else {
        return;
    };
    let mut remaining = Vec::new();
    for w in waiters.drain(..) {
        if w.pending_queue_id == Some(queue_item_id) {
            let _ = w.tx.send(WaitEvent::Done {
                status: RunStatus::Error,
                before_msg_count,
                open_assistant_offset: None,
            });
        } else {
            remaining.push(w);
        }
    }
    if remaining.is_empty() {
        app.chat_waiters.remove(&session_id);
    } else {
        *waiters = remaining;
    }
}

fn notify_queued_access_denied_waiters(
    chat_waiters: &mut HashMap<Uuid, Vec<ChatWaiter>>,
    session_id: Uuid,
    queue_item_id: Uuid,
) {
    let Some(waiters) = chat_waiters.get_mut(&session_id) else {
        return;
    };
    let mut remaining = Vec::new();
    for w in waiters.drain(..) {
        if w.pending_queue_id == Some(queue_item_id) {
            let _ = w.tx.send(WaitEvent::AccessDenied);
        } else {
            remaining.push(w);
        }
    }
    if remaining.is_empty() {
        chat_waiters.remove(&session_id);
    } else {
        *waiters = remaining;
    }
}

/// Notifies waiters for a specific queued item that was blocked due to Full access policy.
pub(crate) fn notify_queued_access_denied(app: &mut App, session_id: Uuid, queue_item_id: Uuid) {
    notify_queued_access_denied_waiters(&mut app.chat_waiters, session_id, queue_item_id);
}

/// Notifies waiters for a specific queued item that was removed from the queue.
pub(crate) fn notify_queued_removed(app: &mut App, session_id: Uuid, queue_item_id: Uuid) {
    let Some(waiters) = app.chat_waiters.get_mut(&session_id) else {
        return;
    };
    let mut remaining = Vec::new();
    for w in waiters.drain(..) {
        if w.pending_queue_id == Some(queue_item_id) {
            let _ = w.tx.send(WaitEvent::Paused);
        } else {
            remaining.push(w);
        }
    }
    if remaining.is_empty() {
        app.chat_waiters.remove(&session_id);
    } else {
        *waiters = remaining;
    }
}

/// Notifies all still-queued waiters when `after_run` does not advance the queue.
pub(crate) fn notify_queued_paused(app: &mut App, session_id: Uuid) {
    let Some(waiters) = app.chat_waiters.get_mut(&session_id) else {
        return;
    };
    let mut remaining = Vec::new();
    for w in waiters.drain(..) {
        if w.pending_queue_id.is_some() {
            let _ = w.tx.send(WaitEvent::Paused);
        } else {
            remaining.push(w);
        }
    }
    if remaining.is_empty() {
        app.chat_waiters.remove(&session_id);
    } else {
        *waiters = remaining;
    }
}

struct RemovedWaiter {
    still_queued: bool,
    before_msg_count: usize,
    open_assistant_offset: Option<(usize, usize)>,
}

/// Removes a waiter by id and returns its prior state if it was still registered.
fn remove_waiter(app: &mut App, session_id: Uuid, waiter_id: Uuid) -> Option<RemovedWaiter> {
    let waiters = app.chat_waiters.get_mut(&session_id)?;
    let pos = waiters.iter().position(|w| w.id == waiter_id)?;
    let removed = waiters.remove(pos);
    if waiters.is_empty() {
        app.chat_waiters.remove(&session_id);
    }
    Some(RemovedWaiter {
        still_queued: removed.pending_queue_id.is_some(),
        before_msg_count: removed.before_msg_count,
        open_assistant_offset: removed.open_assistant_offset,
    })
}

/// Extracts assistant reply text (or error fallback) produced at or after `before_msg_count`.
///
/// When `open_assistant_offset` is `Some((idx, byte_len))`, any newly appended tail of the
/// previously-open assistant bubble at `items[idx]` (from an injected Claude prompt) is included
/// ahead of subsequent assistant messages at `items[before_msg_count..]`.
pub fn extract_reply_after(
    items: &[Item],
    before_msg_count: usize,
    open_assistant_offset: Option<(usize, usize)>,
) -> String {
    let mut assistant: Vec<&str> = Vec::new();
    if let Some((idx, byte_len)) = open_assistant_offset
        && idx < before_msg_count
        && let Some(item) = items.get(idx)
        && item.msg.role == Role::Assistant
        && byte_len <= item.msg.body.len()
        && item.msg.body.is_char_boundary(byte_len)
    {
        let tail = item.msg.body[byte_len..].trim();
        if !tail.is_empty() {
            assistant.push(tail);
        }
    }
    let slice = items.get(before_msg_count..).unwrap_or(&[]);
    assistant.extend(
        slice
            .iter()
            .filter(|i| i.msg.role == Role::Assistant)
            .map(|i| i.msg.body.trim())
            .filter(|s| !s.is_empty()),
    );
    let joined = if !assistant.is_empty() {
        assistant.join("\n\n")
    } else {
        slice
            .iter()
            .filter(|i| i.msg.role == Role::Error)
            .map(|i| i.msg.body.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    cap_chars(&joined, MAX_TRANSCRIPT_CHARS)
}

/// Extracts the last `limit` user/assistant/error lines from a transcript.
pub fn extract_transcript_lines(items: &[Item], limit: usize) -> Vec<ChatTranscriptLine> {
    if limit == 0 {
        return Vec::new();
    }
    let mut lines: Vec<ChatTranscriptLine> = items
        .iter()
        .filter(|i| matches!(i.msg.role, Role::User | Role::Assistant | Role::Error))
        .filter_map(|i| {
            let trimmed = i.msg.body.trim();
            if trimmed.is_empty() {
                return None;
            }
            Some(ChatTranscriptLine {
                role: i.msg.role,
                text: trimmed.to_string(),
            })
        })
        .collect();
    if lines.len() > limit {
        lines.drain(..lines.len() - limit);
    }
    lines
}

fn cap_chars(s: &str, max_chars: usize) -> String {
    const PREFIX: &str = "[...truncated...]\n";
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    let prefix_chars = PREFIX.chars().count();
    if max_chars <= prefix_chars {
        return s
            .chars()
            .rev()
            .take(max_chars)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
    }
    let keep = max_chars - prefix_chars;
    let tail: String = s.chars().skip(total - keep).collect();
    format!("{PREFIX}{tail}")
}

pub fn format_send_running(target_id: Uuid, partial: &str) -> String {
    let partial = partial.trim();
    if partial.is_empty() {
        format!("chat_id: {target_id}\nstatus: running\n\nStill in progress. Call read_chat later.")
    } else {
        format!(
            "chat_id: {target_id}\nstatus: running\n\n{partial}\n\n(Still in progress. Call read_chat later.)"
        )
    }
}

pub fn format_send_queued(target_id: Uuid, timed_out: bool) -> String {
    if timed_out {
        format!(
            "chat_id: {target_id}\nstatus: queued\n\nMessage is still queued behind the current turn. Call read_chat later."
        )
    } else {
        format!(
            "chat_id: {target_id}\nstatus: queued\n\nMessage queued behind the current turn. Call read_chat later."
        )
    }
}

pub fn format_send_waiting_approval(target_id: Uuid, partial: &str) -> String {
    let partial = partial.trim();
    if partial.is_empty() {
        format!(
            "chat_id: {target_id}\nstatus: waiting_for_approval\n\nThe target chat is waiting for user tool approval. Call read_chat later."
        )
    } else {
        format!(
            "chat_id: {target_id}\nstatus: waiting_for_approval\n\n{partial}\n\n(The target chat is waiting for user tool approval. Call read_chat later.)"
        )
    }
}

pub fn format_send_done(target_id: Uuid, status: RunStatus, reply: &str) -> String {
    let reply = reply.trim();
    let body = if reply.is_empty() {
        "(no response)"
    } else {
        reply
    };
    format!("chat_id: {target_id}\nstatus: {}\n\n{body}", status.id())
}

pub fn format_send_paused(target_id: Uuid) -> String {
    format!(
        "chat_id: {target_id}\nstatus: paused\n\nQueued message did not start because the target chat stopped or paused. Call read_chat later."
    )
}

/// Handle returned to a background thread when waiting on a local `send_to_chat` turn.
pub(crate) struct LocalSendWait {
    caller_id: Uuid,
    caller_full_access: bool,
    target_id: Uuid,
    waiter_id: Uuid,
    before_msg_count: usize,
    wait_seconds: u64,
    rx: mpsc::Receiver<WaitEvent>,
}

pub(crate) enum LocalSendOutcome {
    Immediate(BridgeResponse),
    Wait(LocalSendWait),
}

/// Handle returned to a background thread when waiting on a local `read_chat` call.
pub(crate) struct LocalReadWait {
    caller_id: Uuid,
    caller_full_access: bool,
    target_id: Uuid,
    waiter_id: Uuid,
    limit: usize,
    wait_seconds: u64,
    rx: mpsc::Receiver<WaitEvent>,
}

pub(crate) enum LocalReadOutcome {
    Immediate(BridgeResponse),
    Wait(LocalReadWait),
}

fn find_session_and_reload(app: &mut App, target_id: Uuid) -> Option<Session> {
    if let Some(s) = app.session(target_id).cloned() {
        return Some(s);
    }
    let stored = app.store.session(target_id).ok().flatten()?;
    app.reload();
    app.session(target_id).cloned().or(Some(stored))
}

fn local_summary(app: &App, s: &Session) -> ChatSummary {
    let project = app
        .project_name(s.project_id)
        .unwrap_or(&s.workdir)
        .to_string();
    ChatSummary {
        session_id: s.id,
        location: "local".into(),
        title: s.title.clone(),
        project,
        provider: s.leader,
        full_access: s.yolo || app.runs_with_full_access(s.id),
        running: app.is_chat_running(s.id),
        needs_approval: app.needs_approval(s.id),
        archived: s.archived,
        online: true,
    }
}

/// Executes the UI-thread portion of sending a message to a strictly local chat.
/// Used for both Local→Local and VM→Local (`ComputerChatSend`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn start_local_send(
    app: &mut App,
    caller_id: Uuid,
    caller_title: &str,
    caller_location: &str,
    caller_agent: Option<Provider>,
    caller_full_access: bool,
    target_id: Uuid,
    message: &str,
    wait_seconds: u64,
) -> LocalSendOutcome {
    if message.trim().is_empty() {
        return LocalSendOutcome::Immediate(BridgeResponse {
            ok: false,
            text: "Message cannot be empty.".into(),
        });
    }
    let session = find_session_and_reload(app, target_id);
    let owned = app
        .store
        .owned_sessions()
        .is_ok_and(|o| o.contains(&target_id));
    let running_yolo = app.runs_with_full_access(target_id);
    if let Err(err) = validate_local_chat_access(
        caller_id,
        caller_full_access,
        target_id,
        session.as_ref(),
        owned,
        running_yolo,
        ChatOpKind::Send,
    ) {
        return LocalSendOutcome::Immediate(BridgeResponse {
            ok: false,
            text: err,
        });
    }

    let formatted = format_incoming(caller_title, caller_id, caller_location, message);
    let sender = Sender::Chat {
        agent: caller_agent,
        title: caller_title.into(),
    };
    let wait_seconds = wait_seconds.min(MAX_WAIT_SECS);

    if !app.is_chat_running(target_id) {
        start_idle_send(
            app,
            caller_id,
            caller_full_access,
            target_id,
            &formatted,
            wait_seconds,
            false,
            sender,
        )
    } else {
        let queue_item_id = {
            let q = app.queued.entry(target_id).or_default();
            let queue_id = q.add_from(formatted, sender);
            if !caller_full_access {
                q.mark_no_full_access(queue_id);
            }
            queue_id
        };
        app.save_queue(target_id);
        app.show_extras();
        // Like any queued message, it goes into a running Claude turn between steps.
        app.hand_over(target_id);
        if wait_seconds == 0 {
            return LocalSendOutcome::Immediate(BridgeResponse {
                ok: true,
                text: format_send_queued(target_id, false),
            });
        }
        if app.needs_approval(target_id) {
            return LocalSendOutcome::Immediate(BridgeResponse {
                ok: true,
                text: format_send_waiting_approval(target_id, ""),
            });
        }
        let before_msg_count = app.transcript(target_id).items.len();
        let (tx, rx) = mpsc::channel();
        let waiter_id = Uuid::new_v4();
        app.chat_waiters
            .entry(target_id)
            .or_default()
            .push(ChatWaiter {
                id: waiter_id,
                pending_queue_id: Some(queue_item_id),
                before_msg_count,
                open_assistant_offset: None,
                tx,
            });
        LocalSendOutcome::Wait(LocalSendWait {
            caller_id,
            caller_full_access,
            target_id,
            waiter_id,
            before_msg_count,
            wait_seconds,
            rx,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn start_idle_send(
    app: &mut App,
    caller_id: Uuid,
    caller_full_access: bool,
    target_id: Uuid,
    formatted: &str,
    wait_seconds: u64,
    phone: bool,
    sender: Sender,
) -> LocalSendOutcome {
    let before_msg_count = app.transcript(target_id).items.len();
    app.start_turn_as(target_id, formatted, phone, sender);
    if !app.is_chat_running(target_id) {
        let err = extract_reply_after(&app.transcript(target_id).items, before_msg_count, None);
        let text = if err.is_empty() {
            "Failed to start target chat.".into()
        } else {
            err
        };
        return LocalSendOutcome::Immediate(BridgeResponse { ok: false, text });
    }
    if wait_seconds == 0 {
        return LocalSendOutcome::Immediate(BridgeResponse {
            ok: true,
            text: format_send_running(target_id, ""),
        });
    }
    let (tx, rx) = mpsc::channel();
    let waiter_id = Uuid::new_v4();
    app.chat_waiters
        .entry(target_id)
        .or_default()
        .push(ChatWaiter {
            id: waiter_id,
            pending_queue_id: None,
            before_msg_count,
            open_assistant_offset: None,
            tx,
        });
    LocalSendOutcome::Wait(LocalSendWait {
        caller_id,
        caller_full_access,
        target_id,
        waiter_id,
        before_msg_count,
        wait_seconds,
        rx,
    })
}

/// Blocks a background thread waiting for a local `send_to_chat` turn, then reads back the reply.
pub(crate) fn await_local_send(wait: LocalSendWait) -> BridgeResponse {
    let event = match wait.rx.recv_timeout(Duration::from_secs(wait.wait_seconds)) {
        Ok(ev) => Some(ev),
        Err(mpsc::RecvTimeoutError::Timeout) => None,
        Err(mpsc::RecvTimeoutError::Disconnected) => Some(WaitEvent::Paused),
    };

    let caller_id = wait.caller_id;
    let caller_full_access = wait.caller_full_access;
    let target_id = wait.target_id;
    let waiter_id = wait.waiter_id;
    let fallback_before = wait.before_msg_count;

    post_ui(move |app| {
        let removed = remove_waiter(app, target_id, waiter_id);
        let (still_queued, before_from_waiter, offset_from_waiter) = removed
            .map_or((false, fallback_before, None), |r| {
                (r.still_queued, r.before_msg_count, r.open_assistant_offset)
            });

        if matches!(event, Some(WaitEvent::AccessDenied)) {
            return BridgeResponse {
                ok: false,
                text: QUEUED_ACCESS_DENIED_MSG.into(),
            };
        }

        let session = app.session(target_id).cloned();
        if session.is_none() {
            return BridgeResponse {
                ok: false,
                text: format!("Chat {target_id} no longer exists."),
            };
        }
        let owned = app
            .store
            .owned_sessions()
            .is_ok_and(|o| o.contains(&target_id));
        let running_yolo = app.runs_with_full_access(target_id);
        if let Err(err) = validate_local_chat_access(
            caller_id,
            caller_full_access,
            target_id,
            session.as_ref(),
            owned,
            running_yolo,
            ChatOpKind::Read,
        ) {
            return BridgeResponse {
                ok: false,
                text: err,
            };
        }

        match event {
            Some(WaitEvent::AccessDenied) => unreachable!(),
            Some(WaitEvent::Done {
                status,
                before_msg_count,
                open_assistant_offset,
            }) => {
                let reply = extract_reply_after(
                    &app.transcript(target_id).items,
                    before_msg_count,
                    open_assistant_offset,
                );
                BridgeResponse {
                    ok: true,
                    text: format_send_done(target_id, status, &reply),
                }
            }
            Some(WaitEvent::ApprovalRequested {
                before_msg_count,
                open_assistant_offset,
                queued,
            }) => {
                let partial = if queued {
                    String::new()
                } else {
                    extract_reply_after(
                        &app.transcript(target_id).items,
                        before_msg_count,
                        open_assistant_offset,
                    )
                };
                BridgeResponse {
                    ok: true,
                    text: format_send_waiting_approval(target_id, &partial),
                }
            }
            Some(WaitEvent::Paused) => BridgeResponse {
                ok: true,
                text: format_send_paused(target_id),
            },
            None => {
                if still_queued {
                    if app.needs_approval(target_id) {
                        BridgeResponse {
                            ok: true,
                            text: format_send_waiting_approval(target_id, ""),
                        }
                    } else {
                        BridgeResponse {
                            ok: true,
                            text: format_send_queued(target_id, true),
                        }
                    }
                } else if app.needs_approval(target_id) {
                    let partial = extract_reply_after(
                        &app.transcript(target_id).items,
                        before_from_waiter,
                        offset_from_waiter,
                    );
                    BridgeResponse {
                        ok: true,
                        text: format_send_waiting_approval(target_id, &partial),
                    }
                } else if app.is_chat_running(target_id) {
                    let partial = extract_reply_after(
                        &app.transcript(target_id).items,
                        before_from_waiter,
                        offset_from_waiter,
                    );
                    BridgeResponse {
                        ok: true,
                        text: format_send_running(target_id, &partial),
                    }
                } else {
                    let status = app
                        .session(target_id)
                        .map(|s| s.status)
                        .unwrap_or(RunStatus::Done);
                    let reply = extract_reply_after(
                        &app.transcript(target_id).items,
                        before_from_waiter,
                        offset_from_waiter,
                    );
                    BridgeResponse {
                        ok: true,
                        text: format_send_done(target_id, status, &reply),
                    }
                }
            }
        }
    })
}

fn read_local_now(app: &mut App, target_id: Uuid, limit: usize) -> BridgeResponse {
    let Some(session) = app.session(target_id).cloned() else {
        return BridgeResponse {
            ok: false,
            text: format!("Chat {target_id} not found."),
        };
    };
    let summary = local_summary(app, &session);
    let queued = app.queued.get(&target_id).map_or(0, |q| q.0.len());
    let lines = extract_transcript_lines(&app.transcript(target_id).items, limit);
    BridgeResponse {
        ok: true,
        text: format_chat_messages(&summary, queued, &lines),
    }
}

/// Executes the UI-thread portion of reading a strictly local chat.
/// Used for both Local→Local and VM→Local (`ComputerChatRead`).
pub(crate) fn start_local_read(
    app: &mut App,
    caller_id: Uuid,
    caller_full_access: bool,
    target_id: Uuid,
    limit: usize,
    wait_seconds: u64,
) -> LocalReadOutcome {
    let session = find_session_and_reload(app, target_id);
    let owned = app
        .store
        .owned_sessions()
        .is_ok_and(|o| o.contains(&target_id));
    let running_yolo = app.runs_with_full_access(target_id);
    if let Err(err) = validate_local_chat_access(
        caller_id,
        caller_full_access,
        target_id,
        session.as_ref(),
        owned,
        running_yolo,
        ChatOpKind::Read,
    ) {
        return LocalReadOutcome::Immediate(BridgeResponse {
            ok: false,
            text: err,
        });
    }

    let limit = if limit == 0 {
        DEFAULT_READ_LIMIT
    } else {
        limit.clamp(1, MAX_READ_LIMIT)
    };
    let wait_seconds = wait_seconds.min(MAX_WAIT_SECS);

    if wait_seconds > 0 && app.is_chat_running(target_id) && !app.needs_approval(target_id) {
        let (tx, rx) = mpsc::channel();
        let waiter_id = Uuid::new_v4();
        app.chat_waiters
            .entry(target_id)
            .or_default()
            .push(ChatWaiter {
                id: waiter_id,
                pending_queue_id: None,
                before_msg_count: 0,
                open_assistant_offset: None,
                tx,
            });
        LocalReadOutcome::Wait(LocalReadWait {
            caller_id,
            caller_full_access,
            target_id,
            waiter_id,
            limit,
            wait_seconds,
            rx,
        })
    } else {
        LocalReadOutcome::Immediate(read_local_now(app, target_id, limit))
    }
}

/// Blocks a background thread waiting for a running local chat, then reads its transcript.
pub(crate) fn await_local_read(wait: LocalReadWait) -> BridgeResponse {
    let _ = wait.rx.recv_timeout(Duration::from_secs(wait.wait_seconds));
    let caller_id = wait.caller_id;
    let caller_full_access = wait.caller_full_access;
    let target_id = wait.target_id;
    let waiter_id = wait.waiter_id;
    let limit = wait.limit;

    post_ui(move |app| {
        remove_waiter(app, target_id, waiter_id);
        let session = app.session(target_id).cloned();
        let owned = app
            .store
            .owned_sessions()
            .is_ok_and(|o| o.contains(&target_id));
        let running_yolo = app.runs_with_full_access(target_id);
        if let Err(err) = validate_local_chat_access(
            caller_id,
            caller_full_access,
            target_id,
            session.as_ref(),
            owned,
            running_yolo,
            ChatOpKind::Read,
        ) {
            return BridgeResponse {
                ok: false,
                text: err,
            };
        }
        read_local_now(app, target_id, limit)
    })
}

fn list_chats_on_ui(
    app: &App,
    caller_id: Uuid,
    caller_full_access: bool,
    include_archived: bool,
) -> BridgeResponse {
    let owned = app.store.owned_sessions().unwrap_or_default();
    let mut summaries = Vec::new();
    for s in app.sessions() {
        if s.archived && !include_archived {
            continue;
        }
        let project = app
            .project_name(s.project_id)
            .unwrap_or(&s.workdir)
            .to_string();
        match &s.target {
            Target::Local => {
                if !owned.contains(&s.id) {
                    continue;
                }
                summaries.push(ChatSummary {
                    session_id: s.id,
                    location: "local".into(),
                    title: s.title.clone(),
                    project,
                    provider: s.leader,
                    full_access: s.yolo || app.runs_with_full_access(s.id),
                    running: app.is_chat_running(s.id),
                    needs_approval: app.needs_approval(s.id),
                    archived: s.archived,
                    online: true,
                });
            }
            Target::Remote { name } => {
                let online = app.remote.is_connected(name);
                let remote_info = app.remote.remote_session_info(name, s.id);
                summaries.push(ChatSummary {
                    session_id: s.id,
                    location: format!("vm:{name}"),
                    title: s.title.clone(),
                    project,
                    provider: s.leader,
                    full_access: s.yolo || remote_info.is_some_and(|i| i.yolo),
                    running: app.is_chat_running(s.id)
                        || remote_info.is_some_and(|i| i.running)
                        || (online && s.status == RunStatus::Running),
                    needs_approval: app.needs_approval(s.id)
                        || remote_info.is_some_and(|i| i.needs_approval),
                    archived: s.archived,
                    online,
                });
            }
        }
    }
    BridgeResponse {
        ok: true,
        text: format_chat_list(caller_id, caller_full_access, &summaries),
    }
}

pub(crate) struct RemoteWait {
    pub(crate) vm_name: String,
    pub(crate) request_id: Uuid,
    pub(crate) timeout_secs: u64,
    pub(crate) rx: mpsc::Receiver<(bool, String)>,
    pub(crate) release: Option<(Arc<ChatBridge>, String)>,
}

pub(crate) struct RemoteDial {
    vm_name: String,
    target: RemoteTarget,
    token: String,
    request_id: Uuid,
    msg: ClientMsg,
    timeout_secs: u64,
}

pub(crate) enum BridgeAction {
    Immediate(BridgeResponse),
    WaitLocalSend(LocalSendWait),
    WaitLocalRead(LocalReadWait),
    WaitRemote(RemoteWait),
    DialRemote(Box<RemoteDial>),
}

fn prepare_remote_action(
    app: &mut App,
    vm_name: String,
    request_id: Uuid,
    msg: ClientMsg,
    wait_seconds: u64,
) -> BridgeAction {
    let timeout_secs = wait_seconds.min(MAX_WAIT_SECS).saturating_add(20);
    if let Some(rx) = app
        .remote
        .send_chat_if_connected(&vm_name, request_id, &msg)
    {
        return BridgeAction::WaitRemote(RemoteWait {
            vm_name,
            request_id,
            timeout_secs,
            rx,
            release: None,
        });
    }
    match crate::remote::dial_params(app, &vm_name) {
        Ok((target, token)) => BridgeAction::DialRemote(Box::new(RemoteDial {
            vm_name,
            target,
            token,
            request_id,
            msg,
            timeout_secs,
        })),
        Err(err) => BridgeAction::Immediate(BridgeResponse {
            ok: false,
            text: err,
        }),
    }
}

fn await_remote_reply(wait: RemoteWait) -> BridgeResponse {
    match wait.rx.recv_timeout(Duration::from_secs(wait.timeout_secs)) {
        Ok((ok, text)) => {
            if !ok && let Some((bridge, token)) = wait.release {
                bridge.tokens.release_creation(&token);
            }
            BridgeResponse { ok, text }
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            let request_id = wait.request_id;
            post(move |app| {
                app.remote.pending_chat_replies.remove(&request_id);
            });
            BridgeResponse {
                ok: false,
                text: format!("Timed out waiting for response from VM {}.", wait.vm_name),
            }
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => BridgeResponse {
            ok: false,
            text: format!(
                "Connection to VM {} closed while waiting for response.",
                wait.vm_name
            ),
        },
    }
}

fn finish_remote_dial(dial: RemoteDial) -> BridgeResponse {
    let pair = match crate::remote::dial_for_chat(&dial.target, &dial.token) {
        Ok(pair) => pair,
        Err(err) => {
            return BridgeResponse {
                ok: false,
                text: err,
            };
        }
    };
    let vm_name = dial.vm_name.clone();
    let request_id = dial.request_id;
    let msg = dial.msg;
    let timeout_secs = dial.timeout_secs;

    let (tx, rx) = mpsc::channel();
    post(move |app| {
        let res = crate::remote::finish_chat_connect(app, &vm_name, pair, request_id, msg);
        let _ = tx.send(res);
    });

    match rx.recv_timeout(UI_POST_TIMEOUT) {
        Ok(Ok(reply_rx)) => await_remote_reply(RemoteWait {
            vm_name: dial.vm_name,
            request_id,
            timeout_secs,
            rx: reply_rx,
            release: None,
        }),
        Ok(Err(err)) => BridgeResponse {
            ok: false,
            text: err,
        },
        Err(_) => BridgeResponse {
            ok: false,
            text: "Desktop UI thread did not respond.".into(),
        },
    }
}

fn post_ui(f: impl FnOnce(&mut App) -> BridgeResponse + Send + 'static) -> BridgeResponse {
    let (tx, rx) = mpsc::channel();
    post(move |app| {
        let _ = tx.send(f(app));
    });
    match rx.recv_timeout(UI_POST_TIMEOUT) {
        Ok(resp) => resp,
        Err(_) => BridgeResponse {
            ok: false,
            text: "Desktop UI thread did not respond.".into(),
        },
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DispatchState {
    Pending,
    Started,
    TimedOut,
}

fn dispatch_local_send_image(
    app: &mut App,
    auth: CallerAuth,
    raw_path: &str,
    caption: Option<String>,
) -> BridgeResponse {
    let Some(session) = app.session(auth.session_id).cloned() else {
        return BridgeResponse {
            ok: false,
            text: "Session not found.".into(),
        };
    };
    let p = std::path::Path::new(raw_path);
    let resolved = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::path::Path::new(&session.workdir).join(p)
    };
    let image = match sc_core::attachments::read_image_file(&resolved) {
        Ok(img) => img,
        Err(e) => return BridgeResponse { ok: false, text: e },
    };
    let caption_text = caption.unwrap_or_default();
    let event = sc_core::AgentEvent::Image {
        caption: caption_text,
        image,
    };
    let out = sc_adapters::process::RunOutput::Event(event);
    crate::remote::publish(app, auth.session_id, &out);
    app.on_output(auth.session_id, out);
    BridgeResponse {
        ok: true,
        text: format!("Image sent to chat: {}", resolved.display()),
    }
}

fn handle_bridge_op(auth: CallerAuth, op: BridgeOp, token: String) -> BridgeResponse {
    let is_create = matches!(op, BridgeOp::CreateChat(_));
    let state = is_create.then(|| Arc::new(Mutex::new(DispatchState::Pending)));
    let state_ui = state.clone();
    let (tx, rx) = mpsc::channel();
    post(move |app| {
        if let Some(state) = &state_ui {
            let mut s = state.lock().unwrap();
            if *s == DispatchState::TimedOut {
                return;
            }
            *s = DispatchState::Started;
        }
        let action = match op {
            BridgeOp::ListProjects | BridgeOp::CreateChat(_) => {
                project_action(app, auth, &token, op).unwrap_or_else(|text| {
                    BridgeAction::Immediate(BridgeResponse { ok: false, text })
                })
            }
            BridgeOp::ListChats { include_archived } => BridgeAction::Immediate(list_chats_on_ui(
                app,
                auth.session_id,
                auth.full_access,
                include_archived,
            )),
            BridgeOp::SendToChat {
                target_session_id,
                message,
                wait_seconds,
            } => dispatch_local_bridge_send(app, auth, target_session_id, message, wait_seconds),
            BridgeOp::ReadChat {
                target_session_id,
                limit,
                wait_seconds,
            } => dispatch_local_bridge_read(app, auth, target_session_id, limit, wait_seconds),
            BridgeOp::SendImage { path, caption } => {
                BridgeAction::Immediate(dispatch_local_send_image(app, auth, &path, caption))
            }
        };
        let _ = tx.send(action);
    });
    let action = match rx.recv_timeout(UI_POST_TIMEOUT) {
        Ok(a) => a,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // If create_chat already started on the UI thread, wait for its result so we
            // never report a failure for a chat that was actually created.
            let already_started = state.as_ref().is_some_and(|st| {
                let mut s = st.lock().unwrap();
                if *s == DispatchState::Pending {
                    *s = DispatchState::TimedOut;
                    false
                } else {
                    true
                }
            });
            if already_started {
                match rx.recv() {
                    Ok(a) => a,
                    Err(_) => {
                        return BridgeResponse {
                            ok: false,
                            text: "Desktop UI thread did not respond.".into(),
                        };
                    }
                }
            } else {
                return BridgeResponse {
                    ok: false,
                    text: "Desktop UI thread did not respond.".into(),
                };
            }
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            return BridgeResponse {
                ok: false,
                text: "Desktop UI thread did not respond.".into(),
            };
        }
    };
    match action {
        BridgeAction::Immediate(resp) => resp,
        BridgeAction::WaitLocalSend(wait) => await_local_send(wait),
        BridgeAction::WaitLocalRead(wait) => await_local_read(wait),
        BridgeAction::WaitRemote(wait) => await_remote_reply(wait),
        BridgeAction::DialRemote(dial) => finish_remote_dial(*dial),
    }
}

pub(crate) fn project_action(
    app: &mut App,
    auth: CallerAuth,
    token: &str,
    op: BridgeOp,
) -> Result<BridgeAction, String> {
    let caller = app
        .session(auth.session_id)
        .filter(|s| s.parent.is_none() && s.target == Target::Local)
        .cloned()
        .ok_or("Only a running main chat can use project tools.")?;
    let (mode, phone) = app.bridge_turn(caller.id, token)?;
    let mut projects = crate::relay::own_projects(&app.store).map_err(|e| e.to_string())?;
    projects.extend(
        app.projects
            .iter()
            .filter(
                |p| matches!(&p.target, Target::Remote { name } if app.remote.is_connected(name)),
            )
            .cloned(),
    );
    let BridgeOp::CreateChat(request) = op else {
        return Ok(BridgeAction::Immediate(BridgeResponse {
            ok: true,
            text: format_projects(&projects),
        }));
    };
    if caller.created_by.is_some() {
        return Err(CREATED_CHAT_LIMIT.into());
    }
    if let Some(sc_core::Project {
        target: Target::Remote { name },
        ..
    }) = app.projects.iter().find(|p| p.id == request.project_id)
    {
        app.remote.check_create_chat(name)?;
    }
    let project = projects
        .into_iter()
        .find(|p| p.id == request.project_id)
        .ok_or(UNKNOWN_PROJECT)?;
    let bridge = app.chat_bridge.clone().ok_or("Chat bridge unavailable.")?;
    bridge.tokens.reserve_creation(token)?;
    let result = create_in_project(
        app,
        &caller,
        &project,
        &request,
        mode,
        auth.full_access,
        phone,
        Some((bridge.clone(), token.to_string())),
    );
    if result.is_err() {
        bridge.tokens.release_creation(token);
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn create_in_project(
    app: &mut App,
    caller: &Session,
    project: &sc_core::Project,
    request: &CreateChat,
    mode: sc_core::RunMode,
    full: bool,
    phone: bool,
    release: Option<(Arc<ChatBridge>, String)>,
) -> Result<BridgeAction, String> {
    let defaults = app.chat_defaults(project, Some(caller));
    let approvals = !phone || app.config.allow_phone_approvals;
    let mut chat = request.settings(&defaults, mode, full, approvals);
    // An inherited caller workflow that does not exist in the target project falls back to none.
    if request.workflow.is_none()
        && chat
            .workflow
            .as_deref()
            .is_some_and(|id| app.workflow_for(&defaults, id).is_none())
    {
        chat.workflow = None;
    }
    let wait = request.wait_seconds.min(MAX_WAIT_SECS);
    if let Target::Remote { name } = &project.target {
        let request_id = Uuid::new_v4();
        let msg = ClientMsg::CreateAgentChat {
            request_id,
            creation: Box::new(sc_core::protocol::VmChatCreation {
                workdir: project.path.clone(),
                chat,
                title: request.chat_title(),
                caller_id: caller.id,
                caller_title: caller.title.clone(),
                caller_location: crate::relay::computer_name(),
                caller_agent: Some(caller.leader),
                restrict_approvals: !approvals,
                wait_seconds: wait,
            }),
        };
        let rx = app
            .remote
            .send_chat_if_connected(name, request_id, &msg)
            .ok_or_else(|| format!("VM {name} is not connected."))?;
        return Ok(BridgeAction::WaitRemote(RemoteWait {
            vm_name: name.clone(),
            request_id,
            timeout_secs: wait + 20,
            rx,
            release,
        }));
    }
    let mut session = configure_session(
        project,
        &chat,
        sc_adapters::discover::is_installed(chat.provider.program()),
        chat.workflow
            .as_deref()
            .is_none_or(|id| app.workflow_for(&defaults, id).is_some()),
    )?;
    session.title = request.chat_title();
    session.continue_on_reset = defaults.continue_on_reset;
    session.created_by = Some(caller.id);
    let id = session.id;
    app.insert_chat(session).map_err(|e| e.to_string())?;
    let formatted = format_incoming(&caller.title, caller.id, "local", &chat.text);
    if let Err(e) = app.store.set_last_turn_from_phone(id, phone) {
        app.remove_chat(id);
        return Err(e.to_string());
    }
    let sender = Sender::chat(caller.leader, &caller.title);
    match start_idle_send(app, caller.id, full, id, &formatted, wait, phone, sender) {
        LocalSendOutcome::Immediate(resp) if !resp.ok => {
            app.remove_chat(id);
            Err(resp.text)
        }
        LocalSendOutcome::Immediate(resp) => {
            crate::remote::refresh_relay(app);
            Ok(BridgeAction::Immediate(resp))
        }
        LocalSendOutcome::Wait(wait) => {
            crate::remote::refresh_relay(app);
            Ok(BridgeAction::WaitLocalSend(wait))
        }
    }
}

pub(crate) fn dispatch_local_bridge_send(
    app: &mut App,
    auth: CallerAuth,
    target_id: Uuid,
    message: String,
    wait_seconds: u64,
) -> BridgeAction {
    if message.trim().is_empty() {
        return BridgeAction::Immediate(BridgeResponse {
            ok: false,
            text: "Message cannot be empty.".into(),
        });
    }
    if auth.session_id == target_id {
        return BridgeAction::Immediate(BridgeResponse {
            ok: false,
            text: "A chat cannot talk to itself.".into(),
        });
    }
    let Some(target) = find_session_and_reload(app, target_id) else {
        return BridgeAction::Immediate(BridgeResponse {
            ok: false,
            text: format!("Chat {target_id} not found."),
        });
    };
    let (caller_title, caller_agent) = app
        .session(auth.session_id)
        .map(|s| (s.title.clone(), Some(s.leader)))
        .unwrap_or_default();

    match target.target.clone() {
        Target::Local => match start_local_send(
            app,
            auth.session_id,
            &caller_title,
            "local",
            caller_agent,
            auth.full_access,
            target_id,
            &message,
            wait_seconds,
        ) {
            LocalSendOutcome::Immediate(resp) => BridgeAction::Immediate(resp),
            LocalSendOutcome::Wait(wait) => BridgeAction::WaitLocalSend(wait),
        },
        Target::Remote { name } => {
            let remote_yolo = app
                .remote
                .remote_session_info(&name, target_id)
                .map(|i| i.yolo);
            if let Err(err) = validate_remote_chat_access(
                auth.session_id,
                auth.full_access,
                target_id,
                &target,
                remote_yolo,
                ChatOpKind::Send,
            ) {
                return BridgeAction::Immediate(BridgeResponse {
                    ok: false,
                    text: err,
                });
            }
            let request_id = Uuid::new_v4();
            let msg = ClientMsg::ChatSend {
                request_id,
                caller_session_id: auth.session_id,
                caller_title,
                caller_location: crate::relay::computer_name(),
                caller_agent,
                caller_full_access: auth.full_access,
                target_session_id: target_id,
                message,
                wait_seconds: wait_seconds.min(MAX_WAIT_SECS),
            };
            prepare_remote_action(app, name, request_id, msg, wait_seconds)
        }
    }
}

pub(crate) fn dispatch_local_bridge_read(
    app: &mut App,
    auth: CallerAuth,
    target_id: Uuid,
    limit: usize,
    wait_seconds: u64,
) -> BridgeAction {
    if auth.session_id == target_id {
        return BridgeAction::Immediate(BridgeResponse {
            ok: false,
            text: "A chat cannot talk to itself.".into(),
        });
    }
    let Some(target) = find_session_and_reload(app, target_id) else {
        return BridgeAction::Immediate(BridgeResponse {
            ok: false,
            text: format!("Chat {target_id} not found."),
        });
    };

    match target.target.clone() {
        Target::Local => match start_local_read(
            app,
            auth.session_id,
            auth.full_access,
            target_id,
            limit,
            wait_seconds,
        ) {
            LocalReadOutcome::Immediate(resp) => BridgeAction::Immediate(resp),
            LocalReadOutcome::Wait(wait) => BridgeAction::WaitLocalRead(wait),
        },
        Target::Remote { name } => {
            let remote_yolo = app
                .remote
                .remote_session_info(&name, target_id)
                .map(|i| i.yolo);
            if let Err(err) = validate_remote_chat_access(
                auth.session_id,
                auth.full_access,
                target_id,
                &target,
                remote_yolo,
                ChatOpKind::Read,
            ) {
                return BridgeAction::Immediate(BridgeResponse {
                    ok: false,
                    text: err,
                });
            }
            let limit = if limit == 0 {
                DEFAULT_READ_LIMIT
            } else {
                limit.clamp(1, MAX_READ_LIMIT)
            };
            let request_id = Uuid::new_v4();
            let msg = ClientMsg::ChatRead {
                request_id,
                caller_session_id: auth.session_id,
                caller_full_access: auth.full_access,
                target_session_id: target_id,
                limit,
                wait_seconds: wait_seconds.min(MAX_WAIT_SECS),
            };
            prepare_remote_action(app, name, request_id, msg, wait_seconds)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::Transcript;
    use sc_core::{Project, Provider};

    fn local_session(yolo: bool, archived: bool) -> Session {
        let project = Project::new("/work", Target::Local);
        let mut s = Session::new(&project, Provider::Claude);
        s.yolo = yolo;
        s.archived = archived;
        s
    }

    #[test]
    fn bridge_token_mint_verify_revoke_and_tcp_roundtrip() {
        let bridge = ChatBridge::start_with_handler(|auth, op, _| BridgeResponse {
            ok: true,
            text: format!("{}:{}:{:?}", auth.session_id, auth.full_access, op),
        })
        .unwrap();

        let id = Uuid::new_v4();
        let token = bridge.mint(id, true);
        assert_eq!(token.len(), 64);
        assert_eq!(
            bridge.verify(&token),
            Some(CallerAuth {
                session_id: id,
                full_access: true,
            })
        );
        // Slightly wrong token or wrong length must be rejected.
        let mut flipped = token.clone();
        let last = flipped.pop().unwrap();
        flipped.push(if last == 'a' { 'b' } else { 'a' });
        assert_eq!(bridge.verify(&flipped), None);
        assert_eq!(bridge.verify("short"), None);
        assert_eq!(bridge.verify(""), None);

        // Live loopback TCP request with valid token succeeds.
        let send_req = |req: &BridgeRequest| -> BridgeResponse {
            let mut stream = TcpStream::connect(bridge.addr()).unwrap();
            let mut line = serde_json::to_string(req).unwrap();
            line.push('\n');
            stream.write_all(line.as_bytes()).unwrap();
            stream.flush().unwrap();
            let mut resp_line = String::new();
            BufReader::new(stream).read_line(&mut resp_line).unwrap();
            serde_json::from_str(&resp_line).unwrap()
        };

        let ok_resp = send_req(&BridgeRequest {
            token: token.clone(),
            op: BridgeOp::ListChats {
                include_archived: false,
            },
        });
        assert!(ok_resp.ok);
        assert!(ok_resp.text.starts_with(&format!("{id}:true:")));

        // Wrong token rejected over TCP.
        let bad_resp = send_req(&BridgeRequest {
            token: flipped,
            op: BridgeOp::ListChats {
                include_archived: false,
            },
        });
        assert!(!bad_resp.ok);
        assert_eq!(bad_resp.text, "Unauthorized chat bridge token.");

        // Revoked token rejected both directly and over TCP.
        bridge.revoke(&token);
        assert_eq!(bridge.verify(&token), None);
        let revoked_resp = send_req(&BridgeRequest {
            token,
            op: BridgeOp::ListChats {
                include_archived: false,
            },
        });
        assert!(!revoked_resp.ok);
        assert_eq!(revoked_resp.text, "Unauthorized chat bridge token.");

        // BridgeLease revokes automatically on drop.
        let lease_token = {
            let lease = bridge.mint_lease(id, false, false);
            assert_eq!(
                bridge.verify(lease.token()),
                Some(CallerAuth {
                    session_id: id,
                    full_access: false,
                })
            );
            lease.token().to_string()
        };
        assert_eq!(bridge.verify(&lease_token), None);
    }

    #[test]
    fn validate_local_chat_access_enforces_security_invariants() {
        let caller = Uuid::new_v4();

        // 1. Non-full-access caller -> Full-access target (s.yolo == true): DENIED.
        let target_yolo = local_session(true, false);
        for op in [ChatOpKind::Send, ChatOpKind::Read] {
            let err = validate_local_chat_access(
                caller,
                false,
                target_yolo.id,
                Some(&target_yolo),
                true,
                false,
                op,
            )
            .unwrap_err();
            assert!(err.contains("Access denied"), "unexpected error: {err}");
        }

        // 2. Non-full-access caller -> target with s.yolo == false BUT running_yolo == true: DENIED.
        let target_running_yolo = local_session(false, false);
        for op in [ChatOpKind::Send, ChatOpKind::Read] {
            let err = validate_local_chat_access(
                caller,
                false,
                target_running_yolo.id,
                Some(&target_running_yolo),
                true,
                true,
                op,
            )
            .unwrap_err();
            assert!(err.contains("Access denied"), "unexpected error: {err}");
        }

        // 3. Full-access caller -> Full-access target: ALLOWED.
        for op in [ChatOpKind::Send, ChatOpKind::Read] {
            assert!(
                validate_local_chat_access(
                    caller,
                    true,
                    target_yolo.id,
                    Some(&target_yolo),
                    true,
                    true,
                    op,
                )
                .is_ok()
            );
        }

        // 4. Full-access caller -> Non-full-access target: ALLOWED.
        let target_plain = local_session(false, false);
        for op in [ChatOpKind::Send, ChatOpKind::Read] {
            assert!(
                validate_local_chat_access(
                    caller,
                    true,
                    target_plain.id,
                    Some(&target_plain),
                    true,
                    false,
                    op,
                )
                .is_ok()
            );
        }

        // 5. Non-full-access caller -> Non-full-access target: ALLOWED.
        for op in [ChatOpKind::Send, ChatOpKind::Read] {
            assert!(
                validate_local_chat_access(
                    caller,
                    false,
                    target_plain.id,
                    Some(&target_plain),
                    true,
                    false,
                    op,
                )
                .is_ok()
            );
        }

        // 6. Self-chat: DENIED even with Full access.
        for op in [ChatOpKind::Send, ChatOpKind::Read] {
            let err = validate_local_chat_access(
                target_plain.id,
                true,
                target_plain.id,
                Some(&target_plain),
                true,
                false,
                op,
            )
            .unwrap_err();
            assert_eq!(err, "A chat cannot talk to itself.");
        }

        // 7. Unowned synced local chat: DENIED.
        for op in [ChatOpKind::Send, ChatOpKind::Read] {
            let err = validate_local_chat_access(
                caller,
                true,
                target_plain.id,
                Some(&target_plain),
                false,
                false,
                op,
            )
            .unwrap_err();
            assert!(err.contains("not owned"), "unexpected error: {err}");
        }

        // 8. Non-local target (e.g. VM->Local trying to re-relay to another VM): DENIED.
        let vm_proj = Project::new("/vm", Target::Remote { name: "vm2".into() });
        let vm_session = Session::new(&vm_proj, Provider::Codex);
        for op in [ChatOpKind::Send, ChatOpKind::Read] {
            let err = validate_local_chat_access(
                caller,
                true,
                vm_session.id,
                Some(&vm_session),
                true,
                false,
                op,
            )
            .unwrap_err();
            assert!(err.contains("not a local chat"), "unexpected error: {err}");
        }

        // 9. Archived target: DENIED on Send, ALLOWED on Read.
        let archived = local_session(false, true);
        assert_eq!(
            validate_local_chat_access(
                caller,
                true,
                archived.id,
                Some(&archived),
                true,
                false,
                ChatOpKind::Send,
            ),
            Err("Target chat is archived.".into())
        );
        assert!(
            validate_local_chat_access(
                caller,
                true,
                archived.id,
                Some(&archived),
                true,
                false,
                ChatOpKind::Read,
            )
            .is_ok()
        );

        // 10. Missing session: DENIED.
        let missing = Uuid::new_v4();
        assert!(
            validate_local_chat_access(caller, true, missing, None, true, false, ChatOpKind::Send)
                .unwrap_err()
                .contains("not found")
        );
    }

    #[test]
    fn validate_remote_chat_access_enforces_full_access_and_archive() {
        let caller = Uuid::new_v4();
        let vm_proj = Project::new("/vm", Target::Remote { name: "dev".into() });
        let mut s = Session::new(&vm_proj, Provider::Claude);

        // Cached remote_yolo == true blocks non-full-access caller even if local copy says false.
        assert!(
            validate_remote_chat_access(caller, false, s.id, &s, Some(true), ChatOpKind::Send)
                .unwrap_err()
                .contains("Access denied")
        );
        assert!(
            validate_remote_chat_access(caller, true, s.id, &s, Some(true), ChatOpKind::Send)
                .is_ok()
        );

        s.archived = true;
        assert_eq!(
            validate_remote_chat_access(caller, true, s.id, &s, Some(false), ChatOpKind::Send),
            Err("Target chat is archived.".into())
        );
        assert!(
            validate_remote_chat_access(caller, true, s.id, &s, Some(false), ChatOpKind::Read)
                .is_ok()
        );
    }

    #[test]
    fn reply_extraction_and_state_formatting_work_accurately() {
        let id = Uuid::new_v4();
        let mut t = Transcript::new(id);
        t.add(Role::User, "", "Old question");
        t.add(Role::Assistant, "", "Old answer");

        let before = t.items.len();
        t.add(Role::User, "", "[Message from chat ...]\nNew question");
        t.add(Role::Tool, "Read", "src/lib.rs");
        t.add(Role::Assistant, "", "First part.");
        t.add(Role::Tool, "Bash", "cargo test");
        t.add(Role::Assistant, "", "All tests pass.");
        t.add(Role::Info, "", "100 in · 50 out");

        assert_eq!(
            extract_reply_after(&t.items, before, None),
            "First part.\n\nAll tests pass."
        );

        // Error fallback when no assistant message was produced in the turn.
        let before_err = t.items.len();
        t.add(Role::User, "", "Trigger error");
        t.add(Role::Error, "Error", "CLI failed to start");
        assert_eq!(
            extract_reply_after(&t.items, before_err, None),
            "CLI failed to start"
        );

        // Transcript line extraction skips Tool and Info before applying limit.
        let lines = extract_transcript_lines(&t.items, 3);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].role, Role::Assistant);
        assert_eq!(lines[0].text, "All tests pass.");
        assert_eq!(lines[1].role, Role::User);
        assert_eq!(lines[1].text, "Trigger error");
        assert_eq!(lines[2].role, Role::Error);
        assert_eq!(lines[2].text, "CLI failed to start");

        // Formatting helpers.
        let queued = format_send_queued(id, false);
        assert!(queued.contains("status: queued"));
        assert!(queued.contains("Message queued behind the current turn."));

        let running = format_send_running(id, "");
        assert!(running.contains("status: running"));
        assert!(running.contains("Still in progress. Call read_chat later."));

        let approval = format_send_waiting_approval(id, "Checking repo");
        assert!(approval.contains("status: waiting_for_approval"));
        assert!(approval.contains("Checking repo"));

        let done = format_send_done(id, RunStatus::Done, "Finished");
        assert_eq!(done, format!("chat_id: {id}\nstatus: done\n\nFinished"));

        let done_empty = format_send_done(id, RunStatus::Cancelled, "  ");
        assert_eq!(
            done_empty,
            format!("chat_id: {id}\nstatus: cancelled\n\n(no response)")
        );

        let paused = format_send_paused(id);
        assert!(paused.contains("status: paused"));

        // Oversized reply is safely truncated on UTF-8 boundary.
        let before_big = t.items.len();
        t.add(Role::Assistant, "", &"å".repeat(MAX_TRANSCRIPT_CHARS + 200));
        let capped = extract_reply_after(&t.items, before_big, None);
        assert!(capped.chars().count() <= MAX_TRANSCRIPT_CHARS);
        assert!(capped.starts_with("[...truncated...]\n"));
    }

    #[test]
    fn extract_reply_after_captures_injected_claude_open_assistant_tail() {
        let id = Uuid::new_v4();
        let mut t = Transcript::new(id);
        t.apply(&sc_core::AgentEvent::TextDelta {
            text: "Working on task... ".into(),
        });
        assert!(t.items[0].open);
        let open_idx = 0;
        let prior_len = t.items[open_idx].msg.body.len();
        let before_msg_count = t.items.len();

        // Simulate Claude `handle.inject()` pushing a DURING_WORK user bubble while assistant is open.
        t.apply(&sc_core::AgentEvent::User {
            sender: None,
            text: "Injected chat-link question".into(),
            during_work: true,
        });
        t.apply(&sc_core::AgentEvent::TextDelta {
            text: "Answer to injected question.".into(),
        });
        t.apply(&sc_core::AgentEvent::Text {
            text: "Working on task... Answer to injected question.".into(),
        });

        // Without offset, the reply would be empty because the text landed in items[0].
        assert_eq!(extract_reply_after(&t.items, before_msg_count, None), "");
        // With offset, the newly appended tail is extracted cleanly.
        assert_eq!(
            extract_reply_after(&t.items, before_msg_count, Some((open_idx, prior_len))),
            "Answer to injected question."
        );

        // If a subsequent tool call and new assistant bubble follow, both are combined.
        t.apply(&sc_core::AgentEvent::ToolCall {
            id: "t1".into(),
            name: "Read".into(),
            input: r#"{"file_path":"src/lib.rs"}"#.into(),
        });
        t.apply(&sc_core::AgentEvent::Text {
            text: "Follow-up after tool.".into(),
        });
        assert_eq!(
            extract_reply_after(&t.items, before_msg_count, Some((open_idx, prior_len))),
            "Answer to injected question.\n\nFollow-up after tool."
        );

        // Boundary safety: invalid index, length beyond body, non-UTF8 boundary, or non-Assistant role.
        let mut utf8_t = Transcript::new(id);
        utf8_t.add(Role::Assistant, "", "åäö");
        utf8_t.add(Role::User, "", "user msg");
        let after = utf8_t.items.len();
        utf8_t.add(Role::Assistant, "", "Later reply");
        // Byte offset 1 splits 2-byte UTF-8 'å' -> safely ignored.
        assert_eq!(
            extract_reply_after(&utf8_t.items, after, Some((0, 1))),
            "Later reply"
        );
        // Byte offset past body length -> safely ignored.
        assert_eq!(
            extract_reply_after(&utf8_t.items, after, Some((0, 999))),
            "Later reply"
        );
        // Index out of bounds -> safely ignored.
        assert_eq!(
            extract_reply_after(&utf8_t.items, after, Some((99, 0))),
            "Later reply"
        );
        // Role::User index -> safely ignored.
        assert_eq!(
            extract_reply_after(&utf8_t.items, after, Some((1, 0))),
            "Later reply"
        );
    }

    #[test]
    fn notify_approval_requested_wakes_both_active_and_queued_waiters() {
        let session_id = Uuid::new_v4();
        let other_session = Uuid::new_v4();
        let queued_item_id = Uuid::new_v4();
        let (active_tx, active_rx) = mpsc::channel();
        let (queued_tx, queued_rx) = mpsc::channel();
        let (other_tx, other_rx) = mpsc::channel();

        let mut waiters: HashMap<Uuid, Vec<ChatWaiter>> = HashMap::new();
        waiters.insert(
            session_id,
            vec![
                ChatWaiter {
                    id: Uuid::new_v4(),
                    pending_queue_id: None,
                    before_msg_count: 3,
                    open_assistant_offset: Some((2, 10)),
                    tx: active_tx,
                },
                ChatWaiter {
                    id: Uuid::new_v4(),
                    pending_queue_id: Some(queued_item_id),
                    before_msg_count: 5,
                    open_assistant_offset: None,
                    tx: queued_tx,
                },
            ],
        );
        waiters.insert(
            other_session,
            vec![ChatWaiter {
                id: Uuid::new_v4(),
                pending_queue_id: None,
                before_msg_count: 1,
                open_assistant_offset: None,
                tx: other_tx,
            }],
        );

        notify_approval_requested_waiters(&mut waiters, session_id);

        assert_eq!(
            active_rx.try_recv().unwrap(),
            WaitEvent::ApprovalRequested {
                before_msg_count: 3,
                open_assistant_offset: Some((2, 10)),
                queued: false,
            }
        );
        assert_eq!(
            queued_rx.try_recv().unwrap(),
            WaitEvent::ApprovalRequested {
                before_msg_count: 5,
                open_assistant_offset: None,
                queued: true,
            }
        );
        assert!(!waiters.contains_key(&session_id));
        assert!(other_rx.try_recv().is_err());
        assert!(waiters.contains_key(&other_session));
    }

    #[test]
    fn wait_event_access_denied_and_no_full_access_queue_blocking() {
        let session_id = Uuid::new_v4();
        let mut q = sc_core::queue::Queue::default();
        let restricted_id = q.add("from non-yolo chat".into(), sc_core::queue::Source::User);
        q.mark_no_full_access(restricted_id);
        let allowed_id = q.add("from full-access chat".into(), sc_core::queue::Source::User);

        let (restricted_tx, restricted_rx) = mpsc::channel();
        let (allowed_tx, allowed_rx) = mpsc::channel();
        let mut waiters: HashMap<Uuid, Vec<ChatWaiter>> = HashMap::new();
        waiters.insert(
            session_id,
            vec![
                ChatWaiter {
                    id: Uuid::new_v4(),
                    pending_queue_id: Some(restricted_id),
                    before_msg_count: 1,
                    open_assistant_offset: None,
                    tx: restricted_tx,
                },
                ChatWaiter {
                    id: Uuid::new_v4(),
                    pending_queue_id: Some(allowed_id),
                    before_msg_count: 1,
                    open_assistant_offset: None,
                    tx: allowed_tx,
                },
            ],
        );

        // When target enables Full access, `no_full_access` items are pruned and denied,
        // and `take_sendable_for` never starts them.
        let mut denied_ids = Vec::new();
        q.0.retain(|m| {
            if m.no_full_access {
                denied_ids.push(m.id);
                false
            } else {
                true
            }
        });
        assert_eq!(denied_ids, vec![restricted_id]);
        for denied_id in denied_ids {
            notify_queued_access_denied_waiters(&mut waiters, session_id, denied_id);
        }
        assert_eq!(restricted_rx.try_recv().unwrap(), WaitEvent::AccessDenied);
        assert!(allowed_rx.try_recv().is_err());
        assert!(
            QUEUED_ACCESS_DENIED_MSG.contains("enabled Full access while the message was queued")
        );

        // The allowed item can still be taken, transitioned to active (with offset), and completed.
        let (_, taken) = q.take_sendable_for(false, true).unwrap();
        assert_eq!(taken.id, allowed_id);
        mark_queued_started_waiters(&mut waiters, session_id, allowed_id, 4, Some((3, 12)));
        notify_turn_done_waiters(&mut waiters, session_id, RunStatus::Done);
        assert_eq!(
            allowed_rx.try_recv().unwrap(),
            WaitEvent::Done {
                status: RunStatus::Done,
                before_msg_count: 4,
                open_assistant_offset: Some((3, 12)),
            }
        );
        assert!(waiters.is_empty());
    }

    #[test]
    fn relay_capabilities_advertises_allow_chat_link() {
        let caps = crate::relay::capabilities(
            &[],
            &Default::default(),
            false,
            false,
            false,
            &sc_core::Provider::ALL,
        );
        assert!(caps.allow_chat_link);
        assert!(!caps.allow_yolo);
        assert!(!caps.allow_approvals);
        assert!(!caps.allow_workflows);
    }

    #[test]
    fn bridge_rejects_malformed_json_over_tcp() {
        let bridge = ChatBridge::start_with_handler(|_, _, _| BridgeResponse {
            ok: true,
            text: "ok".into(),
        })
        .unwrap();

        let mut stream = TcpStream::connect(bridge.addr()).unwrap();
        stream.write_all(b"not-json\n").unwrap();
        stream.flush().unwrap();
        let mut resp_line = String::new();
        BufReader::new(stream).read_line(&mut resp_line).unwrap();
        let resp: BridgeResponse = serde_json::from_str(&resp_line).unwrap();
        assert!(!resp.ok);
        assert!(resp.text.contains("Invalid"));
    }

    #[test]
    fn create_chat_timeout_guard_prevents_late_creation() {
        // Simulate bridge timeout firing before the UI closure runs: UI closure sees TimedOut and does not run.
        let state = Arc::new(Mutex::new(DispatchState::Pending));
        let already_started = {
            let mut s = state.lock().unwrap();
            if *s == DispatchState::Pending {
                *s = DispatchState::TimedOut;
                false
            } else {
                true
            }
        };
        assert!(!already_started);
        let mut created = false;
        {
            let mut s = state.lock().unwrap();
            if *s != DispatchState::TimedOut {
                *s = DispatchState::Started;
                created = true;
            }
        }
        assert!(
            !created,
            "timed-out create_chat must not create a chat later"
        );

        // Simulate UI closure already started before timeout: bridge waits instead of reporting failure.
        let state2 = Arc::new(Mutex::new(DispatchState::Pending));
        {
            let mut s = state2.lock().unwrap();
            *s = DispatchState::Started;
        }
        let already_started2 = {
            let mut s = state2.lock().unwrap();
            if *s == DispatchState::Pending {
                *s = DispatchState::TimedOut;
                false
            } else {
                true
            }
        };
        assert!(already_started2);
    }
}

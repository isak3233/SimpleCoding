//! Shared types, access control, and formatting helpers for chat-to-chat communication.

use crate::{AgentEvent, Project, Provider, Role, RunMode, Session, protocol::NewComputerChat};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;
use uuid::Uuid;

/// Maximum time a bridge call may wait before returning (Codex times out MCP calls at 60 s).
pub const MAX_WAIT_SECS: u64 = 50;
/// Default number of messages returned by `read_chat`.
pub const DEFAULT_READ_LIMIT: usize = 10;
/// Maximum number of messages returned by `read_chat`.
pub const MAX_READ_LIMIT: usize = 50;
/// Maximum number of characters included in a formatted chat transcript.
pub const MAX_TRANSCRIPT_CHARS: usize = 24_000;

/// A chat without Full access cannot talk to or read a chat with Full access.
pub fn can_talk(caller_full_access: bool, target_full_access: bool) -> bool {
    caller_full_access || !target_full_access
}

/// Validates whether `caller_id` is allowed to send to or read from `target_id`.
pub fn check_access(
    caller_id: Uuid,
    caller_full_access: bool,
    target_id: Uuid,
    target_full_access: bool,
) -> Result<(), String> {
    if caller_id == target_id {
        return Err("A chat cannot talk to itself.".into());
    }
    if !can_talk(caller_full_access, target_full_access) {
        return Err(
            "Access denied: target chat has Full access enabled, but this chat does not. \
             Turn on Full access for this chat first."
                .into(),
        );
    }
    Ok(())
}

/// Constant-time byte comparison for fixed-length capability tokens.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn sanitize_inline(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn display_title(title: &str) -> String {
    let cleaned = sanitize_inline(title);
    if cleaned.is_empty() {
        "New chat".into()
    } else {
        cleaned
    }
}

/// Start of the header that marks a message as another chat's.
pub const INCOMING_PREFIX: &str = "[Message from chat ";

/// Wraps a message delivered from another chat with a clear sender header.
pub fn format_incoming(
    caller_title: &str,
    caller_id: Uuid,
    caller_location: &str,
    message: &str,
) -> String {
    let title = display_title(caller_title);
    let location = sanitize_inline(caller_location);
    format!(
        "{INCOMING_PREFIX}\"{title}\" ({caller_id}, {location})]\n{}",
        message.trim()
    )
}

/// Only the host resolves project IDs into directories.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateChat {
    pub project_id: Uuid,
    pub message: String,
    pub agent: Option<Provider>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub workflow: Option<String>,
    pub title: Option<String>,
    #[serde(default)]
    pub wait_seconds: u64,
}

pub const UNKNOWN_PROJECT: &str = "Unknown project. Use list_projects to choose a project_id.";
pub const CREATED_CHAT_LIMIT: &str = "An agent-created chat cannot create chats.";

impl CreateChat {
    pub fn settings(
        &self,
        defaults: &Session,
        mode: RunMode,
        full: bool,
        approvals: bool,
    ) -> NewComputerChat {
        let provider = self.agent.unwrap_or(defaults.leader);
        let same = provider == defaults.leader;
        NewComputerChat {
            project_id: self.project_id,
            provider,
            model: self
                .model
                .clone()
                .or_else(|| defaults.model.clone().filter(|_| same)),
            effort: self
                .effort
                .clone()
                .or_else(|| defaults.effort.clone().filter(|_| same)),
            workflow: self.workflow.clone().or_else(|| defaults.workflow.clone()),
            mode: match mode {
                RunMode::Plan => RunMode::Plan,
                RunMode::Auto
                    if !full && approvals && provider.modes().contains(&RunMode::Auto) =>
                {
                    RunMode::Auto
                }
                _ => RunMode::Manual,
            },
            yolo: false,
            text: self.message.clone(),
        }
    }

    pub fn chat_title(&self) -> String {
        title_from(
            self.title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&self.message),
        )
    }
}

pub fn format_projects(projects: &[Project]) -> String {
    let rows: Vec<_> = projects
        .iter()
        .map(|p| {
            serde_json::json!({
                "project_id": p.id, "name": p.name, "path": p.path, "place": match &p.target {
                    crate::Target::Local => "local", crate::Target::Remote { name } => name,
                },
            })
        })
        .collect();
    serde_json::to_string(&rows).unwrap()
}

pub fn configure_session(
    project: &Project,
    chat: &NewComputerChat,
    installed: bool,
    workflow_known: bool,
) -> Result<Session, &'static str> {
    if !installed {
        return Err("Agent is not installed");
    }
    if chat.text.trim().is_empty() {
        return Err("Empty message");
    }
    if !workflow_known {
        return Err("Unknown workflow");
    }
    if !chat.provider.modes().contains(&chat.mode) {
        return Err("Invalid mode");
    }
    if let Some(level) = &chat.effort {
        check_effort(chat.provider, level)?;
    }
    let mut s = Session::new(project, chat.provider);
    s.model = chat
        .model
        .as_deref()
        .map(check_model)
        .transpose()?
        .map(String::from);
    s.effort.clone_from(&chat.effort);
    s.workflow.clone_from(&chat.workflow);
    s.yolo = chat.yolo;
    s.mode = chat.mode;
    Ok(s)
}

pub fn check_model(raw: &str) -> Result<&str, &'static str> {
    let model = raw.trim();
    if model.is_empty()
        || model.chars().count() > 100
        || raw.chars().any(char::is_control)
        || model.starts_with('-')
    {
        return Err("Invalid model ID");
    }
    Ok(model)
}

pub fn check_effort(provider: Provider, level: &str) -> Result<(), &'static str> {
    crate::models::efforts(provider)
        .contains(&level)
        .then_some(())
        .ok_or("Invalid effort")
}

/// Första raden av prompten, högst 60 tecken.
pub fn title_from(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let mut title: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        title.push('…');
    }
    if title.is_empty() {
        "New chat".into()
    } else {
        title
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallerAuth {
    pub session_id: Uuid,
    pub full_access: bool,
}

#[derive(Default)]
pub struct BridgeTokens(Mutex<HashMap<String, (CallerAuth, u8)>>);

impl BridgeTokens {
    pub fn mint(&self, session_id: Uuid, full_access: bool) -> String {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        self.0.lock().unwrap().insert(
            token.clone(),
            (
                CallerAuth {
                    session_id,
                    full_access,
                },
                0,
            ),
        );
        token
    }

    pub fn verify(&self, token: &str) -> Option<CallerAuth> {
        let mut found = None;
        for (key, (auth, _)) in self.0.lock().unwrap().iter() {
            if constant_time_eq(key.as_bytes(), token.as_bytes()) {
                found = Some(*auth);
            }
        }
        found
    }

    /// Called only after verification, while dispatching the turn's request.
    pub fn reserve_creation(&self, token: &str) -> Result<(), &'static str> {
        let mut tokens = self.0.lock().unwrap();
        let (_, count) = tokens.get_mut(token).ok_or("The caller turn has ended.")?;
        if *count >= 3 {
            return Err("A turn can create at most three chats.");
        }
        *count += 1;
        Ok(())
    }

    pub fn release_creation(&self, token: &str) {
        if let Some((_, count)) = self.0.lock().unwrap().get_mut(token) {
            *count = count.saturating_sub(1);
        }
    }

    pub fn revoke(&self, token: &str) {
        self.0.lock().unwrap().remove(token);
    }
    pub fn active_count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

/// Line-delimited JSON request sent over the loopback chat-to-chat TCP bridge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeRequest {
    pub token: String,
    #[serde(flatten)]
    pub op: BridgeOp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BridgeOp {
    ListProjects,
    CreateChat(CreateChat),
    ListChats {
        #[serde(default)]
        include_archived: bool,
    },
    SendToChat {
        target_session_id: Uuid,
        message: String,
        #[serde(default)]
        wait_seconds: u64,
    },
    ReadChat {
        target_session_id: Uuid,
        #[serde(default)]
        limit: usize,
        #[serde(default)]
        wait_seconds: u64,
    },
    SendImage {
        path: String,
        #[serde(default)]
        caption: Option<String>,
    },
}

/// Line-delimited JSON response returned by the loopback chat-to-chat TCP bridge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeResponse {
    pub ok: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatSummary {
    pub session_id: Uuid,
    pub location: String,
    pub title: String,
    pub project: String,
    pub provider: Provider,
    pub full_access: bool,
    pub running: bool,
    pub needs_approval: bool,
    pub archived: bool,
    pub online: bool,
}

/// Formats the result of `list_chats` for an agent.
pub fn format_chat_list(
    caller_id: Uuid,
    caller_full_access: bool,
    chats: &[ChatSummary],
) -> String {
    let mut out = format!("Your chat: {caller_id} (full_access: {caller_full_access})\n\n");
    let has_other = chats.iter().any(|c| c.session_id != caller_id);

    if !chats.is_empty() {
        let mut entries = Vec::with_capacity(chats.len());
        for c in chats {
            let status = if !c.online {
                "offline"
            } else if c.running && c.needs_approval {
                "running (waiting for approval)"
            } else if c.running {
                "running"
            } else {
                "idle"
            };
            let access = if c.session_id == caller_id {
                "(this chat)"
            } else if !can_talk(caller_full_access, c.full_access) {
                "blocked (requires Full access)"
            } else if !c.online {
                "offline"
            } else {
                "allowed"
            };
            let title = display_title(&c.title);
            let location = sanitize_inline(&c.location);
            let project = sanitize_inline(&c.project);
            let mut block = format!(
                "- chat_id: {}\n  location: {location}\n  title: {title}\n  project: {project}\n  agent: {}\n  full_access: {}\n  status: {status}",
                c.session_id,
                c.provider.label(),
                c.full_access
            );
            if c.archived {
                block.push_str("\n  archived: true");
            }
            block.push_str(&format!("\n  access: {access}"));
            entries.push(block);
        }
        out.push_str(&entries.join("\n\n"));
        if !has_other {
            out.push_str("\n\nNo other chats found.");
        }
    } else {
        out.push_str("No other chats found.");
    }

    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatTranscriptLine {
    pub role: Role,
    pub text: String,
}

/// Formats the header and recent messages of a chat within `MAX_TRANSCRIPT_CHARS`.
pub fn format_chat_messages(
    chat: &ChatSummary,
    queued: usize,
    messages: &[ChatTranscriptLine],
) -> String {
    let status = if !chat.online {
        "offline"
    } else if chat.needs_approval {
        "waiting_for_approval"
    } else if chat.running {
        "running"
    } else {
        "idle"
    };
    let title = display_title(&chat.title);
    let location = sanitize_inline(&chat.location);
    let mut header = format!(
        "chat_id: {}\nlocation: {location}\ntitle: {title}\nagent: {}\nfull_access: {}\nstatus: {status}",
        chat.session_id,
        chat.provider.label(),
        chat.full_access
    );
    if queued > 0 {
        header.push_str(&format!("\nqueued: {queued}"));
    }

    let formatted: Vec<String> = messages
        .iter()
        .filter_map(|m| {
            let label = match m.role {
                Role::User => "[User]",
                Role::Assistant => "[Assistant]",
                Role::Error => "[Error]",
                Role::Tool | Role::Info => return None,
            };
            let body = m.text.trim();
            if body.is_empty() {
                return None;
            }
            Some(format!("{label}\n{body}"))
        })
        .collect();

    if formatted.is_empty() {
        return format!("{header}\n\n(no messages)");
    }

    let mut kept: Vec<String> = Vec::new();
    let mut used_chars = 0usize;
    for block in formatted.iter().rev() {
        let block_chars = block.chars().count();
        let sep_chars = if kept.is_empty() { 0 } else { 2 };
        if used_chars + sep_chars + block_chars <= MAX_TRANSCRIPT_CHARS {
            kept.push(block.clone());
            used_chars += sep_chars + block_chars;
        } else if kept.is_empty() {
            // Single most-recent message exceeds budget: keep its tail within MAX_TRANSCRIPT_CHARS.
            kept.push(truncate_tail_chars(block, MAX_TRANSCRIPT_CHARS));
            break;
        } else {
            break;
        }
    }
    kept.reverse();

    format!("{header}\n\n{}", kept.join("\n\n"))
}

/// Caps `s` to at most `max_chars` characters, preserving the tail with a
/// truncation prefix when shortened.
pub fn cap_reply_chars(s: &str, max_chars: usize) -> String {
    truncate_tail_chars(s, max_chars)
}

fn truncate_tail_chars(s: &str, max_chars: usize) -> String {
    const PREFIX: &str = "[...truncated...]\n";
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
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    let skip = total - keep;
    let tail: String = s.chars().skip(skip).collect();
    format!("{PREFIX}{tail}")
}

/// Extracts the assistant's reply from a single turn's `AgentEvent` stream.
///
/// Accumulates `TextDelta` into a pending buffer; finalizes `Text` blocks while
/// clearing the delta buffer so Claude/Codex output is not duplicated; flushes
/// pending deltas on `ToolCall` so Antigravity intermediate text is separated
/// cleanly; and falls back to the error message if no assistant text was emitted.
pub fn extract_turn_reply(events: &[AgentEvent]) -> String {
    let mut blocks: Vec<String> = Vec::new();
    let mut pending = String::new();
    let mut first_error: Option<String> = None;

    let flush_pending = |pending: &mut String, blocks: &mut Vec<String>| {
        let trimmed = pending.trim();
        if !trimmed.is_empty() {
            blocks.push(trimmed.to_string());
        }
        pending.clear();
    };

    for event in events {
        match event {
            AgentEvent::TextDelta { text } => {
                pending.push_str(text);
            }
            AgentEvent::Text { text } => {
                pending.clear();
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    blocks.push(trimmed.to_string());
                }
            }
            AgentEvent::ToolCall { .. } => {
                flush_pending(&mut pending, &mut blocks);
            }
            AgentEvent::Error { message, .. } if first_error.is_none() => {
                let trimmed = message.trim();
                if !trimmed.is_empty() {
                    first_error = Some(trimmed.to_string());
                }
            }
            _ => {}
        }
    }
    flush_pending(&mut pending, &mut blocks);

    if !blocks.is_empty() {
        blocks.join("\n\n")
    } else {
        first_error.unwrap_or_default()
    }
}

/// Reconstructs `(User / Assistant / Error)` conversation turns from a sequence
/// of `AgentEvent`s and returns the last `limit` lines.
pub fn extract_transcript_from_events(
    events: &[AgentEvent],
    limit: usize,
) -> Vec<ChatTranscriptLine> {
    if limit == 0 {
        return Vec::new();
    }

    let mut lines: Vec<ChatTranscriptLine> = Vec::new();
    let mut pending = String::new();

    let push_assistant = |text: &str, lines: &mut Vec<ChatTranscriptLine>| {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(last) = lines.last_mut()
            && last.role == Role::Assistant
        {
            last.text.push_str("\n\n");
            last.text.push_str(trimmed);
        } else {
            lines.push(ChatTranscriptLine {
                role: Role::Assistant,
                text: trimmed.to_string(),
            });
        }
    };

    let flush_pending = |pending: &mut String, lines: &mut Vec<ChatTranscriptLine>| {
        if !pending.is_empty() {
            push_assistant(pending, lines);
            pending.clear();
        }
    };

    for event in events {
        match event {
            AgentEvent::User {
                sender: None, text, ..
            } => {
                flush_pending(&mut pending, &mut lines);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    lines.push(ChatTranscriptLine {
                        role: Role::User,
                        text: trimmed.to_string(),
                    });
                }
            }
            AgentEvent::TextDelta { text } => {
                pending.push_str(text);
            }
            AgentEvent::Text { text } => {
                pending.clear();
                push_assistant(text, &mut lines);
            }
            AgentEvent::ToolCall { .. } => {
                flush_pending(&mut pending, &mut lines);
            }
            AgentEvent::Error { message, .. } => {
                flush_pending(&mut pending, &mut lines);
                let trimmed = message.trim();
                if !trimmed.is_empty() {
                    lines.push(ChatTranscriptLine {
                        role: Role::Error,
                        text: trimmed.to_string(),
                    });
                }
            }
            _ => {}
        }
    }
    flush_pending(&mut pending, &mut lines);

    if lines.len() > limit {
        lines.drain(..lines.len() - limit);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_summary(id: Uuid) -> ChatSummary {
        ChatSummary {
            session_id: id,
            location: "Local".into(),
            title: "Backend".into(),
            project: "app".into(),
            provider: Provider::Claude,
            full_access: false,
            running: false,
            needs_approval: false,
            archived: false,
            online: true,
        }
    }

    #[test]
    fn can_talk_enforces_full_access_invariant() {
        assert!(can_talk(false, false));
        assert!(!can_talk(false, true));
        assert!(can_talk(true, false));
        assert!(can_talk(true, true));
    }

    #[test]
    fn check_access_rejects_self_and_privilege_escalation() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();

        let self_err = check_access(a, true, a, true).unwrap_err();
        assert_eq!(self_err, "A chat cannot talk to itself.");

        let self_err_no_yolo = check_access(a, false, a, false).unwrap_err();
        assert_eq!(self_err_no_yolo, "A chat cannot talk to itself.");

        let priv_err = check_access(a, false, b, true).unwrap_err();
        assert_eq!(
            priv_err,
            "Access denied: target chat has Full access enabled, but this chat does not. \
             Turn on Full access for this chat first."
        );

        assert!(check_access(a, false, b, false).is_ok());
        assert!(check_access(a, true, b, false).is_ok());
        assert!(check_access(a, true, b, true).is_ok());
    }

    #[test]
    fn constant_time_eq_compares_bytes_accurately() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"secret-token-123", b"secret-token-123"));
        assert!(!constant_time_eq(b"secret-token-123", b"secret-token-124"));
        assert!(!constant_time_eq(b"short", b"longer"));
        assert!(!constant_time_eq(b"abc", b""));
    }

    #[test]
    fn format_incoming_sanitizes_title_and_falls_back() {
        let id = Uuid::nil();
        assert_eq!(
            format_incoming("  Fix\nbug\r\tnow\x07 ", id, "VM: dev", "  hello world \n "),
            format!("[Message from chat \"Fix bug now\" ({id}, VM: dev)]\nhello world")
        );
        assert_eq!(
            format_incoming("\n\t\r\x1b", id, "Local", "ping"),
            format!("[Message from chat \"New chat\" ({id}, Local)]\nping")
        );
    }

    #[test]
    fn bridge_wire_types_roundtrip_and_defaults() {
        let target = Uuid::new_v4();
        let requests = [
            BridgeRequest {
                token: "tok-1".into(),
                op: BridgeOp::ListChats {
                    include_archived: false,
                },
            },
            BridgeRequest {
                token: "tok-2".into(),
                op: BridgeOp::SendToChat {
                    target_session_id: target,
                    message: "hi".into(),
                    wait_seconds: 30,
                },
            },
            BridgeRequest {
                token: "tok-3".into(),
                op: BridgeOp::ReadChat {
                    target_session_id: target,
                    limit: 15,
                    wait_seconds: 10,
                },
            },
        ];
        for req in &requests {
            let json = serde_json::to_string(req).unwrap();
            let decoded: BridgeRequest = serde_json::from_str(&json).unwrap();
            assert_eq!(&decoded, req);
        }

        // Verify snake_case op tag and serde defaults.
        let list_default: BridgeRequest =
            serde_json::from_str(r#"{"token":"t","op":"list_chats"}"#).unwrap();
        assert_eq!(
            list_default,
            BridgeRequest {
                token: "t".into(),
                op: BridgeOp::ListChats {
                    include_archived: false,
                },
            }
        );

        let send_default: BridgeRequest = serde_json::from_str(&format!(
            r#"{{"token":"t","op":"send_to_chat","target_session_id":"{target}","message":"yo"}}"#
        ))
        .unwrap();
        assert_eq!(
            send_default,
            BridgeRequest {
                token: "t".into(),
                op: BridgeOp::SendToChat {
                    target_session_id: target,
                    message: "yo".into(),
                    wait_seconds: 0,
                },
            }
        );

        let read_default: BridgeRequest = serde_json::from_str(&format!(
            r#"{{"token":"t","op":"read_chat","target_session_id":"{target}"}}"#
        ))
        .unwrap();
        assert_eq!(
            read_default,
            BridgeRequest {
                token: "t".into(),
                op: BridgeOp::ReadChat {
                    target_session_id: target,
                    limit: 0,
                    wait_seconds: 0,
                },
            }
        );

        let resp = BridgeResponse {
            ok: true,
            text: "done".into(),
        };
        let resp_json = serde_json::to_string(&resp).unwrap();
        assert_eq!(
            serde_json::from_str::<BridgeResponse>(&resp_json).unwrap(),
            resp
        );
    }

    #[test]
    fn format_chat_list_marks_access_statuses_and_empty_state() {
        let caller = Uuid::new_v4();
        let allowed_id = Uuid::new_v4();
        let blocked_id = Uuid::new_v4();
        let offline_id = Uuid::new_v4();

        let empty = format_chat_list(caller, false, &[]);
        assert!(empty.starts_with(&format!("Your chat: {caller} (full_access: false)\n\n")));
        assert!(empty.contains("No other chats found."));

        let only_self = format_chat_list(caller, false, &[sample_summary(caller)]);
        assert!(only_self.contains("access: (this chat)"));
        assert!(only_self.contains("No other chats found."));

        let chats = vec![
            ChatSummary {
                running: true,
                ..sample_summary(caller)
            },
            ChatSummary {
                title: "Worker".into(),
                provider: Provider::Codex,
                running: true,
                needs_approval: true,
                ..sample_summary(allowed_id)
            },
            ChatSummary {
                title: "Admin".into(),
                location: "VM: prod".into(),
                provider: Provider::Antigravity,
                full_access: true,
                archived: true,
                ..sample_summary(blocked_id)
            },
            ChatSummary {
                title: "Laptop".into(),
                location: "VM: off".into(),
                online: false,
                ..sample_summary(offline_id)
            },
        ];

        let out = format_chat_list(caller, false, &chats);
        assert!(out.starts_with(&format!("Your chat: {caller} (full_access: false)\n\n")));
        assert!(out.contains("access: (this chat)"));
        assert!(out.contains("status: running (waiting for approval)"));
        assert!(out.contains("agent: Codex"));
        assert!(out.contains("access: allowed"));
        assert!(out.contains("agent: Antigravity"));
        assert!(out.contains("archived: true"));
        assert!(out.contains("access: blocked (requires Full access)"));
        assert!(out.contains("status: offline"));
        assert!(out.contains("access: offline"));
        assert!(!out.contains("No other chats found."));

        // With caller_full_access = true, blocked_id becomes allowed.
        let out_full = format_chat_list(caller, true, &chats);
        assert!(!out_full.contains("blocked (requires Full access)"));
    }

    #[test]
    fn format_chat_messages_formats_header_filters_and_caps_chars() {
        let id = Uuid::new_v4();
        let mut chat = sample_summary(id);
        chat.running = true;
        chat.needs_approval = true;

        let empty = format_chat_messages(&chat, 0, &[]);
        assert!(empty.contains(&format!("chat_id: {id}")));
        assert!(empty.contains("status: waiting_for_approval"));
        assert!(!empty.contains("queued:"));
        assert!(empty.contains("(no messages)"));

        let lines = vec![
            ChatTranscriptLine {
                role: Role::User,
                text: "Hello".into(),
            },
            ChatTranscriptLine {
                role: Role::Tool,
                text: "ignored tool".into(),
            },
            ChatTranscriptLine {
                role: Role::Assistant,
                text: "   ".into(),
            },
            ChatTranscriptLine {
                role: Role::Assistant,
                text: "Hi there".into(),
            },
            ChatTranscriptLine {
                role: Role::Error,
                text: "Quota reached".into(),
            },
        ];
        let out = format_chat_messages(&chat, 2, &lines);
        assert!(out.contains("queued: 2"));
        assert!(out.contains("[User]\nHello"));
        assert!(out.contains("[Assistant]\nHi there"));
        assert!(out.contains("[Error]\nQuota reached"));
        assert!(!out.contains("ignored tool"));

        // Transcript character cap keeps most recent messages.
        let big_old = "a".repeat(15_000);
        let big_mid = "b".repeat(15_000);
        let small_new = "newest message".to_string();
        let capped = format_chat_messages(
            &chat,
            0,
            &[
                ChatTranscriptLine {
                    role: Role::User,
                    text: big_old,
                },
                ChatTranscriptLine {
                    role: Role::Assistant,
                    text: big_mid,
                },
                ChatTranscriptLine {
                    role: Role::User,
                    text: small_new,
                },
            ],
        );
        assert!(!capped.contains(&"a".repeat(100)));
        assert!(capped.contains(&"b".repeat(100)));
        assert!(capped.contains("[User]\nnewest message"));

        // Single oversized message is safely truncated on UTF-8 boundary.
        let huge = "å".repeat(MAX_TRANSCRIPT_CHARS + 500);
        let single_capped = format_chat_messages(
            &chat,
            0,
            &[ChatTranscriptLine {
                role: Role::Assistant,
                text: huge,
            }],
        );
        let body = single_capped.split_once("\n\n").unwrap().1;
        assert!(body.chars().count() <= MAX_TRANSCRIPT_CHARS);
        assert!(body.starts_with("[...truncated...]\n"));
    }

    #[test]
    fn extract_turn_reply_handles_claude_codex_antigravity_and_errors() {
        // Claude/Codex: TextDelta followed by finalized Text should not duplicate.
        let claude = vec![
            AgentEvent::TextDelta {
                text: "Checking ".into(),
            },
            AgentEvent::TextDelta {
                text: "files.".into(),
            },
            AgentEvent::Text {
                text: "Checking files.".into(),
            },
            AgentEvent::ToolCall {
                id: "1".into(),
                name: "Read".into(),
                input: "{}".into(),
            },
            AgentEvent::TextDelta {
                text: "All good.".into(),
            },
            AgentEvent::Text {
                text: "All good.".into(),
            },
        ];
        assert_eq!(extract_turn_reply(&claude), "Checking files.\n\nAll good.");

        // Antigravity: TextDelta only, split across ToolCall.
        let agy = vec![
            AgentEvent::TextDelta {
                text: "Step 1".into(),
            },
            AgentEvent::ToolCall {
                id: "1".into(),
                name: "Run".into(),
                input: "{}".into(),
            },
            AgentEvent::TextDelta {
                text: "Step 2".into(),
            },
        ];
        assert_eq!(extract_turn_reply(&agy), "Step 1\n\nStep 2");

        // Error fallback when no text was produced.
        let err_only = vec![AgentEvent::Error {
            message: "rate limited".into(),
            quota: true,
        }];
        assert_eq!(extract_turn_reply(&err_only), "rate limited");

        // Text wins over error when both exist.
        let text_and_err = vec![
            AgentEvent::Text {
                text: "Partial answer".into(),
            },
            AgentEvent::Error {
                message: "late error".into(),
                quota: false,
            },
        ];
        assert_eq!(extract_turn_reply(&text_and_err), "Partial answer");
    }

    #[test]
    fn extract_transcript_from_events_reconstructs_turns_and_limits() {
        let events = vec![
            AgentEvent::User {
                sender: None,
                text: "First question".into(),
                during_work: false,
            },
            AgentEvent::TextDelta {
                text: "Thinking".into(),
            },
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Read".into(),
                input: "{}".into(),
            },
            AgentEvent::TextDelta {
                text: "Answer 1".into(),
            },
            AgentEvent::User {
                sender: None,
                text: "Second question".into(),
                during_work: false,
            },
            AgentEvent::TextDelta {
                text: "Answer 2".into(),
            },
            AgentEvent::Text {
                text: "Answer 2".into(),
            },
            AgentEvent::Error {
                message: "Something failed".into(),
                quota: false,
            },
        ];

        let all = extract_transcript_from_events(&events, 10);
        assert_eq!(
            all,
            vec![
                ChatTranscriptLine {
                    role: Role::User,
                    text: "First question".into(),
                },
                ChatTranscriptLine {
                    role: Role::Assistant,
                    text: "Thinking\n\nAnswer 1".into(),
                },
                ChatTranscriptLine {
                    role: Role::User,
                    text: "Second question".into(),
                },
                ChatTranscriptLine {
                    role: Role::Assistant,
                    text: "Answer 2".into(),
                },
                ChatTranscriptLine {
                    role: Role::Error,
                    text: "Something failed".into(),
                },
            ]
        );

        let last_two = extract_transcript_from_events(&events, 2);
        assert_eq!(last_two, all[3..]);

        assert!(extract_transcript_from_events(&events, 0).is_empty());
    }

    #[test]
    fn cap_reply_chars_preserves_short_and_truncates_tail_safely() {
        assert_eq!(cap_reply_chars("hello", 100), "hello");

        let huge = format!("{}end-marker", "å".repeat(MAX_TRANSCRIPT_CHARS + 50));
        let capped = cap_reply_chars(&huge, MAX_TRANSCRIPT_CHARS);
        assert!(capped.chars().count() <= MAX_TRANSCRIPT_CHARS);
        assert!(capped.starts_with("[...truncated...]\n"));
        assert!(capped.ends_with("end-marker"));

        assert_eq!(cap_reply_chars("abcdef", 4), "cdef");
    }

    #[test]
    fn create_chat_mode_and_full_access_rules() {
        let project = Project::new("/repo", crate::Target::Local);
        let mut defaults = Session::new(&project, Provider::Claude);
        defaults.model = Some("opus".into());
        defaults.effort = Some("high".into());
        defaults.workflow = Some("leader".into());

        let base = |agent: Option<Provider>| CreateChat {
            project_id: project.id,
            message: "Do the work".into(),
            agent,
            model: None,
            effort: None,
            workflow: None,
            title: None,
            wait_seconds: 0,
        };

        // Plan stays Plan, even when caller has Full access or phone limits.
        for full in [false, true] {
            for approvals in [false, true] {
                let c = base(None).settings(&defaults, RunMode::Plan, full, approvals);
                assert_eq!(c.mode, RunMode::Plan, "full={full} approvals={approvals}");
                assert!(!c.yolo, "Full access is never inherited");
            }
        }

        // Auto stays Auto only without Full access, with approvals allowed, and when agent supports it.
        let c = base(None).settings(&defaults, RunMode::Auto, false, true);
        assert_eq!(c.mode, RunMode::Auto);
        assert!(!c.yolo);
        assert_eq!(c.model.as_deref(), Some("opus"));
        assert_eq!(c.effort.as_deref(), Some("high"));
        assert_eq!(c.workflow.as_deref(), Some("leader"));

        // Caller with Full access gives Manual (unless in Plan, tested above).
        let c = base(None).settings(&defaults, RunMode::Auto, true, true);
        assert_eq!(c.mode, RunMode::Manual);
        assert!(!c.yolo);

        // Phone without approvals: Auto becomes Manual.
        let c = base(None).settings(&defaults, RunMode::Auto, false, false);
        assert_eq!(c.mode, RunMode::Manual);

        // Manual always stays Manual.
        let c = base(None).settings(&defaults, RunMode::Manual, false, true);
        assert_eq!(c.mode, RunMode::Manual);

        // Switching agent drops caller's model/effort defaults, keeps workflow default.
        let c = base(Some(Provider::Codex)).settings(&defaults, RunMode::Auto, false, true);
        assert_eq!(c.provider, Provider::Codex);
        assert_eq!(c.model, None);
        assert_eq!(c.effort, None);
        assert_eq!(c.workflow.as_deref(), Some("leader"));
        assert_eq!(c.mode, RunMode::Auto);

        // Plan caller asking for Codex yields Plan, which configure_session now accepts.
        let c = base(Some(Provider::Codex)).settings(&defaults, RunMode::Plan, false, true);
        assert_eq!(c.mode, RunMode::Plan);
        let session = configure_session(&project, &c, true, true).unwrap();
        assert_eq!(session.leader, Provider::Codex);
        assert_eq!(session.mode, RunMode::Plan);
    }

    #[test]
    fn create_chat_rejects_unknown_fields_and_computes_title() {
        let id = Uuid::new_v4();
        // No tool parameter can change mode, enable Full access, or pass a free path.
        for extra in [
            r#""mode":"auto""#,
            r#""yolo":true"#,
            r#""full_access":true"#,
            r#""path":"/etc""#,
            r#""workdir":"/etc""#,
        ] {
            let raw = format!(r#"{{"project_id":"{id}","message":"hi",{extra}}}"#);
            assert!(
                serde_json::from_str::<CreateChat>(&raw).is_err(),
                "expected unknown field rejected: {extra}"
            );
        }

        let no_title = CreateChat {
            project_id: id,
            message: "\n  Fix login bug\nmore details".into(),
            agent: None,
            model: None,
            effort: None,
            workflow: None,
            title: None,
            wait_seconds: 0,
        };
        assert_eq!(no_title.chat_title(), "Fix login bug");

        let with_title = CreateChat {
            title: Some("Custom title".into()),
            ..no_title
        };
        assert_eq!(with_title.chat_title(), "Custom title");
    }

    #[test]
    fn bridge_tokens_enforce_three_creations_per_turn_and_reset_on_new_turn() {
        let tokens = BridgeTokens::default();
        let id = Uuid::new_v4();
        let t1 = tokens.mint(id, false);
        assert_eq!(
            tokens.verify(&t1),
            Some(CallerAuth {
                session_id: id,
                full_access: false
            })
        );
        assert!(tokens.reserve_creation(&t1).is_ok());
        assert!(tokens.reserve_creation(&t1).is_ok());
        assert!(tokens.reserve_creation(&t1).is_ok());
        assert!(tokens.reserve_creation(&t1).is_err());

        // Releasing a failed creation frees the slot.
        tokens.release_creation(&t1);
        assert!(tokens.reserve_creation(&t1).is_ok());
        assert!(tokens.reserve_creation(&t1).is_err());

        // New turn mints a fresh token with a fresh limit of 3.
        tokens.revoke(&t1);
        assert!(tokens.verify(&t1).is_none());
        let t2 = tokens.mint(id, false);
        assert!(tokens.reserve_creation(&t2).is_ok());
    }

    #[test]
    fn configure_session_validates_inputs_and_format_projects_shows_places() {
        let local = Project::new("/repo/api", crate::Target::Local);
        let vm = Project::new(
            "/srv/web",
            crate::Target::Remote {
                name: "prod-vm".into(),
            },
        );
        let json: serde_json::Value =
            serde_json::from_str(&format_projects(&[local.clone(), vm])).unwrap();
        let arr = json.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["place"], "local");
        assert_eq!(arr[0]["project_id"], local.id.to_string());
        assert_eq!(arr[1]["place"], "prod-vm");

        let valid = NewComputerChat {
            project_id: local.id,
            provider: Provider::Claude,
            model: Some("sonnet".into()),
            effort: Some("high".into()),
            workflow: Some("leader".into()),
            mode: RunMode::Manual,
            yolo: false,
            text: "Hello".into(),
        };
        assert!(configure_session(&local, &valid, true, true).is_ok());
        assert_eq!(
            configure_session(&local, &valid, false, true),
            Err("Agent is not installed")
        );
        assert_eq!(
            configure_session(&local, &valid, true, false),
            Err("Unknown workflow")
        );
        assert_eq!(
            configure_session(
                &local,
                &NewComputerChat {
                    model: Some("--bad".into()),
                    ..valid.clone()
                },
                true,
                true
            ),
            Err("Invalid model ID")
        );
        assert_eq!(
            configure_session(
                &local,
                &NewComputerChat {
                    effort: Some("turbo".into()),
                    ..valid.clone()
                },
                true,
                true
            ),
            Err("Invalid effort")
        );
        assert_eq!(
            configure_session(
                &local,
                &NewComputerChat {
                    text: "   ".into(),
                    ..valid
                },
                true,
                true
            ),
            Err("Empty message")
        );
    }
}

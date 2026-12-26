//! Shared types, access control, and formatting helpers for chat-to-chat communication.

use crate::{AgentEvent, Provider, Role};
use serde::{Deserialize, Serialize};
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
            AgentEvent::User { text, .. } => {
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
}

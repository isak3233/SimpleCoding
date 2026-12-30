//! Chattens innehåll: gör om agenthändelser till inlägg. Ren logik utan UI, så
//! att den kan testas här (utseendet kan inte verifieras på en headless server).

use sc_core::{AgentEvent, Message, Role, RunStatus, Sender};
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

const MAX_DETAIL: usize = 20_000;
/// Se `app::features::CLEAR`.
pub const CLEAR_TITLE: &str = "clear";
pub const SUMMARY_TITLE: &str = "summary";
const MAX_INPUT: usize = 4_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub msg: Message,
    /// Tar fortfarande emot text eller väntar på verktygsresultat.
    pub open: bool,
    pub tool_id: Option<String>,
    pub expanded: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Transcript {
    pub approvals: sc_core::Approvals,
    pub session_id: Uuid,
    pub items: Vec<Item>,
    /// Start indices of expanded tool runs (keyed by first item index in `items`).
    pub expanded_runs: HashSet<usize>,
    /// Första inlägget som ändrats sedan UI:t senast synkades.
    pub dirty_from: usize,
    pub usage: Option<Usage>,
    pub quota_hit: bool,
    last_created: i64,
    remote_seq: Option<u64>,
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… ({} more bytes)", &s[..end], s.len() - end)
}

/// Gör verktygets indata läsbar: kommando, fil, diff eller formaterad JSON.
pub fn describe_tool_input(name: &str, input: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(input) else {
        return truncate(input, MAX_INPUT);
    };
    let s = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default();
    let fenced = |lang: &str, body: &str| format!("```{lang}\n{}\n```", truncate(body, MAX_INPUT));
    let cmd = if !s("command").is_empty() {
        s("command")
    } else {
        s("CommandLine")
    };
    if !cmd.is_empty() {
        return fenced("sh", cmd);
    }
    let path = [s("file_path"), s("path"), s("Path"), s("notebook_path")]
        .into_iter()
        .find(|p| !p.is_empty())
        .unwrap_or_default();
    if v.get("old_string").is_some() || v.get("new_string").is_some() {
        let mut diff = String::new();
        for l in s("old_string").lines() {
            diff.push_str(&format!("-{l}\n"));
        }
        for l in s("new_string").lines() {
            diff.push_str(&format!("+{l}\n"));
        }
        return format!("{path}\n{}", fenced("diff", diff.trim_end()));
    }
    if name == "Write" && !s("content").is_empty() {
        return format!("{path}\n{}", fenced("", s("content")));
    }
    if !path.is_empty() && v.as_object().is_some_and(|o| o.len() <= 3) {
        return path.to_string();
    }
    if !s("pattern").is_empty() {
        return format!("`{}` {}", s("pattern"), path);
    }
    if !s("task").is_empty() {
        return truncate(s("task"), MAX_INPUT);
    }
    if !s("prompt").is_empty() {
        return truncate(s("prompt"), MAX_INPUT);
    }
    if v.as_object().is_some_and(|o| o.is_empty()) {
        return String::new();
    }
    fenced(
        "json",
        &serde_json::to_string_pretty(&v).unwrap_or_else(|_| input.to_string()),
    )
}

impl Transcript {
    pub fn new(session_id: Uuid) -> Transcript {
        Transcript {
            session_id,
            approvals: Default::default(),
            items: Vec::new(),
            expanded_runs: HashSet::new(),
            dirty_from: 0,
            usage: None,
            quota_hit: false,
            last_created: 0,
            remote_seq: None,
        }
    }

    pub fn starting_after(session_id: Uuid, last_created: i64) -> Self {
        Self {
            last_created,
            ..Self::new(session_id)
        }
    }

    /// Inlägg före den senaste `/clear`-markören visas inte och skickas inte.
    pub fn from_messages(session_id: Uuid, messages: Vec<Message>) -> Transcript {
        let mut t = Transcript::new(session_id);
        let start = messages
            .iter()
            .rposition(|m| m.role == Role::Info && m.title == CLEAR_TITLE)
            .unwrap_or(0);
        for m in messages.into_iter().skip(start) {
            t.last_created = t.last_created.max(m.created_at);
            t.items.push(Item {
                msg: m,
                open: false,
                tool_id: None,
                expanded: false,
            });
        }
        t
    }

    pub fn is_running(&self) -> bool {
        self.items.iter().any(|i| i.open)
    }

    fn mark_dirty(&mut self, index: usize) {
        self.dirty_from = self.dirty_from.min(index);
    }

    /// Markerar allt som synkat till UI:t.
    pub fn clean(&mut self) {
        self.dirty_from = self.items.len();
    }

    fn new_message(&mut self, role: Role, title: &str, body: &str) -> Message {
        let mut m = Message::new(self.session_id, role, title, body);
        // Samma händelse kan komma både från daemonen och via sync.
        if let Some(seq) = self.remote_seq {
            m.id = Uuid::new_v5(
                &self.session_id,
                format!("daemon:{seq}:{}", m.role.id()).as_bytes(),
            );
        }
        m.created_at = m.created_at.max(self.last_created + 1);
        self.last_created = m.created_at;
        m
    }

    fn push_item(&mut self, msg: Message, open: bool, tool_id: Option<String>) {
        self.mark_dirty(self.items.len());
        self.items.push(Item {
            msg,
            open,
            tool_id,
            expanded: false,
        });
    }

    /// Lägger till ett färdigt inlägg (t.ex. användarens prompt) och returnerar det för att sparas.
    pub fn add(&mut self, role: Role, title: &str, body: &str) -> Message {
        let m = self.new_message(role, title, body);
        self.push_item(m.clone(), false, None);
        m
    }

    fn open_assistant(&mut self) -> Option<usize> {
        // An injected user bubble or background approval may follow the still-streaming answer.
        let i = self.items.iter().rposition(|i| {
            i.msg.title != sc_core::queue::DURING_WORK
                && !(i.msg.role == Role::Tool && sc_core::approval::is_approval(&i.msg.title))
        })?;
        let item = &self.items[i];
        (item.open && item.msg.role == Role::Assistant).then_some(i)
    }

    /// Stänger pågående text. Returnerar den om den inte var tom.
    fn close_text(&mut self) -> Option<Message> {
        let i = self.open_assistant()?;
        self.items[i].open = false;
        self.mark_dirty(i);
        if self.items[i].msg.body.trim().is_empty() {
            self.items.remove(i);
            return None;
        }
        Some(self.items[i].msg.clone())
    }

    /// A failed connection may leave a local prompt without consuming a daemon
    /// sequence number. Keep both prompts if the user retries.
    /// Användarens egen prompt.
    #[cfg(test)]
    pub fn prompt(&mut self, seq: Option<u64>, text: &str) -> Message {
        self.prompt_from(seq, text, Sender::User)
    }

    pub fn prompt_from(&mut self, seq: Option<u64>, text: &str, sender: Sender) -> Message {
        self.approvals = Default::default();
        self.remote_seq = seq;
        let mut m = self.new_message(Role::User, "", text);
        m.sender = Some(sender);
        self.remote_seq = None;
        if seq.is_some() && self.items.iter().any(|item| item.msg.id == m.id) {
            m.id = Uuid::new_v4();
        }
        self.push_item(m.clone(), false, None);
        m
    }

    pub fn apply_at(&mut self, seq: Option<u64>, event: &AgentEvent) -> Vec<Message> {
        self.remote_seq = seq;
        let done = self.apply(event);
        self.remote_seq = None;
        done
    }

    pub fn finish_at(&mut self, seq: Option<u64>, status: RunStatus) -> Vec<Message> {
        self.remote_seq = seq;
        let done = self.finish(status);
        self.remote_seq = None;
        done
    }

    /// Tillämpar en händelse. Returnerar inlägg som blivit färdiga och ska sparas.
    pub fn apply(&mut self, event: &AgentEvent) -> Vec<Message> {
        let mut done = Vec::new();
        self.approvals.apply(event);
        match event {
            AgentEvent::User {
                text,
                during_work,
                sender,
            } => {
                let title = if *during_work {
                    sc_core::queue::DURING_WORK
                } else {
                    ""
                };
                let mut m = self.new_message(Role::User, title, text);
                m.sender.clone_from(sender);
                self.push_item(m.clone(), false, None);
                done.push(m);
            }
            AgentEvent::TextDelta { text } => match self.open_assistant() {
                Some(i) => {
                    self.items[i].msg.body.push_str(text);
                    self.mark_dirty(i);
                }
                None => {
                    let m = self.new_message(Role::Assistant, "", text);
                    self.push_item(m, true, None);
                }
            },
            AgentEvent::Text { text } => match self.open_assistant() {
                Some(i) => {
                    self.items[i].msg.body = text.clone();
                    done.extend(self.close_text());
                }
                None if !text.trim().is_empty() => {
                    let m = self.new_message(Role::Assistant, "", text);
                    self.push_item(m.clone(), false, None);
                    done.push(m);
                }
                None => {}
            },
            AgentEvent::Image { caption, .. } => {
                done.extend(self.close_text());
                let m = self.new_message(Role::Assistant, "image", caption);
                self.push_item(m.clone(), false, None);
                done.push(m);
            }
            AgentEvent::ToolCall { id, name, input } => {
                done.extend(self.close_text());
                let body = describe_tool_input(name, input);
                let m = self.new_message(Role::Tool, name, &body);
                self.push_item(m, true, Some(id.clone()));
            }
            AgentEvent::ToolResult {
                id,
                output,
                is_error,
            } => {
                let found = self
                    .items
                    .iter()
                    .rposition(|i| i.open && i.tool_id.as_deref() == Some(id.as_str()));
                if let Some(i) = found {
                    let item = &mut self.items[i];
                    item.open = false;
                    item.msg.detail = truncate(output, MAX_DETAIL);
                    if *is_error {
                        item.msg.title.push_str(" (failed)");
                    }
                    done.push(item.msg.clone());
                    self.mark_dirty(i);
                }
            }
            AgentEvent::Usage {
                input_tokens,
                output_tokens,
                cost_usd,
            } => {
                self.usage = Some(Usage {
                    input_tokens: *input_tokens,
                    output_tokens: *output_tokens,
                    cost_usd: *cost_usd,
                });
            }
            AgentEvent::Error { message, quota } => {
                done.extend(self.close_text());
                self.quota_hit |= quota;
                let body = if *quota {
                    format!(
                        "{message}\n\nQuota exhausted. Queued messages are kept. Choose another leader in the top bar and send again."
                    )
                } else {
                    message.clone()
                };
                let title = if *quota { "Quota exhausted" } else { "Error" };
                let m = self.new_message(Role::Error, title, &body);
                self.push_item(m.clone(), false, None);
                done.push(m);
            }
            AgentEvent::ApprovalResolved {
                request,
                answer,
                by,
                at,
            } => {
                let entry = sc_core::approval::format_resolved(request, answer, by);
                let before = self.last_created;
                let mut m = self.new_message(Role::Tool, &entry.title, &entry.body);
                m.detail = entry.detail;
                // The row's time is when it was answered, but never before the
                // item above it, as the store sorts on this.
                if *at > 0 {
                    m.created_at = (*at * 1000).max(before + 1);
                    self.last_created = self.last_created.max(m.created_at);
                }
                self.push_item(m.clone(), false, None);
                done.push(m);
            }
            AgentEvent::ApprovalRequested { .. }
            | AgentEvent::Started { .. }
            | AgentEvent::Finished { .. }
            | AgentEvent::Log { .. }
            | AgentEvent::Context { .. }
            | AgentEvent::Limits { .. }
            | AgentEvent::Model { .. }
            | AgentEvent::Unknown => {}
        }
        done
    }

    /// Körningen är slut: stänger öppna inlägg och lägger till en sammanfattning.
    pub fn finish(&mut self, status: RunStatus) -> Vec<Message> {
        let mut done: Vec<Message> = self.close_text().into_iter().collect();
        for i in 0..self.items.len() {
            if self.items[i].open {
                self.items[i].open = false;
                if self.items[i].msg.detail.is_empty() {
                    self.items[i].msg.detail = "(no result)".into();
                }
                done.push(self.items[i].msg.clone());
                self.mark_dirty(i);
            }
        }
        let mut summary = Vec::new();
        if status == RunStatus::Cancelled {
            summary.push("Cancelled".to_string());
        }
        if let Some(u) = self.usage.take() {
            let mut s = format!("{} in · {} out", u.input_tokens, u.output_tokens);
            if let Some(c) = u.cost_usd {
                s.push_str(&format!(" · ${c:.3}"));
            }
            summary.push(s);
        }
        if !summary.is_empty() {
            done.push(self.add(Role::Info, "", &summary.join(" · ")));
        }
        done
    }

    pub fn toggle(&mut self, index: usize) {
        if let Some(item) = self.items.get_mut(index) {
            item.expanded = !item.expanded;
            self.mark_dirty(index);
        }
    }

    pub fn toggle_run(&mut self, start: usize) {
        if !self.expanded_runs.remove(&start) {
            self.expanded_runs.insert(start);
        }
        self.mark_dirty(start);
    }

    pub fn tool_entries(&self) -> Vec<sc_core::tools::Entry<'_>> {
        self.items
            .iter()
            .map(|i| {
                let is_tool = i.msg.role == Role::Tool;
                let failed = is_tool
                    && !sc_core::approval::is_approval(&i.msg.title)
                    && sc_core::tools::parse_name(&i.msg.title).1;
                sc_core::tools::Entry {
                    is_tool,
                    name: &i.msg.title,
                    body: &i.msg.body,
                    open: i.open,
                    failed,
                }
            })
            .collect()
    }
}

/// När ledaren byts mitt i en chat har den nya ledaren ingen egen historik.
/// Då skickas de senaste inläggen med som text före prompten.
pub fn with_history(items: &[Item], prompt: &str, max_chars: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0;
    for item in items.iter().rev() {
        let who = match item.msg.role {
            Role::User => "User",
            Role::Assistant => "Assistant",
            Role::Info if item.msg.title == SUMMARY_TITLE => "Summary of the earlier conversation",
            _ => continue,
        };
        let line = format!("{who}: {}", item.msg.body.trim());
        used += line.len();
        if used > max_chars {
            break;
        }
        lines.push(line);
    }
    if lines.is_empty() {
        return prompt.to_string();
    }
    lines.reverse();
    format!(
        "Earlier in this chat:\n\n{}\n\n---\n\n{prompt}",
        lines.join("\n\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_hides_older_messages_and_summary_is_sent() {
        let id = Uuid::new_v4();
        let mut msgs = vec![
            Message::new(id, Role::User, "", "old"),
            Message::new(id, Role::Info, CLEAR_TITLE, "Context cleared."),
            Message::new(id, Role::Info, SUMMARY_TITLE, "We built X."),
            Message::new(id, Role::User, "", "new"),
        ];
        for (i, m) in msgs.iter_mut().enumerate() {
            m.created_at = i as i64;
        }
        let t = Transcript::from_messages(id, msgs);
        assert_eq!(t.items.len(), 3);
        let p = with_history(&t.items, "next", 1000);
        assert!(p.contains("Summary of the earlier conversation: We built X."));
        assert!(!p.contains("old"));
    }

    #[test]
    fn history_is_prepended_newest_kept_within_budget() {
        let mut t = Transcript::new(Uuid::new_v4());
        t.add(Role::User, "", "gammal fråga som är lång");
        t.add(Role::Assistant, "", "svar");
        t.add(Role::Tool, "Bash", "ls");
        let p = with_history(&t.items, "ny fråga", 25);
        assert_eq!(
            p,
            "Earlier in this chat:\n\nAssistant: svar\n\n---\n\nny fråga"
        );
        assert_eq!(with_history(&[], "x", 100), "x");
    }

    fn delta(t: &str) -> AgentEvent {
        AgentEvent::TextDelta { text: t.into() }
    }

    #[test]
    fn deltas_stream_into_one_item_that_text_replaces() {
        let mut t = Transcript::new(Uuid::new_v4());
        assert!(t.apply(&delta("Hej ")).is_empty());
        assert!(t.apply(&delta("där")).is_empty());
        assert_eq!(t.items.len(), 1);
        assert!(t.is_running());
        let done = t.apply(&AgentEvent::Text {
            text: "Hej där!".into(),
        });
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].body, "Hej där!");
        assert!(!t.is_running());
    }

    #[test]
    fn injected_prompt_preserves_the_open_assistant_message() {
        let mut t = Transcript::new(Uuid::new_v4());
        t.apply(&delta("He"));
        t.apply(&AgentEvent::User {
            sender: None,
            text: "extra".into(),
            during_work: true,
        });
        t.apply(&delta("llo"));
        let done = t.apply(&AgentEvent::Text {
            text: "Hello!".into(),
        });
        assert_eq!(t.items.len(), 2);
        assert_eq!(done[0].body, "Hello!");
        assert_eq!(t.items[1].msg.title, sc_core::queue::DURING_WORK);
        assert_eq!(t.items[1].msg.body, "extra");
    }
    #[test]
    fn approval_time_comes_from_the_message_when_drawn() {
        let mut t = Transcript::new(Uuid::new_v4());
        let at = sc_core::now() - 3 * 86_400;
        let request = sc_core::ApprovalRequest {
            id: "r".into(),
            session_id: t.session_id,
            tool: "Bash".into(),
            summary: "ls".into(),
            input_json: "{}".into(),
            created_at: at,
        };
        let done = t.apply(&AgentEvent::ApprovalResolved {
            request: Box::new(request),
            answer: sc_core::ApprovalAnswer::new("r".into(), true, false),
            by: "Phone".into(),
            at,
        });
        assert_eq!(done[0].detail, "Phone");
        assert_eq!(done[0].created_at, at * 1000);

        // Reopened from the stored message.
        let mut again = Transcript::from_messages(t.session_id, done);
        again.items[0].expanded = true;
        let entries = again.tool_entries();
        let rows = sc_core::tools::group(&entries, false);
        let sc_core::tools::Row::ToolRun(run) = &rows[0] else {
            panic!("expected approval row");
        };
        let row = crate::ui::tool_run_item(run, &again.items, true);
        let step = slint::Model::row_data(&row.steps, 0).unwrap();
        let detail = slint::Model::row_data(&step.detail, 0).unwrap();
        assert_eq!(
            detail.text.as_str(),
            format!("Phone · {}", sc_core::message_time::label(at))
        );
    }

    #[test]
    fn tool_call_closes_text_and_waits_for_result() {
        let mut t = Transcript::new(Uuid::new_v4());
        t.apply(&delta("Läser"));
        let done = t.apply(&AgentEvent::ToolCall {
            id: "1".into(),
            name: "Read".into(),
            input: r#"{"file_path":"/a.rs"}"#.into(),
        });
        assert_eq!(done.len(), 1, "texten sparas när verktyget börjar");
        assert_eq!(t.items[1].msg.body, "/a.rs");
        let done = t.apply(&AgentEvent::ToolResult {
            id: "1".into(),
            output: "innehåll".into(),
            is_error: true,
        });
        assert_eq!(done[0].detail, "innehåll");
        assert_eq!(done[0].title, "Read (failed)");
        // Ordningen i databasen följer ordningen i chatten.
        assert!(t.items[0].msg.created_at < t.items[1].msg.created_at);
    }

    #[test]
    fn finish_closes_open_items_and_summarizes_usage() {
        let mut t = Transcript::new(Uuid::new_v4());
        t.apply(&AgentEvent::ToolCall {
            id: "1".into(),
            name: "Bash".into(),
            input: r#"{"command":"sleep 100"}"#.into(),
        });
        t.apply(&delta("   "));
        t.apply(&AgentEvent::Usage {
            input_tokens: 10,
            output_tokens: 2,
            cost_usd: Some(0.01),
        });
        let done = t.finish(RunStatus::Cancelled);
        assert_eq!(done.len(), 2, "tomt textblock sparas inte");
        assert_eq!(done[0].detail, "(no result)");
        assert_eq!(done[1].body, "Cancelled · 10 in · 2 out · $0.010");
        assert!(!t.is_running());
    }

    #[test]
    fn quota_error_suggests_another_leader() {
        let mut t = Transcript::new(Uuid::new_v4());
        let done = t.apply(&AgentEvent::Error {
            message: "RESOURCE_EXHAUSTED".into(),
            quota: true,
        });
        assert!(t.quota_hit);
        assert!(done[0].body.contains("another leader"));
    }

    #[test]
    fn edit_input_becomes_a_diff() {
        let body = describe_tool_input(
            "Edit",
            r#"{"file_path":"a.rs","old_string":"x = 1","new_string":"x = 2"}"#,
        );
        assert_eq!(body, "a.rs\n```diff\n-x = 1\n+x = 2\n```");
        assert_eq!(
            describe_tool_input("Bash", r#"{"command":"ls"}"#),
            "```sh\nls\n```"
        );
        assert_eq!(
            describe_tool_input("run_command", r#"{"CommandLine":"git status"}"#),
            "```sh\ngit status\n```"
        );
        assert_eq!(describe_tool_input("Shell", "ls -la"), "ls -la");
    }

    #[test]
    fn dirty_tracking_points_at_first_changed_item() {
        let mut t = Transcript::new(Uuid::new_v4());
        t.add(Role::User, "", "a");
        t.add(Role::User, "", "b");
        t.clean();
        assert_eq!(t.dirty_from, 2);
        t.apply(&delta("x"));
        assert_eq!(t.dirty_from, 2);
        t.clean();
        t.toggle(0);
        assert_eq!(t.dirty_from, 0);
    }

    #[test]
    fn chat_rule_auto_approval_gives_no_card_and_groups_as_tool_item() {
        let id = Uuid::new_v4();
        let mut t = Transcript::new(id);
        let request = sc_core::ApprovalRequest {
            id: "auto".into(),
            session_id: id,
            tool: "Bash".into(),
            summary: "cargo test".into(),
            input_json: r#"{"command":"cargo test"}"#.into(),
            created_at: 100,
        };
        let done = t.apply(&AgentEvent::ApprovalResolved {
            request: Box::new(request),
            answer: sc_core::ApprovalAnswer::new("auto".into(), true, false),
            by: "Chat rule".into(),
            at: 101,
        });
        assert!(t.approvals.card().is_none());
        assert_eq!(done.len(), 1);
        assert_eq!(t.items.len(), 1);
        assert_eq!(t.items[0].msg.role, Role::Tool);
        assert_eq!(t.items[0].msg.title, "Auto-approved · Bash");
        assert_eq!(t.items[0].msg.body, "cargo test");
        assert!(t.items[0].msg.detail.starts_with("Chat rule"));

        let rows = sc_core::tools::group(&t.tool_entries(), false);
        assert_eq!(rows.len(), 1);
        let sc_core::tools::Row::ToolRun(run) = &rows[0] else {
            panic!("expected grouped tool row");
        };
        assert_eq!(run.step_label, "1 approval");
        assert_eq!(run.summary, "1 approved");
    }

    #[test]
    fn streaming_assistant_text_continues_after_approval() {
        let id = Uuid::new_v4();
        let mut t = Transcript::new(id);
        t.apply(&delta("Checking "));
        let request = sc_core::ApprovalRequest {
            id: "req".into(),
            session_id: id,
            tool: "Bash".into(),
            summary: "git status".into(),
            input_json: r#"{"command":"git status"}"#.into(),
            created_at: 100,
        };
        t.apply(&AgentEvent::ApprovalResolved {
            request: Box::new(request),
            answer: sc_core::ApprovalAnswer::new("req".into(), true, false),
            by: "Desktop".into(),
            at: 101,
        });
        t.apply(&delta("status."));
        let done = t.apply(&AgentEvent::Text {
            text: "Checking status.".into(),
        });
        assert_eq!(t.items.len(), 2);
        assert_eq!(done.len(), 1);
        assert_eq!(t.items[0].msg.role, Role::Assistant);
        assert_eq!(t.items[0].msg.body, "Checking status.");
        assert!(!t.items[0].open);
        assert_eq!(t.items[1].msg.role, Role::Tool);
        assert_eq!(t.items[1].msg.title, "Approved · Bash");
    }
}

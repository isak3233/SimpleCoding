use crate::{AgentEvent, message_time};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub session_id: Uuid,
    pub tool: String,
    pub summary: String,
    pub input_json: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalAnswer {
    pub id: String,
    pub allow: bool,
    #[serde(default)]
    pub always_for_chat: bool,
    #[serde(default)]
    pub message: Option<String>,
}

impl ApprovalAnswer {
    pub fn new(id: String, allow: bool, always: bool) -> Self {
        Self {
            id,
            allow,
            always_for_chat: allow && always,
            message: None,
        }
    }
}

/// Claudes verktyg för att lämna plan-läget. Godkänns aldrig automatiskt.
pub const EXIT_PLAN_MODE: &str = "ExitPlanMode";

/// The most characters of one field that the approval card shows.
const SHOWN_LIMIT: usize = 20_000;
/// A summary longer than this may not fit on the card's one line.
const LINE_LIMIT: usize = 60;

/// What the approval card shows. The request itself is never changed.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalText {
    pub tool: String,
    pub summary: String,
    pub input: String,
    /// The summary needs more than one line, so the card must show all of it.
    pub cut: bool,
}

impl ApprovalRequest {
    /// Är det en plan som väntar på att godkännas?
    pub fn is_plan(&self) -> bool {
        self.tool == EXIT_PLAN_MODE
    }

    /// Planens Markdown.
    fn plan(&self) -> Option<String> {
        let input: serde_json::Value = serde_json::from_str(&self.input_json).ok()?;
        let plan = input.get("plan")?.as_str()?.trim();
        (self.is_plan() && !plan.is_empty()).then(|| plan.to_owned())
    }

    pub fn shown(&self) -> ApprovalText {
        let summary = shown_text(&self.full_summary());
        let cut = summary.contains('\n') || summary.chars().nth(LINE_LIMIT).is_some();
        ApprovalText {
            tool: shown_text(&self.tool),
            summary,
            input: shown_text(&self.input_json),
            cut,
        }
    }

    /// Summaries are sent with line breaks collapsed to spaces, which can make
    /// two commands read as one. Show the command from the input in that case.
    fn full_summary(&self) -> String {
        if let Some(plan) = self.plan() {
            return plan;
        }
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        serde_json::from_str::<serde_json::Value>(&self.input_json)
            .ok()
            .and_then(|input| Some(input.get("command")?.as_str()?.to_owned()))
            .filter(|command| words(command) == words(&self.summary))
            .map(|command| command.trim_end_matches('\n').to_owned())
            .unwrap_or_else(|| self.summary.clone())
    }
}

/// Makes characters that can mislead visible and limits the length.
fn shown_text(text: &str) -> String {
    let mut chars = text.chars();
    let mut out = String::new();
    for c in chars.by_ref().take(SHOWN_LIMIT) {
        let hidden = (c.is_control() && c != '\n' && c != '\t')
            || matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}' | '\u{feff}');
        if hidden {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    let rest = chars.count();
    if rest > 0 {
        out.push_str(&format!("\n… {rest} more characters are not shown"));
    }
    out
}

/// Classification of a resolved approval recorded in chat history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalKind {
    Approved,
    AutoApproved,
    Denied,
}

/// Formatted chat history entry for a resolved approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalEntry {
    pub kind: ApprovalKind,
    pub title: String,
    pub body: String,
    pub detail: String,
}

const APPROVED_PREFIX: &str = "Approved · ";
const AUTO_APPROVED_PREFIX: &str = "Auto-approved · ";
const DENIED_PREFIX: &str = "Denied · ";

/// Recognises the title of an approval item in chat history.
pub fn kind(title: &str) -> Option<ApprovalKind> {
    let title = title.trim();
    if title.starts_with(APPROVED_PREFIX) {
        Some(ApprovalKind::Approved)
    } else if title.starts_with(AUTO_APPROVED_PREFIX) {
        Some(ApprovalKind::AutoApproved)
    } else if title.starts_with(DENIED_PREFIX) {
        Some(ApprovalKind::Denied)
    } else {
        None
    }
}

pub fn is_approval(title: &str) -> bool {
    kind(title).is_some()
}

/// Formats a resolved approval as a compact chat history entry.
pub fn format_resolved(
    request: &ApprovalRequest,
    answer: &ApprovalAnswer,
    by: &str,
) -> ApprovalEntry {
    let shown = request.shown();
    let (kind, prefix) = if !answer.allow {
        (ApprovalKind::Denied, DENIED_PREFIX)
    } else if by == "Chat rule" {
        (ApprovalKind::AutoApproved, AUTO_APPROVED_PREFIX)
    } else {
        (ApprovalKind::Approved, APPROVED_PREFIX)
    };
    let tool = if shown.tool.trim().is_empty() {
        "Tool"
    } else {
        shown.tool.as_str()
    };
    let title = format!("{prefix}{tool}");
    let detail = shown_text(by.trim());
    ApprovalEntry {
        kind,
        title,
        body: shown.summary,
        detail,
    }
}

/// The line shown for a resolved approval: who answered (the stored `detail`) and
/// when (unix seconds). Built when drawn, as the time label depends on today's date.
pub fn answered(who: &str, at: i64) -> String {
    let time = message_time::label(at);
    match (who.is_empty(), time.is_empty()) {
        (false, false) => format!("{who} · {time}"),
        (true, _) => time,
        (false, true) => who.to_owned(),
    }
}

/// Formats an approval's command and who/when metadata for the phone's two-line
/// `ToolStep` view: first line is a one-line summary, second line is who/when.
pub fn compact_text(body: &str, detail: &str) -> String {
    let first = crate::tools::one_line_summary(body);
    let second = crate::tools::one_line_summary(detail);
    match (first.is_empty(), second.is_empty()) {
        (true, true) => String::new(),
        (false, true) => first,
        (true, false) => second,
        (false, false) => format!("{first}\n{second}"),
    }
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approvals {
    pub pending: Vec<ApprovalRequest>,
}

impl Approvals {
    pub fn apply(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::ApprovalRequested { request } => {
                if !self.pending.iter().any(|r| r.id == request.id) {
                    self.pending.push(request.clone());
                }
            }
            AgentEvent::ApprovalResolved { request, .. } => {
                self.pending.retain(|r| r.id != request.id);
            }
            AgentEvent::User {
                during_work: false, ..
            } => *self = Self::default(),
            _ => {}
        }
    }

    pub fn card(&self) -> Option<&ApprovalRequest> {
        self.pending.first()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(summary: &str, input_json: &str) -> ApprovalRequest {
        ApprovalRequest {
            id: "r".into(),
            session_id: Uuid::nil(),
            tool: "Bash".into(),
            summary: summary.into(),
            input_json: input_json.into(),
            created_at: 0,
        }
    }

    #[test]
    fn a_plan_is_shown_as_its_markdown() {
        let mut r = request(
            "Fix it",
            r##"{"plan":"# Fix it\n\n- one","planFilePath":"/p"}"##,
        );
        // Only the plan tool: another tool with a `plan` field keeps its summary.
        assert!(!r.is_plan());
        assert_eq!(r.shown().summary, "Fix it");
        r.tool = EXIT_PLAN_MODE.into();
        assert!(r.is_plan());
        let shown = r.shown();
        assert_eq!(shown.summary, "# Fix it\n\n- one");
        assert!(shown.cut);
    }

    #[test]
    fn long_or_multi_line_summaries_are_cut() {
        assert!(!request(&"a".repeat(60), "{}").shown().cut);
        assert!(request(&"a".repeat(61), "{}").shown().cut);
        assert!(request("ls\nrm x", "{}").shown().cut);
        assert!(!request("gh --version", "{}").shown().cut);
    }

    #[test]
    fn collapsed_commands_get_their_lines_back() {
        let r = request("make rm -rf /", r#"{"command":"make\nrm -rf /\n"}"#);
        let shown = r.shown();
        assert_eq!(shown.summary, "make\nrm -rf /");
        assert!(shown.cut);
        // A summary that says something else is kept.
        let other = request("Delete files", r#"{"command":"rm x"}"#);
        assert_eq!(other.shown().summary, "Delete files");
    }

    #[test]
    fn misleading_characters_are_visible() {
        let mut r = request("a\u{202e}b\r\u{200b}\tc", "x\u{feff}\u{2066}\n");
        r.tool = "Ba\u{200d}sh".into();
        let shown = r.shown();
        assert_eq!(shown.summary, "a\\u{202e}b\\u{d}\\u{200b}\tc");
        assert_eq!(shown.input, "x\\u{feff}\\u{2066}\n");
        assert_eq!(shown.tool, "Ba\\u{200d}sh");
        assert_eq!(r.summary, "a\u{202e}b\r\u{200b}\tc");
    }

    #[test]
    fn huge_text_says_how_much_is_left_out() {
        let long = "å".repeat(SHOWN_LIMIT + 7);
        let shown = request(&long, &long).shown();
        let expected = format!(
            "{}\n… 7 more characters are not shown",
            "å".repeat(SHOWN_LIMIT)
        );
        assert_eq!(shown.summary, expected);
        assert_eq!(shown.input, expected);
        let exact = "a".repeat(SHOWN_LIMIT);
        assert_eq!(request("x", &exact).shown().input, exact);
    }

    #[test]
    fn old_approvals_json_with_last_field_parses() {
        let r = request("gh --version", "{}");
        let json = serde_json::json!({
            "pending": [&r],
            "last": {
                "request": &r,
                "status": "Approved · Desktop · 12:00",
            },
        })
        .to_string();
        let parsed: Approvals = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.card(), Some(&r));
    }

    #[test]
    fn a_new_turn_clears_the_card_whoever_started_it() {
        let user = |sender, during_work| AgentEvent::User {
            text: "go".into(),
            during_work,
            sender,
        };
        for sender in [None, Some(crate::Sender::User), Some(crate::Sender::App)] {
            let mut approvals = Approvals::default();
            approvals.apply(&AgentEvent::ApprovalRequested {
                request: request("ls", "{}"),
            });
            approvals.apply(&user(sender.clone(), true));
            assert!(approvals.card().is_some(), "{sender:?}");
            approvals.apply(&user(sender.clone(), false));
            assert!(approvals.card().is_none(), "{sender:?}");
        }
    }

    #[test]
    fn chat_rule_auto_approval_leaves_no_card_and_formats_entry() {
        let r = request("gh --version", r#"{"command":"gh --version"}"#);
        let answer = ApprovalAnswer::new(r.id.clone(), true, false);
        let mut approvals = Approvals::default();
        approvals.apply(&AgentEvent::ApprovalResolved {
            request: Box::new(r.clone()),
            answer: answer.clone(),
            by: "Chat rule".into(),
            at: 124,
        });
        assert!(approvals.card().is_none());

        let entry = format_resolved(&r, &answer, "Chat rule");
        assert_eq!(entry.kind, ApprovalKind::AutoApproved);
        assert_eq!(entry.title, "Auto-approved · Bash");
        assert_eq!(entry.body, "gh --version");
        // No time in the stored text: it would be wrong on a later day.
        assert_eq!(entry.detail, "Chat rule");
        assert_eq!(
            answered(&entry.detail, 124),
            format!("Chat rule · {}", message_time::label(124))
        );
        assert_eq!(kind(&entry.title), Some(ApprovalKind::AutoApproved));
        assert!(is_approval(&entry.title));
    }
}

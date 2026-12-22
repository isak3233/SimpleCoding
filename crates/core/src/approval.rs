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

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approvals {
    pub pending: Vec<ApprovalRequest>,
    pub last: Option<(ApprovalRequest, String)>,
}

impl Approvals {
    pub fn apply(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::ApprovalRequested { request } => {
                if !self.pending.iter().any(|r| r.id == request.id) {
                    self.pending.push(request.clone());
                }
            }
            AgentEvent::ApprovalResolved {
                request,
                answer,
                by,
                at,
            } => {
                self.pending.retain(|r| r.id != request.id);
                let decision = if answer.allow { "Approved" } else { "Denied" };
                self.last = Some((
                    request.as_ref().clone(),
                    format!("{decision} · {by} · {}", message_time::label(*at)),
                ));
            }
            AgentEvent::User {
                during_work: false, ..
            } => *self = Self::default(),
            _ => {}
        }
    }

    pub fn card(&self) -> Option<(&ApprovalRequest, &str)> {
        self.pending
            .first()
            .map(|r| (r, ""))
            .or_else(|| self.last.as_ref().map(|(r, s)| (r, s.as_str())))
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
}

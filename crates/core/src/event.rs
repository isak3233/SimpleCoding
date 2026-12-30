//! Gemensamma händelser som alla adaptrar översätter sina JSON-rader till.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    ApprovalRequested {
        request: crate::ApprovalRequest,
    },
    ApprovalResolved {
        request: Box<crate::ApprovalRequest>,
        answer: crate::ApprovalAnswer,
        by: String,
        at: i64,
    },
    /// Användarens prompt för turen.
    User {
        text: String,
        #[serde(default)]
        during_work: bool,
        /// Vem som skrev den. `None`: från en äldre version.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender: Option<crate::Sender>,
    },
    /// Ledarens konversations-id, för att kunna fortsätta chatten.
    Started {
        conversation_id: String,
    },
    /// En bit text medan den strömmar.
    TextDelta {
        text: String,
    },
    /// Ett färdigt textblock. Ersätter delarna som strömmat sedan förra blocket.
    Text {
        text: String,
    },
    /// An image/screenshot sent by the AI directly into the conversation.
    Image {
        #[serde(default)]
        caption: String,
        image: crate::protocol::ImageAttachment,
    },
    ToolCall {
        id: String,
        name: String,
        /// Indata som JSON eller kort text.
        input: String,
    },
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        cost_usd: Option<f64>,
    },
    Error {
        message: String,
        /// Kvot slut: låt användaren välja en annan agent.
        quota: bool,
    },
    /// Körningen är klar. Kommer från CLI:t; processens slutkod läggs till av köraren.
    Finished {
        ok: bool,
    },
    /// Rad från stderr eller okänd rad.
    Log {
        line: String,
    },
    /// Hur mycket av kontextfönstret som används just nu. `window` 0 = okänt.
    Context {
        used: u64,
        window: u64,
    },
    /// Leverantörens kvotfönster (t.ex. 5 timmar och en vecka).
    Limits {
        windows: Vec<LimitWindow>,
    },
    /// Modellen och resonemangsnivån turen faktiskt kör på. Blir inget inlägg i chatten.
    Model {
        model: String,
        #[serde(default)]
        effort: Option<String>,
    },
    /// Händelse från en nyare version (daemon och app i olika versioner).
    #[serde(other)]
    Unknown,
}

/// Ett kvotfönster: hur stor del som är använd och när det återställs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LimitWindow {
    /// T.ex. "5 hours", "Week" eller "Gemini · Week".
    pub name: String,
    /// 0–100.
    pub used_percent: f64,
    /// Unix-tid i sekunder, om känd.
    #[serde(default)]
    pub resets_at: Option<i64>,
}

/// Känner igen kvotfel från alla tre CLI:erna.
pub fn looks_like_quota_error(text: &str) -> bool {
    let lower = text.to_lowercase();
    // Claudes tillfälliga 429-fel säger uttryckligen att kvoten inte är slut.
    if lower.contains("not your usage limit") {
        return false;
    }
    if hit_a_limit(&lower) {
        return true;
    }
    [
        "resource_exhausted",
        "quota",
        "usage limit",
        "rate limit reached",
        "rate_limit_exceeded",
        "limit reached",
        "out of credits",
        "insufficient_quota",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// "You've hit your 5-hour limit", "hit your weekly limit", "hit your Opus limit" …
/// Högst tre ord mellan "hit your" och "limit", i samma mening.
fn hit_a_limit(lower: &str) -> bool {
    lower.match_indices("hit your ").any(|(at, needle)| {
        let sentence = lower[at + needle.len()..]
            .split(['.', '!', '?', ',', ';', ':', '\n', '·'])
            .next()
            .unwrap_or_default();
        sentence
            .split_whitespace()
            .take(4)
            .any(|word| word == "limit")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_serialize_with_a_type_tag() {
        let json = serde_json::to_string(&AgentEvent::TextDelta { text: "x".into() }).unwrap();
        assert_eq!(json, r#"{"type":"text_delta","text":"x"}"#);
    }

    #[test]
    fn unknown_events_from_newer_versions_are_tolerated() {
        let e: AgentEvent = serde_json::from_str(r#"{"type":"brand_new","x":1}"#).unwrap();
        assert_eq!(e, AgentEvent::Unknown);
    }

    #[test]
    fn quota_errors_are_recognized() {
        assert!(looks_like_quota_error(
            "RESOURCE_EXHAUSTED (code 429): Individual quota reached."
        ));
        assert!(looks_like_quota_error(
            "You've hit your usage limit. Try again later."
        ));
        assert!(!looks_like_quota_error("file not found"));
        for text in [
            "You've hit your 5-hour limit · resets 2:20am (Europe/Stockholm)",
            "You've hit your weekly limit · resets Dec 30, 9am",
            "You've hit your Opus limit",
            "You've hit your session limit · resets 3pm",
            "You've hit your limit · resets 3pm",
        ] {
            assert!(looks_like_quota_error(text), "{text}");
        }
        for text in [
            "The upload failed: file size limit is 5 MB",
            "You hit your head. There is no limit to this.",
            "Check whether you hit your rate of change before the recursion depth limit",
            "API Error: Server is temporarily limiting requests (not your usage limit) · Rate limited",
            "API Error: 529 Overloaded",
        ] {
            assert!(!looks_like_quota_error(text), "{text}");
        }
    }
}

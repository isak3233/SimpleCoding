//! Gemensamma händelser som alla adaptrar översätter sina JSON-rader till.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    /// Ledarens konversations-id, för att kunna fortsätta chatten.
    Started { conversation_id: String },
    /// En bit text medan den strömmar.
    TextDelta { text: String },
    /// Ett färdigt textblock. Ersätter delarna som strömmat sedan förra blocket.
    Text { text: String },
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
    Finished { ok: bool },
    /// Rad från stderr eller okänd rad.
    Log { line: String },
}

/// Känner igen kvotfel från alla tre CLI:erna.
pub fn looks_like_quota_error(text: &str) -> bool {
    let lower = text.to_lowercase();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_serialize_with_a_type_tag() {
        let json = serde_json::to_string(&AgentEvent::TextDelta { text: "x".into() }).unwrap();
        assert_eq!(json, r#"{"type":"text_delta","text":"x"}"#);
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
    }
}

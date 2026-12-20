//! Sidoagenten: tar emot korta anteckningar (buggar, idéer) medan huvudagenten arbetar,
//! skriver dem i FIXES.md eller ROADMAP.md och säger till huvudagenten om den behöver veta.
//!
//! Den kör som en egen process (samma leverantör som chatten, men billigare modell och
//! låg effort) i projektmappen, lokalt eller på VM:en. Den får ändra filer men inte köra
//! kommandon. Meddelandet till huvudagenten skickas direkt om huvudagenten är ledig,
//! annars köas det tills den nuvarande körningen är klar.

use sc_core::{Provider, Session};
use uuid::Uuid;

pub const FILES: &str = "FIXES.md and ROADMAP.md";

/// Sidoagentens körning har ett eget id, härlett ur chattens.
pub fn side_id(main: Uuid) -> Uuid {
    Uuid::from_u128(main.as_u128() ^ 0x5eed_0000_0000_0000_0000_0000_0000_51de)
}

/// Snabb och billig modell per leverantör (None = CLI:ts standard).
pub fn model(provider: Provider) -> Option<String> {
    match provider {
        Provider::Claude => Some("sonnet".into()),
        Provider::Codex | Provider::Antigravity => None,
    }
}

pub fn prompt(session: &Session, recent: &str, note: &str, first: bool) -> String {
    let mut p = String::new();
    if first {
        p.push_str(&format!(
            "You are the side agent for the project in {}. Another agent (the main agent) is \
             working in this folder right now on: \"{}\". The user sends you short notes while \
             it works: bugs, things that do not work, ideas and roadmap items.\n\n\
             For each note:\n\
             1. Write it down. Bugs and things that do not work go in FIXES.md, new features \
             and future work in ROADMAP.md (create the file with a `# Fixes` or `# Roadmap` \
             heading if it is missing). Add one concise checklist item (`- [ ] …`) with enough \
             detail to act on. Do not add duplicates. Only edit these two files and do not run \
             commands.\n\
             2. Decide if the main agent should know now (it affects what it is doing, or it is \
             an urgent bug). Most roadmap ideas do not need to interrupt it.\n\
             3. Reply in one or two short sentences saying what you did, and end with exactly \
             one line: `TO_AGENT: <short message for the main agent>` or `TO_AGENT: NONE`.\n\n",
            session.workdir, session.title
        ));
    }
    if !recent.trim().is_empty() {
        p.push_str("What the main agent did recently:\n");
        p.push_str(recent.trim());
        p.push_str("\n\n");
    }
    p.push_str("Note from the user:\n");
    p.push_str(note.trim());
    p
}

/// Sidoagentens svar: (text att visa, meddelande till huvudagenten).
pub fn split_reply(text: &str) -> (String, Option<String>) {
    let mut shown = Vec::new();
    let mut message = None;
    for line in text.lines() {
        let trimmed = line.trim().trim_matches('`');
        if let Some(m) = trimmed.strip_prefix("TO_AGENT:") {
            let m = m.trim();
            if !m.is_empty() && !m.eq_ignore_ascii_case("none") {
                message = Some(m.to_string());
            }
        } else {
            shown.push(line);
        }
    }
    (shown.join("\n").trim().to_string(), message)
}

/// Meddelandet som huvudagenten får.
pub fn to_main(message: &str) -> String {
    format!("[Message from the side agent, which tracks the user's notes in {FILES}]\n{message}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_is_split_into_text_and_message() {
        let (text, msg) = split_reply("Added to FIXES.md.\nTO_AGENT: The login button crashes.");
        assert_eq!(text, "Added to FIXES.md.");
        assert_eq!(msg.as_deref(), Some("The login button crashes."));
        let (_, none) = split_reply("Added to ROADMAP.md.\n`TO_AGENT: NONE`");
        assert!(none.is_none());
    }

    #[test]
    fn side_id_is_stable_and_different() {
        let id = Uuid::new_v4();
        assert_eq!(side_id(id), side_id(id));
        assert_ne!(side_id(id), id);
        assert_eq!(side_id(side_id(id)), id);
    }
}

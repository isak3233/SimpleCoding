//! Sidoagenten: tar emot korta anteckningar (buggar, idéer) medan huvudagenten arbetar,
//! skriver dem i FIXES.md eller ROADMAP.md och säger till huvudagenten om den behöver veta.
//!
//! Den kör som en egen process (samma leverantör som chatten, men billigare modell och
//! låg effort) i projektmappen, lokalt eller på VM:en. Den får ändra filer men inte köra
//! kommandon. Meddelandet till huvudagenten skickas direkt om huvudagenten är ledig,
//! annars köas det tills den nuvarande körningen är klar.

use crate::{Provider, Session};
use uuid::Uuid;

pub const FILES: &str = "FIXES.md and ROADMAP.md";

/// Infoposter som börjar så här visas som sidoagentens svar (kort med vanlig textstorlek).
pub const PREFIX: &str = "Side agent: ";

/// Verktygsfel som betyder att agenten inte fick skriva filen.
pub fn permission_denied(output: &str) -> bool {
    let o = output.to_lowercase();
    o.contains("permission") || o.contains("not allowed") || o.contains("denied")
}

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

/// Svarsformatet upprepas i varje prompt, så att äldre sidokonversationer också får det.
const REPLY_FORMAT: &str = "Reply format: one or two short sentences saying what you did, then zero or \
more lines `TASK: <self-contained task for the main agent>` (one per task) and optionally one line \
`TO_AGENT: <short information for the main agent>`. Write nothing after those lines.";

pub fn prompt(session: &Session, recent: &str, note: &str, first: bool) -> String {
    project_prompt(&session.workdir, &session.title, recent, note, first)
}

pub fn project_prompt(workdir: &str, title: &str, recent: &str, note: &str, first: bool) -> String {
    let mut p = String::new();
    if first {
        p.push_str(&format!(
            "You are the side agent for the project in {}. Another agent (the main agent) is \
             working in this folder right now on: \"{}\". The user sends you short notes while \
             it works: bugs, things that do not work, ideas, roadmap items, tasks and questions.\n\n\
             For each note:\n\
             1. Write it down. Bugs and things that do not work go in FIXES.md, new features \
             and future work in ROADMAP.md (create the file with a `# Fixes` or `# Roadmap` \
             heading if it is missing). Add one concise checklist item (`- [ ] …`) with enough \
             detail to act on. Do not add duplicates. Only edit these two files and do not run \
             commands. Questions need no file entry; answer them briefly.\n\
             2. Send work to the main agent as tasks. If the user wants something fixed, changed \
             or added (a bug they hit, a request, \"do X\", \"fix Y\"), add a `TASK:` line with \
             everything the main agent needs: what is wrong, what should happen instead, where \
             if you know. Only skip the task when the user says it is for later or just an idea \
             for the roadmap. If you could not write the file, say so and ask the main agent in \
             the task to add the entry too.\n\
             3. Use `TO_AGENT:` only for information the main agent should know that is not a \
             task.\n\n",
            workdir, title
        ));
    }
    if !recent.trim().is_empty() {
        p.push_str("What the main agent did recently:\n");
        p.push_str(recent.trim());
        p.push_str("\n\n");
    }
    p.push_str("Note from the user:\n");
    p.push_str(note.trim());
    p.push_str("\n\n");
    p.push_str(REPLY_FORMAT);
    p
}

/// Sidoagentens svar: text att visa, uppgifter och övrig information till huvudagenten.
#[derive(Debug, Default, PartialEq)]
pub struct Reply {
    pub shown: String,
    pub tasks: Vec<String>,
    pub info: Option<String>,
}

impl Reply {
    pub fn has_message(&self) -> bool {
        !self.tasks.is_empty() || self.info.is_some()
    }
}

fn marker<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let t = line
        .trim()
        .trim_matches('`')
        .trim_start_matches(['-', '*', ' ', '`']);
    let rest = t.strip_prefix(name)?.strip_prefix(':')?.trim();
    (!rest.is_empty() && !rest.eq_ignore_ascii_case("none")).then_some(rest)
}

pub fn split_reply(text: &str) -> Reply {
    let mut reply = Reply::default();
    let mut shown = Vec::new();
    for line in text.lines() {
        let t = line
            .trim()
            .trim_matches('`')
            .trim_start_matches(['-', '*', ' ', '`']);
        if t.starts_with("TASK:") || t.starts_with("TO_AGENT:") {
            if let Some(task) = marker(line, "TASK") {
                reply.tasks.push(task.to_string());
            } else if let Some(info) = marker(line, "TO_AGENT") {
                reply.info = Some(info.to_string());
            }
        } else {
            shown.push(line);
        }
    }
    reply.shown = shown.join("\n").trim().to_string();
    reply
}

/// Meddelandet som huvudagenten får.
pub fn to_main(reply: &Reply) -> String {
    let mut s = format!("[From the side agent, which tracks the user's notes in {FILES}]");
    if !reply.tasks.is_empty() {
        s.push_str("\nThe user asked for these tasks. Do them as part of your work (or right after the current step), then say in your reply that they are done:");
        for t in &reply.tasks {
            s.push_str("\n- ");
            s.push_str(t);
        }
    }
    if let Some(info) = &reply.info {
        s.push('\n');
        s.push_str(info);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_is_split_into_text_tasks_and_info() {
        let r = split_reply(
            "Added to FIXES.md.\nTASK: The login button crashes; fix it.\n- `TASK: Add dark mode.`\nTO_AGENT: FYI the API changed.",
        );
        assert_eq!(r.shown, "Added to FIXES.md.");
        assert_eq!(
            r.tasks,
            ["The login button crashes; fix it.", "Add dark mode."]
        );
        assert_eq!(r.info.as_deref(), Some("FYI the API changed."));
        let msg = to_main(&r);
        assert!(msg.contains("- Add dark mode.") && msg.contains("FYI the API changed."));
        let none = split_reply("Added to ROADMAP.md.\n`TO_AGENT: NONE`\nTASK: none");
        assert!(!none.has_message());
        assert_eq!(none.shown, "Added to ROADMAP.md.");
    }

    #[test]
    fn every_prompt_repeats_the_reply_format() {
        let s = Session::new(
            &crate::Project::new("/p", crate::Target::Local),
            Provider::Claude,
        );
        assert!(prompt(&s, "", "fix it", false).contains("TASK:"));
    }

    #[test]
    fn side_id_is_stable_and_different() {
        let id = Uuid::new_v4();
        assert_eq!(side_id(id), side_id(id));
        assert_ne!(side_id(id), id);
        assert_eq!(side_id(side_id(id)), id);
    }
}

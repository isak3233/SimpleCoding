//! Sidoagenten: svarar på frågor om projektet och chatten medan huvudagenten arbetar, och tar
//! emot anteckningar (buggar, idéer) som den skriver i FIXES.md eller ROADMAP.md. Bara det
//! användaren vill ha gjort skickas till huvudagenten, aldrig frågor.
//!
//! Den kör som en egen process (samma leverantör som chatten, men billigare modell) i projektmappen, lokalt eller på VM:en. Den får ändra filer men inte köra
//! kommandon, utom det CLI:t självt släpper igenom, t.ex. `git log`. Meddelandet till huvudagenten skickas direkt om huvudagenten är ledig,
//! annars köas det tills den nuvarande körningen är klar.

use crate::Provider;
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

pub const EFFORT: &str = "medium";

/// Så börjar infoposten med användarens anteckning.
pub const NOTE_PREFIX: &str = "Note for the side agent: ";

/// Vem som skrev en rad i [`context`].
pub const USER: &str = "User";
pub const MAIN_AGENT: &str = "Main agent";
pub const TO_SIDE: &str = "User to you";
pub const SIDE: &str = "You";

/// Så mycket av chatten får rum. Prompten är ett argument på kommandoraden hos agy, och
/// Windows tar högst 32 767 tecken; de andra läser långa prompter från stdin.
fn context_limit(provider: Provider) -> usize {
    match provider {
        Provider::Claude | Provider::Codex => 60_000,
        Provider::Antigravity => 16_000,
    }
}

fn head(s: &str, max: usize) -> &str {
    &s[..s.floor_char_boundary(max)]
}

fn tail(s: &str, max: usize) -> &str {
    &s[s.ceil_char_boundary(s.len().saturating_sub(max))..]
}

/// Chatten för sidoagenten: de senaste raderna som får rum, äldst först. Varje körning får
/// allt på nytt, så att svaret bygger på det som gäller nu.
pub fn context<'a>(
    provider: Provider,
    lines: impl DoubleEndedIterator<Item = (&'static str, &'a str)>,
) -> String {
    const LONGEST: usize = 5000;
    let mut left = context_limit(provider);
    let mut shown = Vec::new();
    for (who, body) in lines.rev() {
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        let line = if body.len() > LONGEST {
            format!(
                "{who}: {}\n[…]\n{}",
                head(body, LONGEST * 3 / 4),
                tail(body, LONGEST / 4)
            )
        } else {
            format!("{who}: {body}")
        };
        if line.len() > left {
            shown.push("[Older messages are not shown.]".to_string());
            break;
        }
        left -= line.len();
        shown.push(line);
    }
    shown.reverse();
    shown.join("\n\n")
}

pub fn prompt(workdir: &str, title: &str, context: &str, note: &str) -> String {
    let mut p = format!(
        "You are the side agent for the project in {workdir}. Another agent (the main agent) is \
         working in this folder on: \"{title}\". The user writes to you so that the main agent \
         is not disturbed.\n\n\
         Questions: answer them yourself, fully and concretely, also hard ones such as why \
         something was chosen, what the alternatives were, how the code works or what the main \
         agent is doing. Use the conversation below, and read the project's files as needed. For \
         history you may run `git log`, `git show`, `git diff` and `git blame`, one plain command \
         at a time without pipes; run nothing else. Say what you base the answer on. If the \
         reason is not written anywhere, say so and give your best explanation marked as such. \
         Never pass a question on to the main agent and never tell the user to ask it. A \
         question is not a task, even when it is about a problem (\"why is X slow?\").\n\n\
         Bugs, ideas and requests: add one concise checklist item (`- [ ] …`) to FIXES.md (bugs, \
         things that do not work) or ROADMAP.md (features, future work). Create the file with a \
         `# Fixes` or `# Roadmap` heading if it is missing, and add no duplicates. Never edit any \
         other file. If the user clearly wants it fixed, changed or added now, also end your \
         reply with one line per task:\n\
         TASK: <self-contained task: what is wrong, what should happen instead, where>\n\
         These lines are sent to the main agent and interrupt it, so leave them out for \
         questions, for later and for loose ideas. If you could not write the file, ask for the \
         entry in the task.\n\n"
    );
    if !context.trim().is_empty() {
        p.push_str("<conversation>\n");
        p.push_str(context.trim());
        p.push_str("\n</conversation>\n\n");
    }
    p.push_str("The user writes to you now:\n");
    p.push_str(note.trim());
    p.push_str(
        "\n\nReply in the user's language. Answer a question directly, as long as it needs to be \
         and no longer. For a note, one or two sentences on what you did are enough.",
    );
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

/// Så börjar [`to_main`].
pub const TO_MAIN_PREFIX: &str = "[From the side agent, which tracks";

/// Meddelandet som huvudagenten får.
pub fn to_main(reply: &Reply) -> String {
    let mut s = format!("{TO_MAIN_PREFIX} the user's notes in {FILES}]");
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
    fn the_prompt_has_the_conversation_and_keeps_questions_here() {
        let context = context(
            Provider::Claude,
            [
                (USER, "Which database?"),
                (MAIN_AGENT, "SQLite, since it needs no server."),
                (TO_SIDE, " "),
            ]
            .into_iter(),
        );
        assert_eq!(
            context,
            "User: Which database?\n\nMain agent: SQLite, since it needs no server."
        );
        let p = prompt("/p", "Sync", &context, "Why SQLite?");
        assert!(p.contains("since it needs no server") && p.contains("Why SQLite?"));
        assert!(p.contains("TASK:") && p.contains("Never pass a question on"));
    }

    #[test]
    fn a_long_conversation_keeps_its_latest_part() {
        let long = "å".repeat(4000);
        let lines: Vec<_> = (0..100).map(|i| format!("{i} {long} end{i}")).collect();
        for p in Provider::ALL {
            let c = context(p, lines.iter().map(|l| (USER, l.as_str())));
            assert!(c.len() < context_limit(p) + 1000, "{p:?}: {}", c.len());
            assert!(c.starts_with("[Older messages") && c.ends_with("end99"));
            assert!(!c.contains("end1\n"));
        }
    }

    #[test]
    fn side_id_is_stable_and_different() {
        let id = Uuid::new_v4();
        assert_eq!(side_id(id), side_id(id));
        assert_ne!(side_id(id), id);
        assert_eq!(side_id(side_id(id)), id);
    }
}

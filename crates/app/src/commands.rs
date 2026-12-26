//! Snedstreckskommandon i chattfältet, t.ex. `/clear`.

/// (namn, argument, beskrivning)
pub const COMMANDS: [(&str, &str, &str); 16] = [
    ("/clear", "", "Clear the chat and start a fresh context"),
    (
        "/compact",
        "",
        "Summarize the chat, then continue in a fresh context",
    ),
    ("/new", "", "Start a new chat in this project"),
    ("/archive", "", "Archive this chat"),
    ("/model", "<id>", "Set the model, e.g. /model opus"),
    ("/effort", "<level>", "Set reasoning effort: low … max"),
    (
        "/mode",
        "<manual|plan|auto>",
        "Set the mode, from the next message",
    ),
    ("/plan", "", "Turn on Plan mode"),
    (
        "/workflow",
        "<name>",
        "Choose a workflow, or /workflow none",
    ),
    (
        "/agent",
        "<claude|codex|antigravity>",
        "Change the agent for this chat",
    ),
    (
        "/side",
        "<question or note>",
        "Ask the side agent, or note a bug or an idea",
    ),
    ("/usage", "", "Show usage limits for all agents"),
    ("/context", "", "Show how much context the chat uses"),
    (
        "/continue",
        "<on|off>",
        "Continue by itself when usage resets",
    ),
    ("/queue", "", "Show or clear queued messages: /queue clear"),
    ("/help", "", "List commands"),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub name: String,
    pub arg: String,
}

/// `Some` om texten är ett kommando (`/ord`, inte en sökväg som `/home/x`).
pub fn parse(text: &str) -> Option<Command> {
    let text = text.trim();
    let rest = text.strip_prefix('/')?;
    let (name, arg) = match rest.split_once(char::is_whitespace) {
        Some((n, a)) => (n, a.trim()),
        None => (rest, ""),
    };
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    Some(Command {
        name: format!("/{}", name.to_lowercase()),
        arg: arg.to_string(),
    })
}

pub fn is_known(name: &str) -> bool {
    COMMANDS.iter().any(|(n, _, _)| *n == name)
}

/// Förslag medan man skriver ett kommando: bara när texten är `/` + början av ett namn.
pub fn hints(text: &str) -> Vec<(&'static str, &'static str, &'static str)> {
    let Some(prefix) = text.strip_prefix('/') else {
        return Vec::new();
    };
    if prefix.contains(char::is_whitespace) {
        return Vec::new();
    }
    let prefix = format!("/{}", prefix.to_lowercase());
    COMMANDS
        .iter()
        .copied()
        .filter(|(n, _, _)| n.starts_with(&prefix))
        .collect()
}

pub fn help() -> String {
    COMMANDS
        .iter()
        .map(|(n, a, d)| {
            if a.is_empty() {
                format!("{n} – {d}")
            } else {
                format!("{n} {a} – {d}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_recognized_but_paths_are_not() {
        assert_eq!(
            parse(" /model  opus "),
            Some(Command {
                name: "/model".into(),
                arg: "opus".into()
            })
        );
        assert_eq!(parse("/CLEAR").unwrap().name, "/clear");
        assert!(parse("/home/opc/file.rs is broken").is_none());
        assert!(parse("hello").is_none());
        assert!(is_known("/clear") && !is_known("/nope"));
    }

    #[test]
    fn hints_follow_the_prefix() {
        let names: Vec<_> = hints("/c").iter().map(|h| h.0).collect();
        assert_eq!(names, ["/clear", "/compact", "/context", "/continue"]);
        assert_eq!(hints("/").len(), COMMANDS.len());
        assert!(hints("/clear now").is_empty());
        assert!(hints("hej").is_empty());
    }
}

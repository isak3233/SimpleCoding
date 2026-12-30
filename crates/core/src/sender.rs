//! Vem som skrev ett meddelande som når en agent som användarens tur.
//!
//! Värden sätter avsändaren, aldrig agenten: en agents text kan därför inte få
//! meddelandet att se ut att komma från användaren. Sparat innan fältet fanns (`None`)
//! känns avsändaren igen på den fasta första raden som SimpleCoding själv skriver.

use crate::Provider;
use serde::{Deserialize, Serialize};

/// Högsta antal tecken av en chattitel i etiketten.
const MAX_TITLE_CHARS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Sender {
    /// Användaren själv, i appen eller på telefonen.
    User,
    /// Agenten i en annan chat, eller ledaren som gav en hjälpare sin uppgift.
    Chat {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<Provider>,
        #[serde(default)]
        title: String,
    },
    /// Hjälpagenter som blivit klara.
    Helpers {
        #[serde(default)]
        agents: Vec<Provider>,
    },
    SideAgent,
    /// SimpleCoding själv, t.ex. en schemalagd väckning.
    App,
    /// Från en nyare version. Aldrig användaren.
    #[serde(other)]
    Unknown,
}

fn short(agent: Provider) -> &'static str {
    match agent {
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
        Provider::Antigravity => "Antigravity",
    }
}

fn clean_title(title: &str) -> String {
    let words = title
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if words.chars().count() <= MAX_TITLE_CHARS {
        return words;
    }
    let mut cut: String = words.chars().take(MAX_TITLE_CHARS - 1).collect();
    cut.push('…');
    cut
}

impl Sender {
    pub fn chat(agent: Provider, title: &str) -> Sender {
        Sender::Chat {
            agent: Some(agent),
            title: clean_title(title),
        }
    }

    pub fn helpers(agents: impl IntoIterator<Item = Provider>) -> Sender {
        Sender::Helpers {
            agents: agents.into_iter().collect(),
        }
    }

    pub fn is_user(&self) -> bool {
        *self == Sender::User
    }

    /// Namnet som visas ovanför meddelandet.
    pub fn label(&self) -> String {
        match self {
            Sender::User => "You".into(),
            Sender::Chat { agent, title } => {
                let agent = agent.map_or("Agent", short);
                match clean_title(title) {
                    t if t.is_empty() => agent.into(),
                    t => format!("{agent} · {t}"),
                }
            }
            Sender::Helpers { agents } => match agents.as_slice() {
                [one] => format!("{} (helper)", short(*one)),
                _ => "Helper agents".into(),
            },
            Sender::SideAgent => "Side agent".into(),
            Sender::App => "SimpleCoding".into(),
            Sender::Unknown => "Agent".into(),
        }
    }

    /// Etiketten med tillägget för ett meddelande som skickades under pågående arbete.
    pub fn heading(&self, during_work: bool) -> String {
        if during_work {
            format!("{} · sent during work", self.label())
        } else {
            self.label()
        }
    }

    /// Avsändaren av ett användarinlägg: den sparade, annars den fasta första raden.
    pub fn resolve(stored: Option<&Sender>, text: &str) -> Sender {
        stored.cloned().unwrap_or_else(|| Sender::from_text(text))
    }

    /// Bara för inlägg sparade utan avsändare (äldre versioner).
    fn from_text(text: &str) -> Sender {
        let first = text.lines().next().unwrap_or_default().trim_end();
        if let Some(rest) = first.strip_prefix(crate::chat_link::INCOMING_PREFIX)
            && let Some(rest) = rest.strip_prefix('"')
            && let Some((title, _)) = rest.rsplit_once("\" (")
            && first.ends_with(")]")
        {
            return Sender::Chat {
                agent: None,
                title: clean_title(title),
            };
        }
        if crate::helper_report::is_report(text) {
            return Sender::Helpers {
                agents: crate::helper_report::single_agent(text)
                    .into_iter()
                    .collect(),
            };
        }
        if first.starts_with(crate::wakeup::RESUME_PREFIX) {
            return Sender::App;
        }
        if first.starts_with(crate::side::TO_MAIN_PREFIX) {
            return Sender::SideAgent;
        }
        Sender::User
    }

    /// För databasen.
    pub fn to_column(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn from_column(value: Option<String>) -> Option<Sender> {
        value
            .filter(|v| !v.is_empty())
            .map(|v| serde_json::from_str(&v).unwrap_or(Sender::Unknown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn labels_name_who_wrote_the_message() {
        assert_eq!(Sender::User.label(), "You");
        assert_eq!(
            Sender::chat(Provider::Claude, "Fix login").label(),
            "Claude · Fix login"
        );
        assert_eq!(Sender::chat(Provider::Codex, " \n ").label(), "Codex");
        assert_eq!(Sender::helpers([Provider::Codex]).label(), "Codex (helper)");
        assert_eq!(
            Sender::helpers([Provider::Codex, Provider::Codex]).label(),
            "Helper agents"
        );
        assert_eq!(Sender::App.label(), "SimpleCoding");
        assert_eq!(Sender::App.heading(true), "SimpleCoding · sent during work");
        // En chatt som heter "You" blir aldrig användaren.
        let you = Sender::chat(Provider::Claude, "You");
        assert!(!you.is_user());
        assert_eq!(you.label(), "Claude · You");
        assert!(
            Sender::chat(Provider::Claude, &"x".repeat(200))
                .label()
                .chars()
                .count()
                <= 70
        );
    }

    #[test]
    fn a_stored_sender_wins_over_the_text() {
        let report = "[Helper results]\nSimpleCoding started this turn";
        assert!(Sender::resolve(Some(&Sender::User), report).is_user());
        let chat = Sender::chat(Provider::Codex, "Other");
        assert_eq!(Sender::resolve(Some(&chat), "You"), chat);
    }

    #[test]
    fn old_messages_are_recognised_by_their_fixed_prefix() {
        let id = Uuid::new_v4();
        let incoming = crate::chat_link::format_incoming("Fix (the) \"bug\"", id, "local", "hi");
        assert_eq!(
            Sender::resolve(None, &incoming).label(),
            "Agent · Fix (the) \"bug\""
        );
        let note = crate::wakeup::resume_prompt("go on");
        assert_eq!(Sender::resolve(None, &note), Sender::App);
        let side = crate::side::to_main(&crate::side::split_reply("TASK: fix it"));
        assert_eq!(Sender::resolve(None, &side), Sender::SideAgent);
        for own in [
            "",
            "hello",
            "[Message from chat ...]\nquoted",
            "about [Helper results]",
            "You",
        ] {
            assert!(Sender::resolve(None, own).is_user(), "{own:?}");
        }
    }

    #[test]
    fn survives_the_database_and_newer_kinds() {
        for s in [
            Sender::User,
            Sender::chat(Provider::Antigravity, "a"),
            Sender::helpers([Provider::Claude]),
            Sender::SideAgent,
            Sender::App,
        ] {
            assert_eq!(Sender::from_column(Some(s.to_column())), Some(s));
        }
        assert_eq!(Sender::from_column(None), None);
        assert_eq!(
            Sender::from_column(Some(r#"{"kind":"robot","x":1}"#.into())),
            Some(Sender::Unknown)
        );
        assert!(!Sender::Unknown.is_user());
    }
}

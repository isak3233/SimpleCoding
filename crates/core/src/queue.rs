//! Shared queue and presentation for local, daemon and relayed chats.
use crate::Sender;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    User,
    Side,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedMessage {
    pub id: Uuid,
    pub text: String,
    #[serde(default)]
    pub source: Source,
    #[serde(default)]
    pub created_at: i64,
    /// Skrivet eller skickat från telefonen till en chat på datorn, som då är strängare.
    #[serde(default)]
    pub from_phone: bool,
    /// Överlämnat till agenten som arbetar, men inte bekräftat läst. Kan inte tas tillbaka;
    /// gränssnittet visar det som "Sending…".
    #[serde(default)]
    pub sent: bool,
    /// Queued by a non-Full-access chat; must never run if the target chat later enables Full access.
    #[serde(default)]
    pub no_full_access: bool,
    /// Vem som skrev det. `None`: sparat före fältet fanns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<Sender>,
}
impl QueuedMessage {
    /// Vem meddelandet kommer från, även för det som sparats utan avsändare.
    pub fn sender(&self) -> Sender {
        match (&self.sender, self.source) {
            (None, Source::Side) => Sender::SideAgent,
            (stored, _) => Sender::resolve(stored.as_ref(), &self.text),
        }
    }
    pub fn badge(&self) -> String {
        self.sender().label()
    }
    pub fn time(&self) -> String {
        crate::message_time::label(self.created_at)
    }
    /// Texten till en agent som redan arbetar. Chatten visar `text`.
    pub fn text_during_work(&self) -> String {
        // Ett CLI-kommando fungerar bara om det är hela texten.
        // Another chat's message is not from the user, so it asks for no answer to them.
        if !self.sender().is_user() || self.text.trim_start().starts_with('/') {
            return self.text.clone();
        }
        format!("{}\n\n{ANSWER_FIRST}", self.text)
    }
    pub fn preview(&self) -> String {
        let body = if self.source == Source::Side {
            self.text
                .lines()
                .skip(1)
                .find(|line| line.starts_with("- "))
                .or_else(|| self.text.lines().nth(1))
                .unwrap_or(&self.text)
        } else {
            &self.text
        };
        body.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(160)
            .collect()
    }
}
/// Läggs efter användarens text när den når agenten mitt i en tur. Utan det kvitterar
/// agenten ofta bara ("I'll look into it") och svarar först när hela uppgiften är klar.
/// Kort svar: en lång text mellan två verktygsanrop kommer från Claude bara sammanfattad.
const ANSWER_FIRST: &str = "[SimpleCoding: the user sent this while you were working and is \
waiting for a reply. Handle it before you continue your task. If it contains a question, look \
up only what you need and then write the answer itself as a text message of at most three short \
sentences. An acknowledgement such as 'I will check' is not an answer. Give any further details \
in your final message, which must also answer the question. If it asks for a change, say in one \
sentence how and when you will do it. Then continue your task, unless the user told you to stop \
or change it.]";

pub const DURING_WORK: &str = "You · sent during work";

/// Prompten för `/compact`. En sådan tur får inga köade meddelanden.
pub const COMPACT_PROMPT: &str = "Summarize this conversation so a fresh agent can continue the \
work: the goal, decisions made, what is done, what remains, and important files and commands. \
Be concise (at most 300 words). Do not change any files.";

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Queue(pub Vec<QueuedMessage>);
impl Queue {
    pub fn add(&mut self, text: String, source: Source) -> Uuid {
        let id = Uuid::new_v4();
        self.add_with_id(id, text, source);
        id
    }
    /// Ett meddelande som någon annan än användaren ligger bakom.
    pub fn add_from(&mut self, text: String, sender: Sender) -> Uuid {
        let id = self.add(text, Source::User);
        if let Some(m) = self.0.last_mut() {
            m.sender = Some(sender);
        }
        id
    }
    pub fn add_with_id(&mut self, id: Uuid, text: String, source: Source) {
        self.0.push(QueuedMessage {
            sender: Some(match source {
                Source::User => Sender::User,
                Source::Side => Sender::SideAgent,
            }),
            id,
            text,
            source,
            created_at: crate::now(),
            from_phone: false,
            sent: false,
            no_full_access: false,
        });
    }
    /// Användaren tar bort meddelandet. Ett överlämnat går inte att ta tillbaka.
    pub fn recall(&mut self, id: Uuid) -> bool {
        if self.0.iter().any(|m| m.id == id && m.sent) {
            return false;
        }
        self.remove(id).is_some()
    }
    // En utkorg är meddelanden till en VM:s kö som klienten sparar tills daemonen visat att
    // den har dem, så att de inte försvinner om anslutningen bryts före svaret.

    /// Utkorgen efter daemonens kö: det den innehåller eller har tagit emot är framme. En
    /// äldre daemon (`received` saknas) tar inte våra id:n, så där räcker samma text.
    pub fn confirm_queue(&mut self, items: &[QueuedMessage], received: Option<&[Uuid]>) -> bool {
        let before = self.0.len();
        self.0.retain(|m| {
            !items
                .iter()
                .any(|i| i.id == m.id || (received.is_none() && i.text == m.text))
                && !received.is_some_and(|r| r.contains(&m.id))
        });
        self.0.len() != before
    }
    /// Utkorgen efter ett `User`-inlägg: samma text efter att meddelandet skrevs är det.
    pub fn confirm_user(&mut self, text: &str, at: i64) -> bool {
        // VM:ens klocka får gå så här mycket efter klientens.
        const SLACK: i64 = 5;
        let Some(i) = self
            .0
            .iter()
            .position(|m| m.text == text && at >= m.created_at - SLACK)
        else {
            return false;
        };
        self.0.remove(i);
        true
    }
    /// Daemonens kö följd av det i utkorgen som inte nått den, för visning.
    pub fn with_unsent(&self, mut items: Vec<QueuedMessage>) -> Vec<QueuedMessage> {
        for m in &self.0 {
            if !items.iter().any(|i| i.id == m.id) {
                items.push(m.clone());
            }
        }
        items
    }
    /// Turen är slut: det som inte bekräftats går med en senare. `true` om något ändrades.
    pub fn reset_sent(&mut self) -> bool {
        let mut changed = false;
        for m in &mut self.0 {
            changed |= std::mem::take(&mut m.sent);
        }
        changed
    }
    pub fn remove(&mut self, id: Uuid) -> Option<QueuedMessage> {
        let i = self.0.iter().position(|m| m.id == id)?;
        Some(self.0.remove(i))
    }
    pub fn take_next(&mut self) -> Option<QueuedMessage> {
        let id = self.0.first()?.id;
        self.remove(id)
    }
    /// Nästa meddelande och dess plats. Telefonens hoppas över om de inte får skickas nu.
    pub fn take_sendable(&mut self, phone: bool) -> Option<(usize, QueuedMessage)> {
        self.take_sendable_for(phone, false)
    }
    /// Next sendable message and its index, skipping phone items when `!phone` and
    /// `no_full_access` items when the target chat has Full access enabled.
    pub fn take_sendable_for(
        &mut self,
        phone: bool,
        target_full_access: bool,
    ) -> Option<(usize, QueuedMessage)> {
        let i = self.0.iter().position(|m| {
            !((!phone && m.from_phone) || (target_full_access && m.no_full_access))
        })?;
        Some((i, self.0.remove(i)))
    }
    pub fn mark_from_phone(&mut self, id: Uuid) {
        for m in self.0.iter_mut().filter(|m| m.id == id) {
            m.from_phone = true;
        }
    }
    pub fn mark_no_full_access(&mut self, id: Uuid) {
        for m in self.0.iter_mut().filter(|m| m.id == id) {
            m.no_full_access = true;
        }
    }
    /// Removes what chats without Full access queued, for a chat that has it, and returns
    /// their ids. A message already handed to a turn is beyond recall and stays.
    pub fn drop_no_full_access(&mut self) -> Vec<Uuid> {
        let mut dropped = Vec::new();
        self.0.retain(|m| {
            let keep = m.sent || !m.no_full_access;
            if !keep {
                dropped.push(m.id);
            }
            keep
        });
        dropped
    }
    pub fn force(&mut self, id: Uuid) -> bool {
        let Some(item) = self.remove(id) else {
            return false;
        };
        self.0.insert(0, item);
        true
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_users_own_text_asks_for_an_answer_during_work() {
        let mut q = Queue::default();
        q.add("Why SQLite?".into(), Source::User);
        q.add("/context".into(), Source::User);
        q.add("[From the side agent]".into(), Source::Side);
        q.add_from(
            "Do it".into(),
            Sender::chat(crate::Provider::Codex, "Other"),
        );
        let sent: Vec<_> = q.0.iter().map(QueuedMessage::text_during_work).collect();
        assert!(sent[0].starts_with("Why SQLite?\n\n[SimpleCoding: "));
        assert_eq!(sent[1..], ["/context", "[From the side agent]", "Do it"]);
        assert_eq!(q.0[0].badge(), "You");
        assert_eq!(q.0[3].badge(), "Codex · Other");
        assert_eq!(q.0[0].text, "Why SQLite?");
    }

    #[test]
    fn phone_messages_can_be_held_back() {
        let mut q = Queue::default();
        let phone = q.add("phone".into(), Source::User);
        let mine = q.add("mine".into(), Source::User);
        q.mark_from_phone(phone);
        let saved = serde_json::to_string(&q).unwrap();
        assert_eq!(serde_json::from_str::<Queue>(&saved).unwrap(), q);
        let (i, item) = q.take_sendable(false).unwrap();
        assert_eq!((i, item.id), (1, mine));
        assert_eq!(q.take_sendable(false), None);
        assert_eq!(q.take_sendable(true).unwrap().1.id, phone);
    }
    #[test]
    fn a_handed_over_message_stays_until_read_or_reset() {
        let mut q = Queue::default();
        let a = q.add("a".into(), Source::User);
        q.0[0].sent = true;
        assert!(!q.recall(a));
        let saved = serde_json::to_string(&q).unwrap();
        assert_eq!(serde_json::from_str::<Queue>(&saved).unwrap(), q);
        assert!(q.reset_sent());
        assert!(!q.reset_sent());
        assert!(q.recall(a));
        assert!(q.is_empty());
        // Sparat före `sent` fanns.
        let old = format!(r#"[{{"id":"{a}","text":"a"}}]"#);
        assert!(!serde_json::from_str::<Queue>(&old).unwrap().0[0].sent);
    }
    #[test]
    fn only_proof_from_the_daemon_empties_an_outbox() {
        let mut outbox = Queue::default();
        let a = outbox.add("a".into(), Source::User);
        let b = outbox.add("b".into(), Source::User);
        let mut other = Queue::default();
        other.add("a".into(), Source::User);

        // En ny daemon går på id: samma text från en annan klient räcker inte.
        assert!(!outbox.confirm_queue(&other.0, Some(&[])));
        assert_eq!(outbox.with_unsent(other.0.clone()).len(), 3);
        // Mottaget och redan levererat.
        assert!(outbox.confirm_queue(&[], Some(&[a])));
        assert_eq!(outbox.0[0].id, b);
        // Gammal historik bekräftar inget.
        assert!(!outbox.confirm_user("b", 1));
        assert!(outbox.confirm_user("b", crate::now()));
        assert!(outbox.is_empty());

        // En äldre daemon ger meddelandet ett eget id.
        outbox.add("a".into(), Source::User);
        assert!(outbox.confirm_queue(&other.0, None));
        assert!(outbox.is_empty());
    }
    #[test]
    fn ordered_force_and_remove() {
        let mut q = Queue::default();
        let a = q.add("a".into(), Source::User);
        let b = q.add("b".into(), Source::Side);
        let c = q.add("c".into(), Source::User);
        assert!(q.force(c));
        assert_eq!(q.take_next().unwrap().id, c);
        assert!(!q.force(c));
        assert_eq!(q.remove(b).unwrap().source, Source::Side);
        assert_eq!(q.take_next().unwrap().id, a);
        assert_eq!(q.take_next(), None);
    }
    #[test]
    fn dropping_limited_messages_spares_those_a_turn_already_holds() {
        let mut q = Queue::default();
        let held = q.add_from(
            "[Message from chat \"a\"]\nhi".into(),
            Sender::chat(crate::Provider::Claude, "a"),
        );
        let waiting = q.add("waiting".into(), Source::User);
        let mine = q.add("mine".into(), Source::User);
        q.mark_no_full_access(held);
        q.mark_no_full_access(waiting);
        // Another chat's message does not ask for an answer to the user.
        assert_eq!(q.0[0].text_during_work(), q.0[0].text);
        q.0[0].sent = true;
        assert_eq!(q.drop_no_full_access(), [waiting]);
        assert_eq!(q.0.iter().map(|m| m.id).collect::<Vec<_>>(), [held, mine]);
    }
    #[test]
    fn no_full_access_defaults_false_and_is_held_back_when_target_has_full_access() {
        let id = Uuid::new_v4();
        let legacy_json = format!(r#"[{{"id":"{id}","text":"legacy"}}]"#);
        let legacy: Queue = serde_json::from_str(&legacy_json).unwrap();
        assert_eq!(legacy.0.len(), 1);
        assert!(legacy.0[0].sender.is_none() && legacy.0[0].sender().is_user());
        assert!(!legacy.0[0].no_full_access);
        assert!(!legacy.0[0].from_phone);

        let mut q = Queue::default();
        let restricted = q.add("from non-yolo chat".into(), Source::User);
        let normal = q.add("normal".into(), Source::User);
        let phone = q.add("phone".into(), Source::User);
        q.mark_no_full_access(restricted);
        q.mark_from_phone(phone);

        let saved = serde_json::to_string(&q).unwrap();
        assert_eq!(serde_json::from_str::<Queue>(&saved).unwrap(), q);

        // When target has Full access, `no_full_access` is skipped even when phone is allowed.
        let (i, item) = q.take_sendable_for(false, true).unwrap();
        assert_eq!((i, item.id), (1, normal));
        assert_eq!(q.take_sendable_for(false, true), None);

        let (i, item) = q.take_sendable_for(true, true).unwrap();
        assert_eq!((i, item.id), (1, phone));
        assert_eq!(q.take_sendable_for(true, true), None);

        // If target no longer has Full access, the restricted item becomes sendable.
        let (i, item) = q.take_sendable_for(false, false).unwrap();
        assert_eq!((i, item.id), (0, restricted));
        assert!(item.no_full_access);
        assert!(q.is_empty());
    }
}

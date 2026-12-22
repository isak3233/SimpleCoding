//! Shared queue and presentation for local, daemon and relayed chats.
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
}
impl QueuedMessage {
    pub fn badge(&self) -> &'static str {
        match self.source {
            Source::User => "You",
            Source::Side => "Side agent",
        }
    }
    pub fn time(&self) -> String {
        crate::message_time::label(self.created_at)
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
pub const DURING_WORK: &str = "You · sent during work";

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Queue(pub Vec<QueuedMessage>);
impl Queue {
    pub fn add(&mut self, text: String, source: Source) -> Uuid {
        let id = Uuid::new_v4();
        self.0.push(QueuedMessage {
            id,
            text,
            source,
            created_at: crate::now(),
            from_phone: false,
        });
        id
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
        let i = self.0.iter().position(|m| phone || !m.from_phone)?;
        Some((i, self.0.remove(i)))
    }
    pub fn mark_from_phone(&mut self, id: Uuid) {
        for m in self.0.iter_mut().filter(|m| m.id == id) {
            m.from_phone = true;
        }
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
}

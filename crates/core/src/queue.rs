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
}
impl QueuedMessage {
    pub fn badge(&self) -> &'static str {
        match self.source {
            Source::User => "You",
            Source::Side => "Side agent",
        }
    }
    pub fn time(&self) -> String {
        chrono::DateTime::from_timestamp(self.created_at, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
            .unwrap_or_default()
    }
    pub fn preview(&self) -> String {
        self.text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(160)
            .collect()
    }
}
pub fn injected(text: &str) -> String {
    format!("sent during work\n{text}")
}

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

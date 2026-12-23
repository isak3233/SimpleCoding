//! Utkorgen för en VM-chats kö, sparad i databasen. Reglerna finns i `sc_core::queue`.

use sc_core::queue::{Queue, QueuedMessage, Source};
use sc_store::{Result, Store};
use uuid::Uuid;

fn key(session_id: Uuid) -> String {
    format!("outbox:{session_id}")
}

pub fn load(store: &Store, session_id: Uuid) -> Queue {
    store
        .meta(&key(session_id))
        .ok()
        .flatten()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

fn save(store: &Store, session_id: Uuid, outbox: &Queue) -> Result<()> {
    let json = if outbox.is_empty() {
        String::new()
    } else {
        serde_json::to_string(outbox).unwrap_or_default()
    };
    store.set_meta(&key(session_id), &json)
}

/// Sparar om `change` säger att något ändrades.
fn update(store: &Store, session_id: Uuid, change: impl FnOnce(&mut Queue) -> bool) -> Result<()> {
    let mut outbox = load(store, session_id);
    if change(&mut outbox) {
        save(store, session_id, &outbox)?;
    }
    Ok(())
}

pub fn add(store: &Store, session_id: Uuid, text: String, source: Source) -> Result<Uuid> {
    let mut outbox = load(store, session_id);
    let id = outbox.add(text, source);
    save(store, session_id, &outbox)?;
    Ok(id)
}

pub fn discard(store: &Store, session_id: Uuid, id: Uuid) -> Result<()> {
    update(store, session_id, |q| q.remove(id).is_some())
}

pub fn clear(store: &Store, session_id: Uuid) -> Result<()> {
    update(store, session_id, |q| {
        let had = !q.is_empty();
        q.0.clear();
        had
    })
}

pub fn confirm_queue(
    store: &Store,
    session_id: Uuid,
    items: &[QueuedMessage],
    received: Option<&[Uuid]>,
) -> Result<()> {
    update(store, session_id, |q| q.confirm_queue(items, received))
}

pub fn confirm_user(store: &Store, session_id: Uuid, text: &str, at: i64) -> Result<()> {
    update(store, session_id, |q| q.confirm_user(text, at))
}

//! Lokal SQLite-lagring. Varje rad har `updated_at` och `rev` för kommande sync.

use rusqlite::{Connection, Result, params};
use sc_core::{Role, Session};
use std::path::Path;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    leader TEXT NOT NULL,
    model TEXT,
    workdir TEXT NOT NULL,
    yolo INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    rev INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    body TEXT NOT NULL,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    rev INTEGER NOT NULL DEFAULT 1
);
PRAGMA user_version = 1;
";

pub struct Store(Connection);

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(connection: Connection) -> Result<Self> {
        connection.execute_batch("PRAGMA foreign_keys = ON;")?;
        connection.execute_batch(SCHEMA)?;
        Ok(Store(connection))
    }

    pub fn create_session(&self, s: &Session) -> Result<()> {
        self.0.execute(
            "INSERT INTO sessions (id, title, leader, model, workdir, yolo) VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                s.id.to_string(),
                s.title,
                s.leader.id(),
                s.model,
                s.workdir.to_string_lossy(),
                s.yolo
            ],
        )?;
        Ok(())
    }

    pub fn add_message(&self, session_id: &str, role: Role, body: &str) -> Result<()> {
        let role = match role {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        self.0.execute(
            "INSERT INTO messages (session_id, role, body) VALUES (?1,?2,?3)",
            params![session_id, role, body],
        )?;
        Ok(())
    }

    /// (roll, text) i den ordning de skrevs.
    pub fn messages(&self, session_id: &str) -> Result<Vec<(String, String)>> {
        let mut query = self
            .0
            .prepare("SELECT role, body FROM messages WHERE session_id = ?1 ORDER BY id")?;
        query
            .query_map([session_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::{Provider, Target};

    #[test]
    fn messages_round_trip_and_require_a_session() {
        let store = Store::in_memory().unwrap();
        let session = Session {
            id: Default::default(),
            title: "test".into(),
            leader: Provider::Claude,
            model: None,
            workdir: ".".into(),
            target: Target::Local,
            yolo: false,
            remote_control: false,
        };
        store.create_session(&session).unwrap();
        let id = session.id.to_string();
        store.add_message(&id, Role::User, "hej").unwrap();
        assert_eq!(
            store.messages(&id).unwrap(),
            [("user".to_string(), "hej".to_string())]
        );
        assert!(store.add_message("finns-inte", Role::User, "x").is_err());
    }
}

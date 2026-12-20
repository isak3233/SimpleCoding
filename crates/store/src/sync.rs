//! Sync mellan lokala databaser via servern (SPEC avsnitt 10).
//!
//! - Klienten skickar rader med `dirty = 1` (`POST /v1/push`) och hämtar ändringar
//!   (`GET /v1/changes?since=REV`).
//! - Servern ger varje accepterad ändring ett stigande `rev`.
//! - Meddelanden läggs bara till. För övriga rader vinner senaste `updated_at`.

use crate::{Result, Store};
use rusqlite::{Connection, params, types::Value as SqlValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// En rad som skickas mellan klient och server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub table: String,
    pub id: String,
    pub updated_at: i64,
    /// Kolumnerna som JSON-objekt (utan `dirty`).
    pub data: Value,
    /// Sätts av servern.
    #[serde(default)]
    pub rev: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PushResult {
    pub accepted: usize,
    pub rev: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChangesPage {
    pub changes: Vec<Change>,
    /// Högsta `rev` på servern just nu.
    pub rev: i64,
    pub more: bool,
}

struct TableDef {
    name: &'static str,
    columns: &'static [&'static str],
    /// Kolumnen som avgör vem som vinner.
    stamp: &'static str,
    append_only: bool,
}

/// I den ordning de ska tillämpas (föräldrar först).
const TABLES: [TableDef; 4] = [
    TableDef {
        name: "projects",
        columns: &["id", "name", "path", "target", "updated_at", "deleted_at"],
        stamp: "updated_at",
        append_only: false,
    },
    TableDef {
        name: "sessions",
        columns: &[
            "id",
            "project_id",
            "title",
            "leader",
            "model",
            "workdir",
            "target",
            "yolo",
            "remote_control",
            "conversation_id",
            "status",
            "updated_at",
            "deleted_at",
            "archived",
            "effort",
            "workflow",
        ],
        stamp: "updated_at",
        append_only: false,
    },
    TableDef {
        name: "messages",
        columns: &[
            "id",
            "session_id",
            "role",
            "title",
            "body",
            "detail",
            "created_at",
        ],
        stamp: "created_at",
        append_only: true,
    },
    TableDef {
        name: "tasks",
        columns: &[
            "id",
            "session_id",
            "provider",
            "model",
            "prompt",
            "workdir",
            "worktree",
            "status",
            "result",
            "log",
            "created_at",
            "updated_at",
        ],
        stamp: "updated_at",
        append_only: false,
    },
];

fn table(name: &str) -> Option<&'static TableDef> {
    TABLES.iter().find(|t| t.name == name)
}

pub fn is_append_only(table_name: &str) -> bool {
    table(table_name).is_some_and(|t| t.append_only)
}

pub fn is_known_table(table_name: &str) -> bool {
    table(table_name).is_some()
}

fn to_json(v: SqlValue) -> Value {
    match v {
        SqlValue::Null => Value::Null,
        SqlValue::Integer(i) => Value::from(i),
        SqlValue::Real(f) => Value::from(f),
        SqlValue::Text(s) => Value::String(s),
        SqlValue::Blob(_) => Value::Null,
    }
}

fn to_sql(v: &Value) -> SqlValue {
    match v {
        Value::Null => SqlValue::Null,
        Value::Bool(b) => SqlValue::Integer(*b as i64),
        Value::Number(n) => n
            .as_i64()
            .map(SqlValue::Integer)
            .or_else(|| n.as_f64().map(SqlValue::Real))
            .unwrap_or(SqlValue::Null),
        Value::String(s) => SqlValue::Text(s.clone()),
        other => SqlValue::Text(other.to_string()),
    }
}

fn read_dirty(c: &Connection, t: &TableDef) -> Result<Vec<Change>> {
    let sql = format!(
        "SELECT {} FROM {} WHERE dirty = 1",
        t.columns.join(", "),
        t.name
    );
    let mut q = c.prepare(&sql)?;
    let rows = q.query_map([], |row| {
        let mut data = Map::new();
        for (i, col) in t.columns.iter().enumerate() {
            data.insert(col.to_string(), to_json(row.get::<_, SqlValue>(i)?));
        }
        Ok(data)
    })?;
    rows.map(|data| {
        let data = data?;
        Ok(Change {
            table: t.name.into(),
            id: data["id"].as_str().unwrap_or_default().to_string(),
            updated_at: data[t.stamp].as_i64().unwrap_or(0),
            data: Value::Object(data),
            rev: 0,
        })
    })
    .collect()
}

impl Store {
    /// Lokala ändringar som inte skickats än, föräldrar först.
    pub fn pending_changes(&self) -> Result<Vec<Change>> {
        let mut out = Vec::new();
        for t in &TABLES {
            out.extend(read_dirty(&self.0, t)?);
        }
        Ok(out)
    }

    /// Markerar skickade rader som synkade, om de inte ändrats sedan dess.
    pub fn mark_pushed(&self, changes: &[Change]) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        for ch in changes {
            let Some(t) = table(&ch.table) else { continue };
            tx.execute(
                &format!(
                    "UPDATE {} SET dirty = 0 WHERE id = ?1 AND {} = ?2",
                    t.name, t.stamp
                ),
                params![ch.id, ch.updated_at],
            )?;
        }
        tx.commit()
    }

    /// Tillämpar ändringar från servern. Lokala ändringar som är nyare behålls.
    pub fn apply_remote(&self, changes: &[Change]) -> Result<usize> {
        // Raderna kommer i rev-ordning, så ett meddelande kan komma före sin session.
        self.0.execute_batch("PRAGMA foreign_keys = OFF;")?;
        let result = self.apply_remote_inner(changes);
        self.0.execute_batch("PRAGMA foreign_keys = ON;")?;
        result
    }

    fn apply_remote_inner(&self, changes: &[Change]) -> Result<usize> {
        let tx = self.0.unchecked_transaction()?;
        let mut applied = 0;
        for ch in changes {
            let Some(t) = table(&ch.table) else { continue };
            let Some(data) = ch.data.as_object() else {
                continue;
            };
            let cols: Vec<&str> = t
                .columns
                .iter()
                .copied()
                .filter(|c| data.contains_key(*c))
                .collect();
            if !cols.contains(&"id") {
                continue;
            }
            let placeholders: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
            let sql = if t.append_only {
                format!(
                    "INSERT OR IGNORE INTO {} ({}, dirty) VALUES ({}, 0)",
                    t.name,
                    cols.join(", "),
                    placeholders.join(", ")
                )
            } else {
                let sets: Vec<String> = cols
                    .iter()
                    .filter(|c| **c != "id")
                    .map(|c| format!("{c} = excluded.{c}"))
                    .collect();
                format!(
                    "INSERT INTO {name} ({cols}, dirty) VALUES ({vals}, 0)
                     ON CONFLICT(id) DO UPDATE SET {sets}, dirty = 0
                     WHERE excluded.{stamp} > {name}.{stamp}",
                    name = t.name,
                    cols = cols.join(", "),
                    vals = placeholders.join(", "),
                    sets = sets.join(", "),
                    stamp = t.stamp
                )
            };
            let values: Vec<SqlValue> = cols.iter().map(|c| to_sql(&data[*c])).collect();
            applied += tx.execute(&sql, rusqlite::params_from_iter(values))?;
        }
        tx.commit()?;
        Ok(applied)
    }

    /// En ny server har egna revisionsnummer och saknar kanske vår historik.
    pub fn select_sync_server(&self, key: &str) -> Result<()> {
        if self.meta("sync_server")?.as_deref() == Some(key) {
            return Ok(());
        }
        let tx = self.0.unchecked_transaction()?;
        for t in &TABLES {
            tx.execute(&format!("UPDATE {} SET dirty=1", t.name), [])?;
        }
        self.set_last_pulled_rev(0)?;
        self.set_meta("sync_server", key)?;
        tx.commit()
    }

    pub fn last_pulled_rev(&self) -> Result<i64> {
        Ok(self
            .meta("sync_rev")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0))
    }

    pub fn set_last_pulled_rev(&self, rev: i64) -> Result<()> {
        self.set_meta("sync_rev", &rev.to_string())
    }
}

/// Serverns lagring: en tabell med senaste versionen av varje rad.
pub struct ServerStore(Connection);

impl ServerStore {
    pub fn open(path: &std::path::Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let c = Connection::open(path)?;
        c.busy_timeout(std::time::Duration::from_secs(10))?;
        c.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(c)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(c: Connection) -> Result<Self> {
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS rows (
                tbl TEXT NOT NULL,
                id TEXT NOT NULL,
                updated_at INTEGER NOT NULL,
                data TEXT NOT NULL,
                rev INTEGER NOT NULL,
                PRIMARY KEY (tbl, id)
            );
            CREATE INDEX IF NOT EXISTS rows_by_rev ON rows(rev);",
        )?;
        Ok(ServerStore(c))
    }

    pub fn current_rev(&self) -> Result<i64> {
        self.0
            .query_row("SELECT COALESCE(MAX(rev), 0) FROM rows", [], |r| r.get(0))
    }

    pub fn push(&self, changes: &[Change]) -> Result<PushResult> {
        let tx = self.0.unchecked_transaction()?;
        let mut rev: i64 =
            tx.query_row("SELECT COALESCE(MAX(rev), 0) FROM rows", [], |r| r.get(0))?;
        let mut accepted = 0;
        for ch in changes {
            if !is_known_table(&ch.table) || !ch.data.is_object() || ch.id.is_empty() {
                continue;
            }
            let existing: Option<i64> = tx
                .query_row(
                    "SELECT updated_at FROM rows WHERE tbl = ?1 AND id = ?2",
                    params![ch.table, ch.id],
                    |r| r.get(0),
                )
                .ok();
            let wins = match existing {
                None => true,
                Some(_) if is_append_only(&ch.table) => false,
                Some(old) => ch.updated_at > old,
            };
            if !wins {
                continue;
            }
            rev += 1;
            tx.execute(
                "INSERT INTO rows (tbl, id, updated_at, data, rev) VALUES (?1,?2,?3,?4,?5)
                 ON CONFLICT(tbl, id) DO UPDATE SET updated_at=?3, data=?4, rev=?5",
                params![ch.table, ch.id, ch.updated_at, ch.data.to_string(), rev],
            )?;
            accepted += 1;
        }
        tx.commit()?;
        Ok(PushResult { accepted, rev })
    }

    pub fn changes_since(&self, since: i64, limit: usize) -> Result<ChangesPage> {
        let mut q = self.0.prepare(
            "SELECT tbl, id, updated_at, data, rev FROM rows WHERE rev > ?1 ORDER BY rev LIMIT ?2",
        )?;
        let mut changes: Vec<Change> = q
            .query_map(params![since, limit as i64 + 1], |r| {
                let data: String = r.get(3)?;
                Ok(Change {
                    table: r.get(0)?,
                    id: r.get(1)?,
                    updated_at: r.get(2)?,
                    data: serde_json::from_str(&data).unwrap_or(Value::Null),
                    rev: r.get(4)?,
                })
            })?
            .collect::<Result<_>>()?;
        let more = changes.len() > limit;
        changes.truncate(limit);
        Ok(ChangesPage {
            changes,
            rev: self.current_rev()?,
            more,
        })
    }
}

/// En hel sync-runda mot en server, med transporten utbytbar för tester.
pub trait Transport {
    fn push(&mut self, changes: &[Change]) -> anyhow::Result<PushResult>;
    fn changes(&mut self, since: i64) -> anyhow::Result<ChangesPage>;
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub pushed: usize,
    pub pulled: usize,
}

pub fn sync(store: &Store, transport: &mut dyn Transport) -> anyhow::Result<SyncReport> {
    let pending = store.pending_changes()?;
    let mut report = SyncReport::default();
    // Skicka i omgångar så att en lång dag inte blir en jättebegäran.
    for chunk in pending.chunks(500) {
        transport.push(chunk)?;
        store.mark_pushed(chunk)?;
        report.pushed += chunk.len();
    }
    let mut since = store.last_pulled_rev()?;
    loop {
        let page = transport.changes(since)?;
        report.pulled += store.apply_remote(&page.changes)?;
        if let Some(last) = page.changes.last() {
            since = last.rev;
            store.set_last_pulled_rev(since)?;
        }
        if !page.more || page.changes.is_empty() {
            break;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample;
    use sc_core::{Message, Role};

    struct Direct<'a>(&'a ServerStore);

    impl Transport for Direct<'_> {
        fn push(&mut self, changes: &[Change]) -> anyhow::Result<PushResult> {
            Ok(self.0.push(changes)?)
        }
        fn changes(&mut self, since: i64) -> anyhow::Result<ChangesPage> {
            Ok(self.0.changes_since(since, 2)?)
        }
    }

    #[test]
    fn two_computers_end_up_with_the_same_history() {
        let server = ServerStore::in_memory().unwrap();
        let a = Store::in_memory().unwrap();
        let b = Store::in_memory().unwrap();
        let (_, session) = sample(&a);
        for text in ["ett", "två", "tre"] {
            a.add_message(&Message::new(session.id, Role::User, "", text))
                .unwrap();
        }
        let report = sync(&a, &mut Direct(&server)).unwrap();
        assert_eq!(report.pushed, 5);
        assert!(a.pending_changes().unwrap().is_empty());

        sync(&b, &mut Direct(&server)).unwrap();
        assert_eq!(b.sessions().unwrap(), a.sessions().unwrap());
        assert_eq!(
            b.messages(session.id).unwrap(),
            a.messages(session.id).unwrap()
        );
        assert!(b.pending_changes().unwrap().is_empty());

        // B byter titel; A får ändringen.
        b.update_session(session.id, |s| s.title = "Från B".into())
            .unwrap();
        sync(&b, &mut Direct(&server)).unwrap();
        sync(&a, &mut Direct(&server)).unwrap();
        assert_eq!(a.session(session.id).unwrap().unwrap().title, "Från B");
    }

    #[test]
    fn newer_local_edit_wins_over_older_remote() {
        let server = ServerStore::in_memory().unwrap();
        let a = Store::in_memory().unwrap();
        let b = Store::in_memory().unwrap();
        let (_, session) = sample(&a);
        sync(&a, &mut Direct(&server)).unwrap();
        sync(&b, &mut Direct(&server)).unwrap();

        a.update_session(session.id, |s| s.title = "A".into())
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        b.update_session(session.id, |s| s.title = "B".into())
            .unwrap();
        // A skickar först, B sist; B är nyast och ska vinna överallt.
        sync(&a, &mut Direct(&server)).unwrap();
        sync(&b, &mut Direct(&server)).unwrap();
        sync(&a, &mut Direct(&server)).unwrap();
        assert_eq!(a.session(session.id).unwrap().unwrap().title, "B");
        assert_eq!(b.session(session.id).unwrap().unwrap().title, "B");
    }

    #[test]
    fn deletion_syncs() {
        let server = ServerStore::in_memory().unwrap();
        let a = Store::in_memory().unwrap();
        let b = Store::in_memory().unwrap();
        let (_, session) = sample(&a);
        sync(&a, &mut Direct(&server)).unwrap();
        sync(&b, &mut Direct(&server)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        a.delete_session(session.id).unwrap();
        sync(&a, &mut Direct(&server)).unwrap();
        sync(&b, &mut Direct(&server)).unwrap();
        assert!(b.session(session.id).unwrap().is_none());
    }

    #[test]
    fn server_rejects_unknown_tables_and_message_rewrites() {
        let server = ServerStore::in_memory().unwrap();
        let msg = |body: &str| Change {
            table: "messages".into(),
            id: "m1".into(),
            updated_at: 1,
            data: serde_json::json!({"id": "m1", "body": body}),
            rev: 0,
        };
        assert_eq!(server.push(&[msg("a")]).unwrap().accepted, 1);
        assert_eq!(server.push(&[msg("b")]).unwrap().accepted, 0);
        let evil = Change {
            table: "sqlite_master".into(),
            ..msg("x")
        };
        assert_eq!(server.push(&[evil]).unwrap().accepted, 0);
        let page = server.changes_since(0, 10).unwrap();
        assert_eq!(page.changes.len(), 1);
        assert_eq!(page.changes[0].data["body"], "a");
    }
}

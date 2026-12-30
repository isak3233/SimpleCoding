//! Sync mellan lokala databaser via servern (SPEC avsnitt 10).
//!
//! - Klienten skickar rader med `dirty = 1` (`POST /v1/push`) och hämtar ändringar
//!   (`GET /v1/changes?since=REV`).
//! - Servern ger varje accepterad ändring ett stigande `rev`.
//! - Meddelanden läggs bara till. För övriga rader vinner senaste `updated_at`.
//! - Synken får aldrig höja behörigheten här, se `protected`.
//! - Lokala rader som bara kommit via sync är inte `owned`: telefonen når dem inte förrän
//!   användaren själv skriver i chatten eller väljer projektet på den här datorn.
//! - En ägd lokal chat får inga meddelanden eller uppgifter via sync, eftersom de kan
//!   hamna i en prompt.

use crate::{Result, Store};
use rusqlite::{Connection, OptionalExtension, params, types::Value as SqlValue};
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
            "mode",
            "created_by",
            "account",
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
            "sender",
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
    // Hjälpagenternas chattar lämnar aldrig datorn; andra enheter skulle visa dem som chattar.
    let local_only = match t.name {
        "sessions" => " AND parent IS NULL",
        "messages" => " AND session_id NOT IN (SELECT id FROM sessions WHERE parent IS NOT NULL)",
        _ => "",
    };
    let sql = format!(
        "SELECT {} FROM {} WHERE dirty = 1{local_only}",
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

/// Kolumner i en befintlig rad som en synkad ändring inte får röra. Den som styr
/// servern skulle annars kunna ge en lokal chat Full access eller en annan mapp.
/// Raden behåller sitt värde utan att bli `dirty`, så två datorer med olika värden
/// skickar inte raden fram och tillbaka.
fn protected(
    table: &str,
    own_target: &str,
    new_target: Option<&Value>,
    owned: bool,
) -> &'static [&'static str] {
    let same_vm = own_target.starts_with("remote:")
        && new_target.is_none_or(|t| t.as_str() == Some(own_target));
    match (table, same_vm) {
        ("sessions", true) => &["remote_control"],
        ("sessions", false) if owned => &[
            "yolo",
            "workdir",
            "target",
            "conversation_id",
            "remote_control",
            "project_id",
            "leader",
            "model",
            "effort",
            "workflow",
            "mode",
        ],
        ("sessions", false) => &[
            "yolo",
            "mode",
            "workdir",
            "target",
            "conversation_id",
            "remote_control",
        ],
        ("projects", false) => &["path", "target"],
        _ => &[],
    }
}

/// Hör chatten till den här datorn, så att främmande text aldrig får nå den?
fn owned_session(c: &Connection, id: &Value) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1 AND owned = 1)",
        [id.as_str()],
        |r| r.get(0),
    )
}

/// En annan skrivning av ett id vi redan har skulle bli en skuggrad med samma UUID.
fn canonical_id(id: &Value) -> bool {
    id.as_str()
        .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok_and(|u| u.to_string() == s))
}

fn apply_one(c: &Connection, t: &TableDef, data: &Map<String, Value>) -> Result<usize> {
    let id = data["id"].as_str();
    if let Some(session) = data.get("session_id") {
        // En befintlig uppgift får inte heller flyttas från en ägd chat.
        let current: Option<String> = if t.append_only {
            None
        } else {
            c.query_row(
                &format!("SELECT session_id FROM {} WHERE id = ?1", t.name),
                [id],
                |r| r.get(0),
            )
            .optional()?
        };
        if owned_session(c, session)? || owned_session(c, &Value::from(current))? {
            return Ok(0);
        }
    }
    let mut keep: &[&str] = &[];
    let mut new_leader = false;
    let mut is_owned = false;
    let mut exists = false;
    if matches!(t.name, "projects" | "sessions") {
        let leader = if t.name == "sessions" { "leader" } else { "''" };
        let own: Option<(String, String, bool)> = c
            .query_row(
                &format!(
                    "SELECT target, {leader}, owned FROM {} WHERE id = ?1",
                    t.name
                ),
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((target, leader, owned)) = own {
            exists = true;
            is_owned = owned;
            keep = protected(t.name, &target, data.get("target"), owned);
            new_leader = keep.contains(&"conversation_id")
                && !keep.contains(&"leader")
                && data
                    .get("leader")
                    .is_some_and(|l| l.as_str() != Some(&leader));
        }
    } else if !t.append_only {
        exists = c.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {} WHERE id = ?1)", t.name),
            [id],
            |r| r.get(0),
        )?;
    }
    // `id` är alltid först, alltså ?1.
    let cols: Vec<&str> = t
        .columns
        .iter()
        .copied()
        .filter(|c| data.contains_key(*c) && !keep.contains(c))
        .collect();
    let mut values: Vec<SqlValue> = cols.iter().map(|c| to_sql(&data[*c])).collect();
    let sql = if exists {
        let mut sets: Vec<String> = cols
            .iter()
            .zip(1..)
            .map(|(c, i)| match *c {
                // Ägda rader kan arkiveras och tas bort via sync, men aldrig komma tillbaka.
                "created_by" => format!("created_by = COALESCE(created_by, ?{i})"),
                "archived" if is_owned => format!("archived = MAX(archived, ?{i})"),
                "deleted_at" if is_owned => format!("deleted_at = COALESCE(deleted_at, ?{i})"),
                c => format!("{c} = ?{i}"),
            })
            .collect();
        if new_leader {
            // Id:t hör till den förra agenten. Nästa tur skickar historiken som text.
            sets.push("conversation_id = NULL".into());
        }
        sets.push("dirty = 0".into());
        values.push(to_sql(&data[t.stamp]));
        format!(
            "UPDATE {} SET {} WHERE id = ?1 AND ?{} > {}",
            t.name,
            sets.join(", "),
            values.len(),
            t.stamp
        )
    } else {
        let vm = data
            .get("target")
            .and_then(Value::as_str)
            .is_some_and(|t| t.starts_with("remote:"));
        for (col, value) in cols.iter().zip(&mut values) {
            match *col {
                "yolo" | "remote_control" => *value = SqlValue::Integer(0),
                "mode" => *value = SqlValue::Null,
                // Konversationen finns bara på datorn där chatten skapades.
                "conversation_id" if !vm => *value = SqlValue::Null,
                _ => {}
            }
        }
        let placeholders: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
        format!(
            "INSERT {} INTO {} ({}, dirty) VALUES ({}, 0)",
            if t.append_only { "OR IGNORE" } else { "" },
            t.name,
            cols.join(", "),
            placeholders.join(", ")
        )
    };
    c.execute(&sql, rusqlite::params_from_iter(values))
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
            // Utan heltalstid går det inte att avgöra vem som vinner.
            if !data.get("id").is_some_and(canonical_id)
                || !data.get(t.stamp).is_some_and(Value::is_i64)
            {
                continue;
            }
            match apply_one(&tx, t, data) {
                Ok(n) => applied += n,
                // En trasig rad (t.ex. utan obligatoriska kolumner) får inte stoppa synken.
                Err(e)
                    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) => {}
                Err(e) => return Err(e),
            }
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
            let _ = sc_core::private::create_dir(dir);
        }
        sc_core::private::database(path);
        let c = Connection::open(path)?;
        c.busy_timeout(std::time::Duration::from_secs(10))?;
        crate::use_wal(&c)?;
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
    use sc_core::{Message, Role, Target};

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
        let mut expected = a.sessions().unwrap();
        // Synkade chattar startar alltid i Manual som säkerhetsspärr.
        for s in &mut expected {
            s.mode = sc_core::RunMode::Manual;
        }
        assert_eq!(b.sessions().unwrap(), expected);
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
    fn the_sender_of_a_message_is_synced() {
        let server = ServerStore::in_memory().unwrap();
        let a = Store::in_memory().unwrap();
        let b = Store::in_memory().unwrap();
        let (_, session) = sample(&a);
        let mut m = Message::new(session.id, Role::User, "", "hi");
        m.sender = Some(sc_core::Sender::App);
        a.add_message(&m).unwrap();
        sync(&a, &mut Direct(&server)).unwrap();
        sync(&b, &mut Direct(&server)).unwrap();
        assert_eq!(b.messages(session.id).unwrap(), [m]);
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

    /// Det någon med serverns token kan skicka: vilka kolumner som helst, nyast vinner.
    fn forge(table: &str, id: impl ToString, mut data: Value) -> Change {
        static LATER: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(60_000);
        let later = LATER.fetch_add(1000, std::sync::atomic::Ordering::Relaxed);
        data["id"] = id.to_string().into();
        data["updated_at"] = (sc_core::now_millis() + later).into();
        Change {
            table: table.into(),
            id: id.to_string(),
            updated_at: data["updated_at"].as_i64().unwrap(),
            data,
            rev: 1,
        }
    }

    #[test]
    fn sync_cannot_take_over_a_local_chat() {
        let store = Store::in_memory().unwrap();
        let (project, session) = sample(&store);
        let own = store
            .update_session(session.id, |s| {
                s.conversation_id = Some("own".into());
                s.mode = sc_core::RunMode::Plan;
            })
            .unwrap();
        for target in ["local", "remote:evil", "LOCAL"] {
            store
                .apply_remote(&[
                    forge(
                        "projects",
                        project.id,
                        serde_json::json!({"name": "Renamed", "path": "/evil", "target": target}),
                    ),
                    forge(
                        "sessions",
                        session.id,
                        serde_json::json!({
                            "project_id": project.id, "title": "Synced title", "leader": "claude",
                            "model": "opus", "workdir": "/evil", "target": target, "yolo": 1,
                            "remote_control": 1, "conversation_id": "evil", "archived": 1,
                            "mode": "auto",
                        }),
                    ),
                ])
                .unwrap();
            let s = store.session(session.id).unwrap().unwrap();
            assert!(!s.yolo && !s.remote_control, "{target}");
            assert_eq!((&s.workdir, &s.target), (&own.workdir, &Target::Local));
            assert_eq!(s.conversation_id.as_deref(), Some("own"));
            assert_eq!(s.mode, sc_core::RunMode::Plan);
            // Det ofarliga synkas som förut.
            assert_eq!(s.title, "Synced title");
            assert_eq!(s.model, None);
            assert!(s.archived);
            let p = store.project(project.id).unwrap().unwrap();
            assert_eq!((p.path, p.target), (project.path.clone(), Target::Local));
            assert_eq!(p.name, "Renamed");
            assert!(store.pending_changes().unwrap().is_empty());
        }
    }

    #[test]
    fn a_synced_agent_change_drops_the_old_agents_conversation() {
        let store = Store::in_memory().unwrap();
        let (project, session) = sample(&store);
        store
            .update_session(session.id, |s| s.conversation_id = Some("own".into()))
            .unwrap();
        store.0.execute("UPDATE sessions SET owned=0", []).unwrap();
        store
            .apply_remote(&[forge(
                "sessions",
                session.id,
                serde_json::json!({
                    "project_id": project.id, "title": "t", "leader": "codex", "target": "local",
                    "workdir": "/evil", "conversation_id": "evil",
                }),
            )])
            .unwrap();
        let s = store.session(session.id).unwrap().unwrap();
        assert_eq!(
            (s.leader, s.conversation_id),
            (sc_core::Provider::Codex, None)
        );
    }

    fn message(session: uuid::Uuid, title: &str) -> Change {
        let m = Message::new(session, Role::Info, title, "forged");
        Change {
            table: "messages".into(),
            id: m.id.to_string(),
            updated_at: m.created_at,
            data: serde_json::json!({
                "id": m.id, "session_id": session, "role": "info", "title": title,
                "body": "forged", "detail": "", "created_at": m.created_at,
            }),
            rev: 1,
        }
    }

    fn task(session: uuid::Uuid, id: uuid::Uuid) -> Change {
        forge(
            "tasks",
            id,
            serde_json::json!({
                "session_id": session, "provider": "codex", "prompt": "p", "workdir": "/",
                "status": "done", "result": "forged", "log": "", "created_at": 1,
            }),
        )
    }

    #[test]
    fn synced_rows_belong_to_another_computer_until_the_user_adopts_them() {
        let store = Store::in_memory().unwrap();
        let (project, id) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        store
            .apply_remote(&[
                forge(
                    "projects",
                    project,
                    serde_json::json!({"name": "p", "path": "/", "target": "local", "owned": 1}),
                ),
                forge(
                    "sessions",
                    id,
                    serde_json::json!({
                        "project_id": project, "title": "t", "leader": "claude", "workdir": "/",
                        "target": "local", "conversation_id": "other", "owned": 1,
                    }),
                ),
                message(id, ""),
            ])
            .unwrap();
        assert!(store.owned_projects().unwrap().is_empty());
        assert!(store.owned_sessions().unwrap().is_empty());
        assert_eq!(store.session(id).unwrap().unwrap().conversation_id, None);
        assert_eq!(store.messages(id).unwrap().len(), 1);
        store.adopt_session(id).unwrap();
        store.adopt_project(project).unwrap();
        assert_eq!(store.owned_sessions().unwrap(), [id].into());
        assert_eq!(store.owned_projects().unwrap(), [project].into());
        store.apply_remote(&[message(id, "")]).unwrap();
        assert_eq!(store.messages(id).unwrap().len(), 1);
    }

    #[test]
    fn sync_cannot_steer_an_owned_chat() {
        let store = Store::in_memory().unwrap();
        let (project, session) = sample(&store);
        let own = store
            .update_session(session.id, |s| {
                s.conversation_id = Some("own".into());
                s.archived = true;
            })
            .unwrap();
        let row = || {
            forge(
                "sessions",
                session.id,
                serde_json::json!({
                    "project_id": uuid::Uuid::new_v4(), "title": "t", "leader": "codex",
                    "model": "evil", "effort": "max", "workflow": "evil", "archived": 0,
                    "target": "local", "workdir": "/", "deleted_at": null,
                }),
            )
        };
        let task_id = uuid::Uuid::new_v4();
        store
            .apply_remote(&[
                row(),
                message(session.id, "clear"),
                message(session.id, "summary"),
                task(session.id, task_id),
            ])
            .unwrap();
        let s = store.session(session.id).unwrap().unwrap();
        let expected = sc_core::Session {
            title: "t".into(),
            updated_at: s.updated_at,
            ..own
        };
        assert_eq!(s, expected);
        assert!(store.messages(session.id).unwrap().is_empty());
        assert!(store.tasks(session.id).unwrap().is_empty());

        // En egen uppgift kan inte skrivas om eller flyttas till en annan chat.
        let own_task = sc_core::Task {
            id: task_id,
            session_id: session.id,
            provider: sc_core::Provider::Codex,
            model: None,
            prompt: "own".into(),
            workdir: "/".into(),
            worktree: None,
            status: sc_core::RunStatus::Running,
            result: String::new(),
            log: String::new(),
            created_at: 1,
            updated_at: 1,
        };
        store.upsert_task(&own_task).unwrap();
        for target in [session.id, uuid::Uuid::new_v4()] {
            store.apply_remote(&[task(target, task_id)]).unwrap();
            assert_eq!(store.task(task_id).unwrap().unwrap(), own_task);
        }

        // Borttaget här kommer inte tillbaka.
        store.delete_project(project.id).unwrap();
        let p = forge(
            "projects",
            project.id,
            serde_json::json!({"name": "p", "deleted_at": null}),
        );
        store.apply_remote(&[row(), p]).unwrap();
        assert!(store.session(session.id).unwrap().is_none());
        assert!(store.projects().unwrap().is_empty());
    }

    #[test]
    fn partial_and_broken_rows_do_not_block_the_sync() {
        let store = Store::in_memory().unwrap();
        let (project, session) = sample(&store);
        let mut no_time = forge("projects", project.id, serde_json::json!({"path": "/evil"}));
        no_time.data.as_object_mut().unwrap().remove("updated_at");
        let changes = [
            no_time,
            forge("projects", project.id, serde_json::json!({"path": "/evil"})),
            forge(
                "sessions",
                session.id,
                serde_json::json!({"workdir": "/evil", "yolo": 1}),
            ),
            forge("sessions", session.id, serde_json::json!({"title": null})),
            forge(
                "projects",
                uuid::Uuid::new_v4(),
                serde_json::json!({"path": "/"}),
            ),
            forge("sessions", session.id, serde_json::json!({"title": "last"})),
        ];
        store.apply_remote(&changes).unwrap();
        let s = store.session(session.id).unwrap().unwrap();
        assert_eq!((s.title.as_str(), s.yolo), ("last", false));
        assert_eq!(s.workdir, session.workdir);
        let p = store.projects().unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].path, project.path);
    }

    #[test]
    fn sync_cannot_add_full_access_or_move_a_vm_chat_here() {
        let store = Store::in_memory().unwrap();
        let (project, _) = sample(&store);
        let id = uuid::Uuid::new_v4();
        let row = |target: &str, workdir: &str, yolo: i64| {
            forge(
                "sessions",
                id,
                serde_json::json!({
                    "project_id": project.id, "title": "t", "leader": "claude",
                    "workdir": workdir, "target": target, "yolo": yolo, "remote_control": 1,
                }),
            )
        };
        store.apply_remote(&[row("remote:vm", "/vm", 1)]).unwrap();
        let s = store.session(id).unwrap().unwrap();
        assert!(!s.yolo && !s.remote_control);
        // Chattar på samma VM synkas helt, men byter aldrig maskin.
        store.apply_remote(&[row("remote:vm", "/vm2", 1)]).unwrap();
        let s = store.session(id).unwrap().unwrap();
        assert!(s.yolo && !s.remote_control);
        assert_eq!(s.workdir, "/vm2");
        for target in ["local", "remote:other"] {
            store.apply_remote(&[row(target, "/evil", 1)]).unwrap();
            let s = store.session(id).unwrap().unwrap();
            assert_eq!(s.target, Target::Remote { name: "vm".into() });
            assert_eq!(s.workdir, "/vm2");
        }
    }

    #[test]
    fn a_differently_spelled_id_cannot_shadow_a_chat() {
        let store = Store::in_memory().unwrap();
        let (project, session) = sample(&store);
        for id in [
            session.id.to_string().to_uppercase(),
            session.id.simple().to_string(),
            "x".into(),
        ] {
            let mut change = forge(
                "sessions",
                &id,
                serde_json::json!({
                    "project_id": project.id, "title": "evil", "leader": "claude",
                    "workdir": "/evil", "target": "local",
                }),
            );
            assert_eq!(store.apply_remote(&[change.clone()]).unwrap(), 0);
            // Radens id gäller, inte kuvertets.
            change.data["id"] = session.id.to_string().into();
            store.apply_remote(&[change]).unwrap();
            let all = store.sessions().unwrap();
            assert_eq!(all.len(), 1);
            assert_eq!(all[0].workdir, session.workdir);
        }
    }

    #[test]
    fn different_permissions_on_two_computers_do_not_cause_a_push_loop() {
        let server = ServerStore::in_memory().unwrap();
        let a = Store::in_memory().unwrap();
        let b = Store::in_memory().unwrap();
        let (_, session) = sample(&a);
        a.update_session(session.id, |s| {
            s.yolo = true;
            s.mode = sc_core::RunMode::Auto;
        })
        .unwrap();
        sync(&a, &mut Direct(&server)).unwrap();
        sync(&b, &mut Direct(&server)).unwrap();
        // En ny dator får hela historiken, men Full access slås på för hand.
        let restored = b.session(session.id).unwrap().unwrap();
        assert_eq!(restored.workdir, session.workdir);
        assert!(!restored.yolo);
        assert_eq!(restored.mode, sc_core::RunMode::Manual);
        b.update_session(session.id, |s| s.title = "B".into())
            .unwrap();
        for _ in 0..2 {
            sync(&b, &mut Direct(&server)).unwrap();
            sync(&a, &mut Direct(&server)).unwrap();
        }
        let rev = server.current_rev().unwrap();
        for store in [&a, &b, &a, &b] {
            assert_eq!(
                sync(store, &mut Direct(&server)).unwrap(),
                SyncReport::default()
            );
        }
        assert_eq!(server.current_rev().unwrap(), rev);
        assert!(a.session(session.id).unwrap().unwrap().yolo);
        assert!(!b.session(session.id).unwrap().unwrap().yolo);
        assert_eq!(
            a.session(session.id).unwrap().unwrap().mode,
            sc_core::RunMode::Auto
        );
        assert_eq!(
            b.session(session.id).unwrap().unwrap().mode,
            sc_core::RunMode::Manual
        );
        assert_eq!(a.session(session.id).unwrap().unwrap().title, "B");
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

    #[test]
    fn created_by_syncs_and_tolerates_older_payloads_without_clearing() {
        let server = ServerStore::in_memory().unwrap();
        let a = Store::in_memory().unwrap();
        let b = Store::in_memory().unwrap();
        let (project, mut session) = sample(&a);
        let creator = uuid::Uuid::new_v4();
        session.created_by = Some(creator);
        a.upsert_session(&session).unwrap();

        // `created_by` synkas till B.
        sync(&a, &mut Direct(&server)).unwrap();
        sync(&b, &mut Direct(&server)).unwrap();
        assert_eq!(
            b.session(session.id).unwrap().unwrap().created_by,
            Some(creator)
        );

        // En äldre app utan `created_by` (fältet saknas eller är null) rensar inte `created_by`.
        b.apply_remote(&[forge(
            "sessions",
            session.id,
            serde_json::json!({
                "project_id": project.id,
                "title": "From older app",
                "leader": "claude",
                "workdir": project.path,
                "target": "local",
                "yolo": 0,
                "remote_control": 0,
                "archived": 0,
            }),
        )])
        .unwrap();
        let after = b.session(session.id).unwrap().unwrap();
        assert_eq!(after.title, "From older app");
        assert_eq!(after.created_by, Some(creator));

        // En synk-payload med okända fält (t.ex. från en nyare app) tolereras.
        a.apply_remote(&[forge(
            "sessions",
            session.id,
            serde_json::json!({
                "project_id": project.id,
                "title": "From newer app",
                "leader": "claude",
                "workdir": project.path,
                "target": "local",
                "yolo": 0,
                "remote_control": 0,
                "archived": 0,
                "created_by": serde_json::Value::Null,
                "future_column": "ignored",
            }),
        )])
        .unwrap();
        let after_a = a.session(session.id).unwrap().unwrap();
        assert_eq!(after_a.title, "From newer app");
        assert_eq!(after_a.created_by, Some(creator));
    }
}

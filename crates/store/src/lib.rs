//! Lokal SQLite-lagring. Alla id:n är UUID och varje rad har `updated_at` (ms) och
//! `dirty` (ändrad sedan senaste sync). Radering markeras med `deleted_at`.

pub mod sync;

use sc_core::approval::EXIT_PLAN_MODE;

use rusqlite::{Connection, OptionalExtension, Row, params};
use sc_core::{Message, Project, Provider, Role, RunMode, RunStatus, Session, Target, Task};
use std::path::Path;
use uuid::Uuid;

pub use rusqlite::Error;
pub type Result<T> = rusqlite::Result<T>;

const SCHEMA_VERSION: i64 = 3;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    target TEXT NOT NULL DEFAULT 'local',
    updated_at INTEGER NOT NULL,
    deleted_at INTEGER,
    dirty INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id),
    title TEXT NOT NULL,
    leader TEXT NOT NULL,
    model TEXT,
    workdir TEXT NOT NULL,
    target TEXT NOT NULL DEFAULT 'local',
    yolo INTEGER NOT NULL DEFAULT 0,
    remote_control INTEGER NOT NULL DEFAULT 0,
    conversation_id TEXT,
    status TEXT NOT NULL DEFAULT 'idle',
    updated_at INTEGER NOT NULL,
    deleted_at INTEGER,
    dirty INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS messages (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id),
    role TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    dirty INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS messages_by_session ON messages(session_id, created_at);
CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id),
    provider TEXT NOT NULL,
    model TEXT,
    prompt TEXT NOT NULL,
    workdir TEXT NOT NULL,
    worktree TEXT,
    status TEXT NOT NULL,
    result TEXT NOT NULL DEFAULT '',
    log TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    dirty INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS tasks_by_session ON tasks(session_id, created_at);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS clear_context_on_leader_change
AFTER UPDATE OF leader ON sessions WHEN OLD.leader <> NEW.leader
BEGIN
    DELETE FROM meta WHERE key = 'ctx:' || NEW.id;
END;
CREATE TABLE IF NOT EXISTS usage (
    session_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL DEFAULT '',
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    cost_usd REAL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS usage_by_time ON usage(created_at);
CREATE TABLE IF NOT EXISTS task_requests (
    task_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    spec TEXT NOT NULL,
    trusted INTEGER NOT NULL,
    timeout INTEGER NOT NULL,
    state TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS wakeups (
    session_id TEXT PRIMARY KEY,
    wake_at INTEGER NOT NULL,
    note TEXT NOT NULL,
    source TEXT NOT NULL DEFAULT 'agent',
    state TEXT NOT NULL DEFAULT 'pending',
    claimed_by TEXT,
    claimed_at INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0,
    retry_after INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS task_reports (
    task_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    retry_after INTEGER NOT NULL DEFAULT 0,
    status TEXT,
    result TEXT
);
CREATE INDEX IF NOT EXISTS task_reports_by_session ON task_reports(session_id);
CREATE TRIGGER IF NOT EXISTS clear_task_report_on_task_delete
AFTER DELETE ON tasks
BEGIN
    DELETE FROM task_reports WHERE task_id = OLD.id;
END;
";

/// Kolumner som lagts till efter version 2: (tabell, kolumn, definition).
/// `owned` synkas aldrig: raden skapades eller togs över på den här datorn, se `sync`.
const ADDED_COLUMNS: [(&str, &str, &str); 13] = [
    ("projects", "owned", "INTEGER NOT NULL DEFAULT 0"),
    ("sessions", "owned", "INTEGER NOT NULL DEFAULT 0"),
    ("sessions", "archived", "INTEGER NOT NULL DEFAULT 0"),
    ("sessions", "effort", "TEXT"),
    ("sessions", "workflow", "TEXT"),
    ("sessions", "mode", "TEXT"),
    ("sessions", "parent", "TEXT"),
    ("sessions", "created_by", "TEXT"),
    (
        "sessions",
        "continue_on_reset",
        "INTEGER NOT NULL DEFAULT 0",
    ),
    ("sessions", "account", "TEXT"),
    ("task_reports", "status", "TEXT"),
    ("task_reports", "result", "TEXT"),
    ("messages", "sender", "TEXT"),
];

/// Tokens per leverantör och modell under en period.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageTotal {
    pub provider: Provider,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub turns: u64,
}

pub struct Store(pub(crate) Connection);

/// Byter till WAL. Öppnar flera en ny databas samtidigt svarar SQLite "locked" direkt,
/// utan att vänta enligt `busy_timeout`, så här väntar vi själva.
pub(crate) fn use_wal(c: &Connection) -> Result<()> {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match c.pragma_update(None, "journal_mode", "WAL") {
            Err(e)
                if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                    && std::time::Instant::now() < until =>
            {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            done => return done,
        }
    }
}

/// En beställd hjälpagent. `spec.session_id` är ledarens chat.
#[derive(Debug, Clone)]
pub struct TaskRequest {
    pub task_id: Uuid,
    pub spec: sc_core::protocol::RunSpec,
    pub trusted: bool,
    pub timeout: std::time::Duration,
}

/// En schemalagd väckning för en chat (`resume_later` eller kvotsäkerhetsnätet). Synkas aldrig.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wakeup {
    pub session_id: Uuid,
    /// Unix-sekunder då chatten ska väckas.
    pub wake_at: i64,
    /// Överlämning: vad agenten ska göra när chatten fortsätter.
    pub note: String,
    /// `"agent"` eller `"quota"`.
    pub source: String,
    /// `"pending"` eller `"claimed"`.
    pub state: String,
    pub claimed_by: Option<String>,
    pub claimed_at: Option<i64>,
    pub attempts: u32,
    /// Unix-sekunder: vänta minst tills detta efter ett misslyckat startförsök.
    pub retry_after: i64,
    pub created_at: i64,
}

/// Väntande kvotsäkerhetsnät som görs om vid start om tjänsten stängs innan kvotläsningen är klar.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PendingQuotaSafety {
    pub provider: Provider,
    pub auto_resume: bool,
    #[serde(default)]
    pub turn_limits: Vec<sc_core::LimitWindow>,
    /// Modellen turen körde på, så att bara dess kvotfönster räknas.
    #[serde(default)]
    pub model: Option<String>,
    /// Antal nya avläsningar som beställts för att ingen återställningstid var känd.
    #[serde(default)]
    pub attempts: u32,
    /// Unix-sekunder då nästa avläsning får göras.
    #[serde(default)]
    pub next_at: i64,
}

/// Chatten står stoppad på slut kvot och inget har skickats sedan dess.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct QuotaStop {
    pub provider: Provider,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reset_at: Option<i64>,
}

/// Lagd med `resume_later`, även om säkerhetsnätet sedan har flyttat den.
fn is_agents(w: &Wakeup) -> bool {
    w.source == "agent" || w.note.contains(sc_core::wakeup::AGENT_NOTE_HEADER)
}

const WAKEUP_COLS: &str = "session_id, wake_at, note, source, state, claimed_by, claimed_at, \
     attempts, retry_after, created_at";

fn wakeup_row(row: &Row) -> Result<Wakeup> {
    Ok(Wakeup {
        session_id: uuid_col(row, 0)?,
        wake_at: row.get(1)?,
        note: row.get(2)?,
        source: row.get(3)?,
        state: row.get(4)?,
        claimed_by: row.get(5)?,
        claimed_at: row.get(6)?,
        attempts: row.get::<_, i64>(7)?.max(0) as u32,
        retry_after: row.get(8)?,
        created_at: row.get(9)?,
    })
}

fn uuid_col(row: &Row, i: usize) -> Result<Uuid> {
    let s: String = row.get(i)?;
    Uuid::parse_str(&s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn provider_col(row: &Row, i: usize) -> Result<Provider> {
    let s: String = row.get(i)?;
    Ok(Provider::from_id(&s).unwrap_or(Provider::Claude))
}

const SESSION_COLS: &str = "id, project_id, title, leader, model, workdir, target, yolo, \
     remote_control, conversation_id, status, updated_at, archived, effort, workflow, mode, parent, \
     continue_on_reset, created_by, account";

fn session_row(row: &Row) -> Result<Session> {
    Ok(Session {
        id: uuid_col(row, 0)?,
        project_id: uuid_col(row, 1)?,
        title: row.get(2)?,
        leader: provider_col(row, 3)?,
        model: row.get(4)?,
        workdir: row.get(5)?,
        target: Target::from_key(&row.get::<_, String>(6)?),
        yolo: row.get(7)?,
        remote_control: row.get(8)?,
        conversation_id: row.get(9)?,
        status: RunStatus::from_id(&row.get::<_, String>(10)?),
        updated_at: row.get(11)?,
        archived: row.get(12)?,
        effort: row.get(13)?,
        workflow: row.get(14)?,
        mode: row
            .get::<_, Option<String>>(15)?
            .map(|m| RunMode::from_id(&m))
            .unwrap_or_default(),
        parent: row
            .get::<_, Option<String>>(16)?
            .and_then(|s| Uuid::parse_str(&s).ok()),
        continue_on_reset: row.get(17)?,
        created_by: row
            .get::<_, Option<String>>(18)?
            .map(|_| uuid_col(row, 18))
            .transpose()?,
        account: row.get(19)?,
    })
}

const PROJECT_COLS: &str = "id, name, path, target, updated_at";

fn project_row(row: &Row) -> Result<Project> {
    Ok(Project {
        id: uuid_col(row, 0)?,
        name: row.get(1)?,
        path: row.get(2)?,
        target: Target::from_key(&row.get::<_, String>(3)?),
        updated_at: row.get(4)?,
    })
}

const MESSAGE_COLS: &str = "id, session_id, role, title, body, detail, created_at, sender";

fn message_row(row: &Row) -> Result<Message> {
    Ok(Message {
        id: uuid_col(row, 0)?,
        session_id: uuid_col(row, 1)?,
        role: Role::from_id(&row.get::<_, String>(2)?),
        title: row.get(3)?,
        body: row.get(4)?,
        detail: row.get(5)?,
        created_at: row.get(6)?,
        sender: sc_core::Sender::from_column(row.get(7)?),
    })
}

const TASK_COLS: &str = "id, session_id, provider, model, prompt, workdir, worktree, status, \
     result, log, created_at, updated_at";

fn task_row(row: &Row) -> Result<Task> {
    Ok(Task {
        id: uuid_col(row, 0)?,
        session_id: uuid_col(row, 1)?,
        provider: provider_col(row, 2)?,
        model: row.get(3)?,
        prompt: row.get(4)?,
        workdir: row.get(5)?,
        worktree: row.get(6)?,
        status: RunStatus::from_id(&row.get::<_, String>(7)?),
        result: row.get(8)?,
        log: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

/// Den verkliga sökvägen, så att en omdirigerad länk inte ärver förtroendet.
fn trust_key(path: &str) -> String {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
    format!("trusted:{}", real.display())
}

fn default_model_key(target: &Target, provider: Provider) -> String {
    format!("default-model:{}:{}", provider.id(), target.key())
}

/// Strikt stigande tid i ms även om klockan står still mellan två anrop.
fn stamp(previous: i64) -> i64 {
    sc_core::now_millis().max(previous + 1)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            let _ = sc_core::private::create_dir(dir);
        }
        sc_core::private::database(path);
        let c = Connection::open(path)?;
        c.busy_timeout(std::time::Duration::from_secs(10))?;
        use_wal(&c)?;
        Self::init(c)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(c: Connection) -> Result<Self> {
        c.execute_batch("PRAGMA foreign_keys = ON;")?;
        let version: i64 = c.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version < 2 {
            // Flera trådar kan öppna en ny databas samtidigt: bara en får tömma och skapa den,
            // annars kastar den andra bort det som den första redan har skrivit.
            let tx =
                rusqlite::Transaction::new_unchecked(&c, rusqlite::TransactionBehavior::Immediate)?;
            let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
            if version < 2 {
                // Version 1 (skelettet) skrev aldrig riktig data; börja om.
                tx.execute_batch("DROP TABLE IF EXISTS messages; DROP TABLE IF EXISTS sessions;")?;
            }
            Self::migrate(&tx)?;
            tx.commit()?;
        } else {
            Self::migrate(&c)?;
        }
        let store = Store(c);
        store.own_existing_rows()?;
        Ok(store)
    }

    fn migrate(c: &Connection) -> Result<()> {
        c.execute_batch(SCHEMA)?;
        for (table, column, def) in ADDED_COLUMNS {
            let exists = c
                .prepare(&format!("SELECT {column} FROM {table} LIMIT 0"))
                .is_ok();
            if !exists {
                c.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {def}"))?;
            }
        }
        c.pragma_update(None, "user_version", SCHEMA_VERSION)
    }

    /// Engång per databas: allt lokalt som fanns före `owned` räknas som datorns eget.
    /// En markör i `meta` i stället för versionen, som en äldre app kan skriva tillbaka.
    fn own_existing_rows(&self) -> Result<()> {
        const DONE: &str = "owned_rows";
        if self.meta(DONE)?.is_some() {
            return Ok(());
        }
        let tx = rusqlite::Transaction::new_unchecked(
            &self.0,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        // En annan process kan ha hunnit före medan vi väntade på låset.
        if self.meta(DONE)?.is_none() {
            for table in ["projects", "sessions"] {
                let sql =
                    format!("UPDATE {table} SET owned=1 WHERE substr(target,1,7) <> 'remote:'");
                tx.execute(&sql, [])?;
            }
            self.set_meta(DONE, "1")?;
        }
        tx.commit()
    }

    // ---- Ägda rader ----

    /// Användaren skriver själv i chatten på den här datorn.
    pub fn adopt_session(&self, id: Uuid) -> Result<()> {
        self.adopt("sessions", id)
    }

    /// Användaren väljer själv projektet för en ny chat på den här datorn.
    pub fn adopt_project(&self, id: Uuid) -> Result<()> {
        self.adopt("projects", id)
    }

    fn adopt(&self, table: &str, id: Uuid) -> Result<()> {
        let sql = format!(
            "UPDATE {table} SET owned=1 WHERE id=?1 AND owned=0 AND substr(target,1,7) <> 'remote:'"
        );
        self.0.execute(&sql, [id.to_string()])?;
        Ok(())
    }

    /// Lokala projekt och chattar som telefonen får använda. Rader som bara kommit via sync
    /// är inte med, för dem kan den som styr servern ha hittat på.
    pub fn owned_projects(&self) -> Result<std::collections::HashSet<Uuid>> {
        self.owned("projects")
    }

    pub fn owned_sessions(&self) -> Result<std::collections::HashSet<Uuid>> {
        self.owned("sessions")
    }

    fn owned(&self, table: &str) -> Result<std::collections::HashSet<Uuid>> {
        let mut q = self.0.prepare(&format!(
            "SELECT id FROM {table} WHERE owned=1 AND deleted_at IS NULL"
        ))?;
        q.query_map([], |r| uuid_col(r, 0))?.collect()
    }

    // ---- Projekt ----

    pub fn upsert_project(&self, p: &Project) -> Result<()> {
        self.0.execute(
            "INSERT INTO projects (id, name, path, target, updated_at, dirty, owned)
             VALUES (?1,?2,?3,?4,?5,1,substr(?4,1,7) <> 'remote:')
             ON CONFLICT(id) DO UPDATE SET name=?2, path=?3, target=?4, updated_at=?5,
                 deleted_at=NULL, dirty=1",
            params![
                p.id.to_string(),
                p.name,
                p.path,
                p.target.key(),
                p.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut q = self.0.prepare(&format!(
            "SELECT {PROJECT_COLS} FROM projects WHERE deleted_at IS NULL ORDER BY name COLLATE NOCASE"
        ))?;
        q.query_map([], project_row)?.collect()
    }

    pub fn project(&self, id: Uuid) -> Result<Option<Project>> {
        self.0
            .query_row(
                &format!("SELECT {PROJECT_COLS} FROM projects WHERE id = ?1"),
                [id.to_string()],
                project_row,
            )
            .optional()
    }

    /// Markerar projektet och dess chattar som raderade.
    pub fn delete_project(&self, id: Uuid) -> Result<()> {
        let now = sc_core::now_millis();
        self.0.execute(
            "UPDATE projects SET deleted_at=?2, updated_at=?2, dirty=1 WHERE id=?1",
            params![id.to_string(), now],
        )?;
        self.0.execute(
            "DELETE FROM wakeups WHERE session_id IN (SELECT id FROM sessions WHERE project_id=?1)",
            [id.to_string()],
        )?;
        self.0.execute(
            "DELETE FROM task_reports WHERE session_id IN (SELECT id FROM sessions WHERE project_id=?1)",
            [id.to_string()],
        )?;
        self.0.execute(
            "UPDATE sessions SET deleted_at=?2, updated_at=?2, dirty=1 WHERE project_id=?1",
            params![id.to_string(), now],
        )?;
        Ok(())
    }

    // ---- Sessioner ----

    pub fn upsert_session(&self, s: &Session) -> Result<()> {
        self.write_session(s, true)
    }

    /// En import får inte skriva över en synkad rad, inte ens en raderad.
    pub fn insert_session_if_missing(&self, s: &Session) -> Result<()> {
        self.write_session(s, false)
    }

    fn write_session(&self, s: &Session, overwrite: bool) -> Result<()> {
        self.0.execute(
            "INSERT INTO sessions (id, project_id, title, leader, model, workdir, target, yolo,
                 remote_control, conversation_id, status, updated_at, archived, effort, workflow,
                 mode, dirty, owned, parent, continue_on_reset, created_by, account)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?17,1,
                 substr(?7,1,7) <> 'remote:', ?18, ?19, ?20, ?21)
             ON CONFLICT(id) DO UPDATE SET project_id=?2, title=?3, leader=?4, model=?5,
                 workdir=?6, target=?7, yolo=?8, remote_control=?9, conversation_id=?10,
                 status=?11, updated_at=?12, archived=?13, effort=?14, workflow=?15, mode=?17,
                 created_by=COALESCE(sessions.created_by, ?20), continue_on_reset=?19, account=?21, deleted_at=NULL, dirty=1 WHERE ?16",
            params![
                s.id.to_string(),
                s.project_id.to_string(),
                s.title,
                s.leader.id(),
                s.model,
                s.workdir,
                s.target.key(),
                s.yolo,
                s.remote_control,
                s.conversation_id,
                s.status.id(),
                s.updated_at,
                s.archived,
                s.effort,
                s.workflow,
                overwrite,
                s.mode.id(),
                s.parent.map(|p| p.to_string()),
                s.continue_on_reset,
                s.created_by.map(|id| id.to_string()),
                s.account,
            ],
        )?;
        Ok(())
    }

    /// Ändrar sessionen och sätter ny `updated_at`. Returnerar den sparade sessionen.
    pub fn update_session(&self, id: Uuid, change: impl FnOnce(&mut Session)) -> Result<Session> {
        let mut s = self
            .session(id)?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        change(&mut s);
        s.updated_at = stamp(s.updated_at);
        self.upsert_session(&s)?;
        Ok(s)
    }

    /// Senast ändrade först. Hjälpagenternas chattar är inte med.
    pub fn sessions(&self) -> Result<Vec<Session>> {
        let mut q = self.0.prepare(&format!(
            "SELECT {SESSION_COLS} FROM sessions WHERE deleted_at IS NULL AND parent IS NULL
             ORDER BY updated_at DESC"
        ))?;
        q.query_map([], session_row)?.collect()
    }

    /// Alla hjälpagenters chattar.
    pub fn helper_sessions(&self) -> Result<Vec<Session>> {
        let mut q = self.0.prepare(&format!(
            "SELECT {SESSION_COLS} FROM sessions WHERE deleted_at IS NULL AND parent IS NOT NULL"
        ))?;
        q.query_map([], session_row)?.collect()
    }

    pub fn session(&self, id: Uuid) -> Result<Option<Session>> {
        self.0
            .query_row(
                &format!(
                    "SELECT {SESSION_COLS} FROM sessions WHERE id = ?1 AND deleted_at IS NULL"
                ),
                [id.to_string()],
                session_row,
            )
            .optional()
    }

    /// Only touch fields owned by the daemon. A concurrent sync may have archived
    /// or deleted the session since the replay began.
    pub fn remote_done(
        &self,
        id: Uuid,
        status: RunStatus,
        conversation: Option<&str>,
    ) -> Result<()> {
        self.0.execute(
            "UPDATE sessions SET status=?2, conversation_id=COALESCE(?3,conversation_id),
            updated_at=MAX(updated_at+1,?4),dirty=1
            WHERE id=?1 AND deleted_at IS NULL AND archived=0",
            params![
                id.to_string(),
                status.id(),
                conversation,
                sc_core::now_millis()
            ],
        )?;
        Ok(())
    }

    pub fn session_deleted(&self, id: Uuid) -> Result<bool> {
        self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND deleted_at IS NOT NULL)",
            [id.to_string()],
            |row| row.get(0),
        )
    }

    pub fn delete_session(&self, id: Uuid) -> Result<()> {
        self.0.execute(
            "DELETE FROM wakeups WHERE session_id=?1 OR session_id IN (SELECT id FROM sessions WHERE parent=?1)",
            [id.to_string()],
        )?;
        self.0.execute(
            "DELETE FROM task_reports WHERE session_id=?1 OR task_id=?1 OR session_id IN (SELECT id FROM sessions WHERE parent=?1)",
            [id.to_string()],
        )?;
        self.clear_quota_state(id)?;
        self.0.execute(
            "DELETE FROM meta WHERE key IN (?1,?2,?3)",
            params![
                format!("auto-quota-streak:{id}"),
                format!("turn-from-phone:{id}"),
                format!("pending-quota-safety:{id}"),
            ],
        )?;
        self.0.execute(
            "UPDATE sessions SET deleted_at=?2, updated_at=?2, dirty=1 WHERE id=?1 OR parent=?1",
            params![id.to_string(), sc_core::now_millis()],
        )?;
        Ok(())
    }

    /// Sessioner som stod som "kör" när appen stängdes.
    pub fn reset_running(&self) -> Result<usize> {
        self.0.execute(
            "UPDATE sessions SET status='cancelled', dirty=1 WHERE status='running' AND target='local'",
            [],
        )
    }

    // ---- Meddelanden ----

    /// Läggs bara till; samma id två gånger ignoreras.
    pub fn add_message(&self, m: &Message) -> Result<()> {
        self.0.execute(
            "INSERT OR IGNORE INTO messages (id, session_id, role, title, body, detail, created_at, sender, dirty)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,1)",
            params![
                m.id.to_string(),
                m.session_id.to_string(),
                m.role.id(),
                m.title,
                m.body,
                m.detail,
                m.created_at,
                m.sender.as_ref().map(sc_core::Sender::to_column)
            ],
        )?;
        Ok(())
    }

    pub fn last_message_time(&self, id: Uuid) -> Result<i64> {
        self.0.query_row(
            "SELECT COALESCE(MAX(created_at),0) FROM messages WHERE session_id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
    }

    /// I den ordning de skrevs.
    pub fn messages(&self, session_id: Uuid) -> Result<Vec<Message>> {
        let mut q = self.0.prepare(&format!(
            "SELECT {MESSAGE_COLS} FROM messages WHERE session_id = ?1 ORDER BY created_at, rowid"
        ))?;
        q.query_map([session_id.to_string()], message_row)?
            .collect()
    }

    /// Sessioner vars titel eller meddelanden innehåller `needle` (skiftlägesokänsligt).
    pub fn search(&self, needle: &str) -> Result<Vec<Uuid>> {
        let pattern = format!(
            "%{}%",
            needle
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        // En träff i en hjälpagents chat leder till chatten som startade den.
        let mut q = self.0.prepare(
            "SELECT COALESCE(parent, id) FROM sessions WHERE deleted_at IS NULL
                AND (title LIKE ?1 ESCAPE '\\'
                OR id IN (SELECT session_id FROM messages WHERE body LIKE ?1 ESCAPE '\\'))
             GROUP BY 1 ORDER BY MAX(updated_at) DESC",
        )?;
        q.query_map([pattern], |r| uuid_col(r, 0))?.collect()
    }

    // ---- Uppgifter ----

    pub fn upsert_task(&self, t: &Task) -> Result<()> {
        self.0.execute(
            "INSERT INTO tasks (id, session_id, provider, model, prompt, workdir, worktree, status,
                 result, log, created_at, updated_at, dirty)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,1)
             ON CONFLICT(id) DO UPDATE SET status=?8, result=?9, log=?10, worktree=?7,
                 updated_at=?12, dirty=1",
            params![
                t.id.to_string(),
                t.session_id.to_string(),
                t.provider.id(),
                t.model,
                t.prompt,
                t.workdir,
                t.worktree,
                t.status.id(),
                t.result,
                t.log,
                t.created_at,
                t.updated_at
            ],
        )?;
        Ok(())
    }

    /// Sparar en avslutad tur som ledaren beställt och låser dess status och resultat i
    /// rapportraden i samma transaktion, så att en följdfråga från användaren inte skriver över dem.
    pub fn finish_leader_task(&self, t: &Task) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO tasks (id, session_id, provider, model, prompt, workdir, worktree, status,
                 result, log, created_at, updated_at, dirty)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,1)
             ON CONFLICT(id) DO UPDATE SET status=?8, result=?9, log=?10, worktree=?7,
                 updated_at=?12, dirty=1",
            params![
                t.id.to_string(),
                t.session_id.to_string(),
                t.provider.id(),
                t.model,
                t.prompt,
                t.workdir,
                t.worktree,
                t.status.id(),
                t.result,
                t.log,
                t.created_at,
                t.updated_at
            ],
        )?;
        if t.status != RunStatus::Running {
            tx.execute(
                "UPDATE task_reports SET status=?2, result=?3
                 WHERE task_id=?1 AND status IS NULL",
                params![t.id.to_string(), t.status.id(), t.result],
            )?;
        }
        tx.commit()
    }

    /// Startar en följdfråga från användaren i en hjälpagents chat. Om uppgiften har ett
    /// osparat slutresultat i `task_reports` sparas det först i samma transaktion.
    pub fn start_follow_up_task(&self, id: Uuid) -> Result<Option<Task>> {
        let tx = self.0.unchecked_transaction()?;
        let Some(mut task) = tx
            .query_row(
                &format!("SELECT {TASK_COLS} FROM tasks WHERE id = ?1"),
                [id.to_string()],
                task_row,
            )
            .optional()?
        else {
            return Ok(None);
        };
        if task.status != RunStatus::Running {
            tx.execute(
                "UPDATE task_reports SET status=?2, result=?3
                 WHERE task_id=?1 AND status IS NULL",
                params![task.id.to_string(), task.status.id(), task.result],
            )?;
        }
        task.status = RunStatus::Running;
        task.result.clear();
        task.updated_at = sc_core::now_millis().max(task.updated_at + 1);
        tx.execute(
            "UPDATE tasks SET status=?2, result=?3, updated_at=?4, dirty=1 WHERE id=?1",
            params![
                task.id.to_string(),
                task.status.id(),
                task.result,
                task.updated_at
            ],
        )?;
        tx.commit()?;
        Ok(Some(task))
    }

    /// Sparat slutresultat i rapportraden för en uppgift, om ledarens tur är avslutad.
    pub fn task_report_snapshot(&self, task_id: Uuid) -> Result<Option<(RunStatus, String)>> {
        self.0
            .query_row(
                "SELECT status, result FROM task_reports WHERE task_id=?1 AND status IS NOT NULL",
                [task_id.to_string()],
                |r| {
                    let status: String = r.get(0)?;
                    let result: Option<String> = r.get(1)?;
                    Ok((RunStatus::from_id(&status), result.unwrap_or_default()))
                },
            )
            .optional()
    }

    pub fn task(&self, id: Uuid) -> Result<Option<Task>> {
        self.0
            .query_row(
                &format!("SELECT {TASK_COLS} FROM tasks WHERE id = ?1"),
                [id.to_string()],
                task_row,
            )
            .optional()
    }

    pub fn tasks(&self, session_id: Uuid) -> Result<Vec<Task>> {
        let mut q = self.0.prepare(&format!(
            "SELECT {TASK_COLS} FROM tasks WHERE session_id = ?1 ORDER BY created_at"
        ))?;
        q.query_map([session_id.to_string()], task_row)?.collect()
    }

    /// Antal uppgifter och hur många som kör, per session.
    pub fn task_counts(&self) -> Result<std::collections::HashMap<Uuid, (usize, usize)>> {
        let mut q = self.0.prepare(
            "SELECT session_id, COUNT(*), SUM(status = 'running') FROM tasks GROUP BY session_id",
        )?;
        let rows = q.query_map([], |r| {
            Ok((
                uuid_col(r, 0)?,
                (r.get::<_, i64>(1)? as usize, r.get::<_, i64>(2)? as usize),
            ))
        })?;
        rows.collect()
    }

    /// Uppgifter som stod som "kör" när ingen process längre äger dem.
    pub fn fail_running_tasks(&self, session_id: Uuid, reason: &str) -> Result<usize> {
        self.0.execute(
            "UPDATE tasks SET status='cancelled', result=CASE WHEN result='' THEN ?2 ELSE result END,
                 updated_at=MAX(updated_at+1, ?3), dirty=1
             WHERE session_id=?1 AND status='running'",
            params![session_id.to_string(), reason, sc_core::now_millis()],
        )
    }

    /// Saves a running helper's log and partial result. Does nothing if the task has been
    /// marked as ended meanwhile, so that a late log line cannot make it run forever.
    pub fn save_task_progress(&self, t: &Task) -> Result<()> {
        self.0.execute(
            "UPDATE tasks SET log=?2, result=?3, updated_at=?4, dirty=1
             WHERE id=?1 AND status='running'",
            params![t.id.to_string(), t.log, t.result, t.updated_at],
        )?;
        Ok(())
    }

    /// Mark every running task across all sessions as cancelled (e.g. daemon restart).
    pub fn fail_all_running_tasks(&self, reason: &str) -> Result<usize> {
        self.0.execute(
            "UPDATE tasks SET status='cancelled', result=CASE WHEN result='' THEN ?1 ELSE result END,
                 updated_at=MAX(updated_at+1, ?2), dirty=1
             WHERE status='running'",
            params![reason, sc_core::now_millis()],
        )
    }

    /// Mark running tasks of local sessions as cancelled (e.g. desktop restart).
    pub fn fail_local_running_tasks(&self, reason: &str) -> Result<usize> {
        self.0.execute(
            "UPDATE tasks SET status='cancelled', result=CASE WHEN result='' THEN ?1 ELSE result END,
                 updated_at=MAX(updated_at+1, ?2), dirty=1
             WHERE status='running'
               AND session_id IN (SELECT id FROM sessions WHERE target='local')",
            params![reason, sc_core::now_millis()],
        )
    }

    /// Som `fail_running_tasks`, men rör inte de uppgifter i `keep`.
    pub fn fail_running_tasks_except(
        &self,
        session_id: Uuid,
        reason: &str,
        keep: &[Uuid],
    ) -> Result<()> {
        for t in self.tasks(session_id)? {
            if t.status == RunStatus::Running && !keep.contains(&t.id) {
                self.0.execute(
                    "UPDATE tasks SET status='cancelled',
                         result=CASE WHEN result='' THEN ?2 ELSE result END,
                         updated_at=MAX(updated_at+1, ?3), dirty=1
                     WHERE id=?1 AND status='running'",
                    params![t.id.to_string(), reason, sc_core::now_millis()],
                )?;
            }
        }
        Ok(())
    }

    // ---- Beställningar av hjälpagenter ----
    // MCP-servern lägger dem här, appen eller daemonen kör dem. Synkas aldrig.

    pub fn add_task_request(&self, r: &TaskRequest) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        let task_id = r.task_id.to_string();
        let session_id = r.spec.session_id.to_string();
        tx.execute(
            "INSERT INTO task_requests (task_id, session_id, spec, trusted, timeout, state)
             VALUES (?1,?2,?3,?4,?5,'new')",
            params![
                task_id,
                session_id,
                serde_json::to_string(&r.spec).unwrap_or_default(),
                r.trusted,
                r.timeout.as_secs() as i64,
            ],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO task_reports (task_id, session_id, created_at, attempts, retry_after)
             VALUES (?1,?2,?3,0,0)",
            params![task_id, session_id, sc_core::now_millis()],
        )?;
        tx.commit()
    }

    /// Antal aktiva eller väntande hjälpagentbeställningar för en ledarchat.
    pub fn active_task_requests(&self, session_id: Uuid) -> Result<usize> {
        self.0.query_row(
            "SELECT COUNT(*) FROM task_requests WHERE session_id=?1",
            [session_id.to_string()],
            |r| Ok(r.get::<_, i64>(0)?.max(0) as usize),
        )
    }

    /// Tar över alla nya beställningar. Varje beställning lämnas ut bara en gång.
    pub fn has_task_requests(&self) -> Result<bool> {
        self.0
            .query_row("SELECT EXISTS(SELECT 1 FROM task_requests)", [], |r| {
                r.get(0)
            })
    }

    pub fn claim_task_requests(&self) -> Result<Vec<TaskRequest>> {
        let mut q = self.0.prepare(
            "SELECT task_id, spec, trusted, timeout FROM task_requests WHERE state='new'",
        )?;
        let rows: Vec<(Uuid, String, bool, i64)> = q
            .query_map([], |r| {
                Ok((uuid_col(r, 0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<_>>()?;
        let mut claimed = Vec::new();
        for (task_id, spec, trusted, timeout) in rows {
            let ours = self.0.execute(
                "UPDATE task_requests SET state='claimed' WHERE task_id=?1 AND state='new'",
                [task_id.to_string()],
            )? == 1;
            if ours && let Ok(spec) = serde_json::from_str(&spec) {
                claimed.push(TaskRequest {
                    task_id,
                    spec,
                    trusted,
                    timeout: std::time::Duration::from_secs(timeout.max(0) as u64),
                });
            }
        }
        Ok(claimed)
    }

    /// `new`, `claimed`, `cancel`, eller `None` när körningen är slut.
    pub fn task_request_state(&self, task_id: Uuid) -> Result<Option<String>> {
        self.0
            .query_row(
                "SELECT state FROM task_requests WHERE task_id=?1",
                [task_id.to_string()],
                |r| r.get(0),
            )
            .optional()
    }

    /// Drar tillbaka en beställning som ingen tagit. `false` om någon hann före.
    pub fn withdraw_task_request(&self, task_id: Uuid) -> Result<bool> {
        let tx = self.0.unchecked_transaction()?;
        let id = task_id.to_string();
        let removed = tx.execute(
            "DELETE FROM task_requests WHERE task_id=?1 AND state='new'",
            [&id],
        )? == 1;
        if removed {
            tx.execute("DELETE FROM task_reports WHERE task_id=?1", [&id])?;
        }
        tx.commit()?;
        Ok(removed)
    }

    /// Ber den som kör att stoppa.
    pub fn cancel_task_request(&self, task_id: Uuid) -> Result<()> {
        self.0.execute(
            "UPDATE task_requests SET state='cancel' WHERE task_id=?1",
            [task_id.to_string()],
        )?;
        Ok(())
    }

    pub fn cancelled_task_requests(&self) -> Result<Vec<Uuid>> {
        let mut q = self
            .0
            .prepare("SELECT task_id FROM task_requests WHERE state='cancel'")?;
        q.query_map([], |r| uuid_col(r, 0))?.collect()
    }

    pub fn remove_task_request(&self, task_id: Uuid) -> Result<()> {
        self.0.execute(
            "DELETE FROM task_requests WHERE task_id=?1",
            [task_id.to_string()],
        )?;
        Ok(())
    }

    /// Alla beställningar från en ledare, eller alla när tjänsten startar.
    pub fn remove_task_requests(&self, session_id: Option<Uuid>) -> Result<()> {
        self.0.execute(
            "DELETE FROM task_requests WHERE ?1 IS NULL OR session_id=?1",
            [session_id.map(|id| id.to_string())],
        )?;
        Ok(())
    }

    pub fn has_running_tasks(&self, session_id: Uuid) -> Result<bool> {
        self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE session_id=?1 AND status='running')",
            [session_id.to_string()],
            |r| r.get(0),
        )
    }

    // ---- Rapporter från hjälpagenter ----
    // En rad betyder att ledaren ännu inte har fått resultatet av uppgiften. Synkas aldrig.

    /// Finns det några orapporterade hjälpagenter? Snabb kontroll innan `due_task_reports`.
    pub fn has_task_reports(&self) -> Result<bool> {
        self.0
            .query_row("SELECT EXISTS(SELECT 1 FROM task_reports)", [], |r| {
                r.get(0)
            })
    }

    /// Markerar att ledaren redan har fått resultatet av uppgiften.
    pub fn mark_task_reported(&self, task_id: Uuid) -> Result<()> {
        self.0.execute(
            "DELETE FROM task_reports WHERE task_id=?1",
            [task_id.to_string()],
        )?;
        Ok(())
    }

    /// Tar bort alla väntande hjälparrapporter för en ledarchat.
    pub fn clear_task_reports(&self, session_id: Uuid) -> Result<()> {
        self.0.execute(
            "DELETE FROM task_reports WHERE session_id=?1",
            [session_id.to_string()],
        )?;
        Ok(())
    }

    /// Returnerar avslutade hjälpagenter per ledarchat vars resultat ska levereras vid `now`.
    /// En ledare är aktuell om inga av dess orapporterade uppgifter fortfarande kör,
    /// eller om minst en av dem har status `Error`, förutsatt att ingen av de avslutade
    /// väntar på omförsök (`retry_after > now`). Rader utan uppgift rensas.
    pub fn due_task_reports(&self, now: i64) -> Result<Vec<(Uuid, Vec<Task>)>> {
        self.0.execute(
            "DELETE FROM task_reports
             WHERE NOT EXISTS (SELECT 1 FROM tasks WHERE tasks.id = task_reports.task_id)
                OR EXISTS (
                    SELECT 1 FROM sessions
                    WHERE sessions.id = task_reports.session_id AND sessions.deleted_at IS NOT NULL
                )",
            [],
        )?;
        let cols = TASK_COLS
            .split(", ")
            .map(|c| format!("t.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut q = self.0.prepare(&format!(
            "SELECT {cols}, r.session_id, r.retry_after, r.status, r.result
             FROM task_reports r
             JOIN tasks t ON t.id = r.task_id
             ORDER BY t.created_at ASC, t.id ASC"
        ))?;
        let rows: Vec<(Uuid, i64, Task)> = q
            .query_map([], |r| {
                let mut task = task_row(r)?;
                if let Some(status) = r.get::<_, Option<String>>(14)? {
                    task.status = RunStatus::from_id(&status);
                }
                if let Some(result) = r.get::<_, Option<String>>(15)? {
                    task.result = result;
                }
                Ok((uuid_col(r, 12)?, r.get(13)?, task))
            })?
            .collect::<Result<_>>()?;

        let mut order: Vec<Uuid> = Vec::new();
        let mut by_leader: std::collections::HashMap<Uuid, Vec<(i64, Task)>> =
            std::collections::HashMap::new();
        for (leader, retry_after, task) in rows {
            if !by_leader.contains_key(&leader) {
                order.push(leader);
            }
            by_leader
                .entry(leader)
                .or_default()
                .push((retry_after, task));
        }

        let mut due = Vec::new();
        for leader in order {
            let items = by_leader.remove(&leader).unwrap_or_default();
            let any_running = items.iter().any(|(_, t)| t.status == RunStatus::Running);
            let any_error = items.iter().any(|(_, t)| t.status == RunStatus::Error);
            if any_running && !any_error {
                continue;
            }
            let finished: Vec<(i64, Task)> = items
                .into_iter()
                .filter(|(_, t)| t.status != RunStatus::Running)
                .collect();
            if finished.is_empty() || finished.iter().any(|(retry_after, _)| *retry_after > now) {
                continue;
            }
            due.push((leader, finished.into_iter().map(|(_, t)| t).collect()));
        }
        Ok(due)
    }

    /// Tar bort rapportraderna efter att ledarens nya tur har startat.
    pub fn complete_task_reports(&self, task_ids: &[Uuid]) -> Result<()> {
        if task_ids.is_empty() {
            return Ok(());
        }
        let tx = self.0.unchecked_transaction()?;
        let mut stmt = tx.prepare("DELETE FROM task_reports WHERE task_id=?1")?;
        for id in task_ids {
            stmt.execute([id.to_string()])?;
        }
        drop(stmt);
        tx.commit()
    }

    /// Ökar antal försök och sätter `retry_after` efter ett misslyckat startförsök.
    /// Returnerar det högsta nya antalet försök bland de uppdaterade raderna.
    pub fn fail_task_reports(&self, task_ids: &[Uuid], retry_after: i64) -> Result<u32> {
        if task_ids.is_empty() {
            return Ok(0);
        }
        let tx = self.0.unchecked_transaction()?;
        let mut stmt = tx.prepare(
            "UPDATE task_reports SET attempts=attempts+1, retry_after=?2
             WHERE task_id=?1 RETURNING attempts",
        )?;
        let mut max_attempts = 0u32;
        for id in task_ids {
            if let Some(attempts) = stmt
                .query_row(params![id.to_string(), retry_after], |r| {
                    Ok(r.get::<_, i64>(0)?.max(0) as u32)
                })
                .optional()?
            {
                max_attempts = max_attempts.max(attempts);
            }
        }
        drop(stmt);
        tx.commit()?;
        Ok(max_attempts)
    }

    /// Antal orapporterade hjälpagenter för en ledarchat som fortfarande kör sin beställda tur.
    pub fn waiting_helpers(&self, session_id: Uuid) -> Result<usize> {
        self.0.query_row(
            "SELECT COUNT(*) FROM task_reports r
             JOIN tasks t ON t.id = r.task_id
             WHERE r.session_id=?1 AND r.status IS NULL AND t.status='running'",
            [session_id.to_string()],
            |r| Ok(r.get::<_, i64>(0)?.max(0) as usize),
        )
    }

    /// Antal orapporterade hjälpagenter som kör sin beställda tur, grupperat per ledarchat.
    pub fn waiting_helper_counts(&self) -> Result<std::collections::HashMap<Uuid, usize>> {
        let mut q = self.0.prepare(
            "SELECT r.session_id, COUNT(*)
             FROM task_reports r
             JOIN tasks t ON t.id = r.task_id
             WHERE r.status IS NULL AND t.status='running'
             GROUP BY r.session_id",
        )?;
        let rows = q.query_map([], |r| {
            Ok((uuid_col(r, 0)?, r.get::<_, i64>(1)?.max(0) as usize))
        })?;
        rows.collect()
    }

    // ---- Schemalagda väckningar ----
    // En väckning per chat. Delas mellan MCP-servern, appen och daemonen. Synkas aldrig.

    /// Skapar eller ersätter chattens schemalagda väckning.
    pub fn set_wakeup(
        &self,
        session_id: Uuid,
        wake_at: i64,
        note: &str,
        source: &str,
        now: i64,
    ) -> Result<()> {
        self.0.execute(
            "INSERT INTO wakeups (session_id, wake_at, note, source, state, claimed_by,
                 claimed_at, attempts, retry_after, created_at)
             VALUES (?1,?2,?3,?4,'pending',NULL,NULL,0,0,?5)
             ON CONFLICT(session_id) DO UPDATE SET
                 wake_at=excluded.wake_at,
                 note=excluded.note,
                 source=excluded.source,
                 state='pending',
                 claimed_by=NULL,
                 claimed_at=NULL,
                 attempts=0,
                 retry_after=0,
                 created_at=excluded.created_at",
            params![session_id.to_string(), wake_at, note, source, now],
        )?;
        Ok(())
    }

    /// Returnerar chattens väckning, om det finns någon.
    pub fn wakeup(&self, session_id: Uuid) -> Result<Option<Wakeup>> {
        self.0
            .query_row(
                &format!("SELECT {WAKEUP_COLS} FROM wakeups WHERE session_id=?1"),
                [session_id.to_string()],
                wakeup_row,
            )
            .optional()
    }

    /// Avbokar chattens väckning. Returnerar `true` om en rad togs bort.
    pub fn cancel_wakeup(&self, session_id: Uuid) -> Result<bool> {
        Ok(self.0.execute(
            "DELETE FROM wakeups WHERE session_id=?1",
            [session_id.to_string()],
        )? > 0)
    }

    /// Alla väckningar som förfallit vid `now` och inte väntar på omförsök.
    pub fn due_wakeups(&self, now: i64) -> Result<Vec<Wakeup>> {
        let mut q = self.0.prepare(&format!(
            "SELECT {WAKEUP_COLS} FROM wakeups
             WHERE state='pending' AND wake_at<=?1 AND retry_after<=?1
             ORDER BY wake_at ASC"
        ))?;
        q.query_map([now], wakeup_row)?.collect()
    }

    /// Alla väntande väckningar (även framtida).
    pub fn pending_wakeups(&self) -> Result<Vec<Wakeup>> {
        let mut q = self.0.prepare(&format!(
            "SELECT {WAKEUP_COLS} FROM wakeups WHERE state='pending' ORDER BY wake_at ASC"
        ))?;
        q.query_map([], wakeup_row)?.collect()
    }

    /// Tar över en förfallen väckning atomärt. Högst en värd får `Some(...)`.
    pub fn claim_wakeup(&self, session_id: Uuid, host: &str, now: i64) -> Result<Option<Wakeup>> {
        self.0
            .query_row(
                &format!(
                    "UPDATE wakeups
                     SET state='claimed', claimed_by=?2, claimed_at=?3
                     WHERE session_id=?1 AND state='pending' AND wake_at<=?3 AND retry_after<=?3
                     RETURNING {WAKEUP_COLS}"
                ),
                params![session_id.to_string(), host, now],
                wakeup_row,
            )
            .optional()
    }

    /// Tar bort väckningen när den nya turen har startat. Rör inte en nyare väckning.
    pub fn complete_wakeup(&self, session_id: Uuid, host: &str) -> Result<bool> {
        Ok(self.0.execute(
            "DELETE FROM wakeups WHERE session_id=?1 AND state='claimed' AND claimed_by=?2",
            params![session_id.to_string(), host],
        )? > 0)
    }

    /// Lägger tillbaka en väckning efter ett misslyckat startförsök med väntetid till `retry_after`.
    /// Returnerar det nya antalet försök, eller `None` om raden ändrats/avbokats.
    pub fn fail_wakeup(
        &self,
        session_id: Uuid,
        host: &str,
        retry_after: i64,
    ) -> Result<Option<u32>> {
        self.0
            .query_row(
                "UPDATE wakeups
                 SET state='pending', claimed_by=NULL, claimed_at=NULL,
                     attempts=attempts+1, retry_after=?3
                 WHERE session_id=?1 AND state='claimed' AND claimed_by=?2
                 RETURNING attempts",
                params![session_id.to_string(), host, retry_after],
                |r| Ok(r.get::<_, i64>(0)?.max(0) as u32),
            )
            .optional()
    }

    /// Släpper väckningar som den här värden tog över före en omstart.
    pub fn release_claimed_wakeups(&self, host: &str) -> Result<usize> {
        self.0.execute(
            "UPDATE wakeups SET state='pending', claimed_by=NULL, claimed_at=NULL
             WHERE state='claimed' AND claimed_by=?1",
            [host],
        )
    }

    /// Släpper gamla övertaganden (`claimed_at <= stale_before`) efter krasch.
    pub fn release_stale_wakeups(&self, stale_before: i64) -> Result<usize> {
        self.0.execute(
            "UPDATE wakeups SET state='pending', claimed_by=NULL, claimed_at=NULL
             WHERE state='claimed' AND claimed_at<=?1",
            [stale_before],
        )
    }

    /// Antal på varandra följande automatiska återupptagningar som slutat i kvotfel.
    pub fn auto_quota_streak(&self, session_id: Uuid) -> u32 {
        self.meta(&format!("auto-quota-streak:{session_id}"))
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    pub fn set_auto_quota_streak(&self, session_id: Uuid, count: u32) -> Result<()> {
        self.set_meta(
            &format!("auto-quota-streak:{session_id}"),
            &count.to_string(),
        )
    }

    /// Kom chattens senaste tur från telefonen? `None` betyder okänt (behandlas strikt).
    pub fn last_turn_from_phone(&self, session_id: Uuid) -> Option<bool> {
        match self
            .meta(&format!("turn-from-phone:{session_id}"))
            .ok()
            .flatten()
            .as_deref()
        {
            Some("1") => Some(true),
            Some("0") => Some(false),
            _ => None,
        }
    }

    pub fn set_last_turn_from_phone(&self, session_id: Uuid, from_phone: bool) -> Result<()> {
        self.set_meta(
            &format!("turn-from-phone:{session_id}"),
            if from_phone { "1" } else { "0" },
        )
    }

    /// Sparar ett väntande kvotsäkerhetsnät så att det kan göras om vid omstart.
    pub fn set_pending_quota_safety(
        &self,
        session_id: Uuid,
        pending: &PendingQuotaSafety,
    ) -> Result<()> {
        let json = serde_json::to_string(pending).unwrap_or_default();
        self.set_meta(&format!("pending-quota-safety:{session_id}"), &json)
    }

    pub fn clear_pending_quota_safety(&self, session_id: Uuid) -> Result<()> {
        self.0.execute(
            "DELETE FROM meta WHERE key=?1",
            [format!("pending-quota-safety:{session_id}")],
        )?;
        Ok(())
    }

    pub fn pending_quota_safety(&self, session_id: Uuid) -> Result<Option<PendingQuotaSafety>> {
        Ok(self
            .meta(&format!("pending-quota-safety:{session_id}"))?
            .and_then(|v| serde_json::from_str(&v).ok()))
    }

    pub fn all_pending_quota_safety(&self) -> Result<Vec<(Uuid, PendingQuotaSafety)>> {
        let mut q = self
            .0
            .prepare("SELECT key, value FROM meta WHERE key LIKE 'pending-quota-safety:%'")?;
        let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (key, value) = row?;
            if let Some(rest) = key.strip_prefix("pending-quota-safety:")
                && let Ok(id) = Uuid::parse_str(rest)
                && let Ok(pending) = serde_json::from_str(&value)
            {
                out.push((id, pending));
            }
        }
        Ok(out)
    }

    /// Tillämpar kvotsäkerhetsnätet efter att en huvudchatt slutat i kvotfel, även vid en ny
    /// avläsning (`job.attempts > 0`). `enabled` är chattens "Continue when usage resets".
    /// En väckning som agenten själv lagt behandlas lika oavsett inställningen.
    pub fn apply_quota_safety_net(
        &self,
        session_id: Uuid,
        job: &PendingQuotaSafety,
        enabled: bool,
        windows: &[sc_core::LimitWindow],
        now: i64,
    ) -> sc_core::wakeup::QuotaResumeOutcome {
        use sc_core::wakeup::{
            AGENT_NOTE_HEADER, MAX_CONSECUTIVE_AUTO_QUOTA, QUOTA_PROBE_DELAYS, QUOTA_SAFETY_NOTE,
            QuotaResumeOutcome, quota_resume_at, relevant_windows,
        };
        let _ = self.clear_pending_quota_safety(session_id);
        let streak = if job.auto_resume && job.attempts == 0 {
            let next = self.auto_quota_streak(session_id).saturating_add(1);
            let _ = self.set_auto_quota_streak(session_id, next);
            next
        } else {
            self.auto_quota_streak(session_id)
        };
        if streak >= MAX_CONSECUTIVE_AUTO_QUOTA {
            // Även en väckning som agenten själv lagt, så att meddelandet i chatten stämmer.
            let _ = self.cancel_wakeup(session_id);
            let _ = self.clear_quota_state(session_id);
            return QuotaResumeOutcome::LoopLimitReached;
        }
        let windows = relevant_windows(windows, job.provider, job.model.as_deref());
        let reset = quota_resume_at(&windows, now);
        let _ = self.set_quota_stop(
            session_id,
            &QuotaStop {
                provider: job.provider,
                model: job.model.clone(),
                reset_at: reset.map(|(at, _)| at),
            },
        );
        let existing = self.wakeup(session_id).ok().flatten();
        let agents = existing
            .as_ref()
            .filter(|w| w.state == "pending" && is_agents(w));
        if let Some(w) = agents {
            // En väckning som redan har förfallit kommer att köras, även utan känd tid.
            let Some((reset_at, wake_at)) = reset else {
                return QuotaResumeOutcome::Scheduled(w.wake_at);
            };
            // En väckning som agenten själv lagt efter återställningen behålls oförändrad.
            if w.wake_at > reset_at {
                return QuotaResumeOutcome::Scheduled(w.wake_at);
            }
            let own = w
                .note
                .split_once(AGENT_NOTE_HEADER)
                .map_or(w.note.as_str(), |(_, own)| own.trim_start());
            let note = format!("{QUOTA_SAFETY_NOTE}\n\n{AGENT_NOTE_HEADER}\n{own}");
            return match self.set_wakeup(session_id, wake_at, &note, "quota", now) {
                Ok(()) => QuotaResumeOutcome::Scheduled(wake_at),
                Err(_) => QuotaResumeOutcome::NoResetTime,
            };
        }
        match reset {
            Some((_, wake_at)) if enabled => {
                match self.set_wakeup(session_id, wake_at, QUOTA_SAFETY_NOTE, "quota", now) {
                    Ok(()) => QuotaResumeOutcome::Scheduled(wake_at),
                    Err(_) => QuotaResumeOutcome::NoResetTime,
                }
            }
            Some((_, wake_at)) => QuotaResumeOutcome::Off(Some(wake_at)),
            None if !enabled => QuotaResumeOutcome::Off(None),
            None => match QUOTA_PROBE_DELAYS.get(job.attempts as usize) {
                Some(delay) => {
                    let next = PendingQuotaSafety {
                        attempts: job.attempts + 1,
                        next_at: now.saturating_add(*delay),
                        ..job.clone()
                    };
                    match self.set_pending_quota_safety(session_id, &next) {
                        Ok(()) => QuotaResumeOutcome::Retrying(next.next_at),
                        Err(_) => QuotaResumeOutcome::NoResetTime,
                    }
                }
                None => QuotaResumeOutcome::NoResetTime,
            },
        }
    }

    /// "Continue when usage resets" slogs på. Står chatten stoppad på slut kvot schemaläggs
    /// fortsättningen nu. `None` = inget att göra.
    pub fn continue_turned_on(
        &self,
        session_id: Uuid,
        now: i64,
    ) -> Option<sc_core::wakeup::QuotaResumeOutcome> {
        use sc_core::wakeup::{
            MAX_CONSECUTIVE_AUTO_QUOTA, QUOTA_RESUME_BUFFER_SECS, QUOTA_SAFETY_NOTE,
            QuotaResumeOutcome,
        };
        let stop = self.quota_stop(session_id).ok().flatten()?;
        if self.wakeup(session_id).ok().flatten().is_some() {
            return None;
        }
        if self.auto_quota_streak(session_id) >= MAX_CONSECUTIVE_AUTO_QUOTA {
            return Some(QuotaResumeOutcome::LoopLimitReached);
        }
        let Some(reset_at) = stop.reset_at else {
            let job = PendingQuotaSafety {
                provider: stop.provider,
                auto_resume: false,
                turn_limits: Vec::new(),
                model: stop.model,
                attempts: 1,
                next_at: now,
            };
            self.set_pending_quota_safety(session_id, &job).ok()?;
            return Some(QuotaResumeOutcome::Retrying(now));
        };
        let wake_at = reset_at.saturating_add(QUOTA_RESUME_BUFFER_SECS).max(now);
        self.set_wakeup(session_id, wake_at, QUOTA_SAFETY_NOTE, "quota", now)
            .ok()?;
        Some(QuotaResumeOutcome::Scheduled(wake_at))
    }

    /// "Continue when usage resets" slogs av: avbokar säkerhetsnätets väckning, aldrig en som
    /// agenten själv lagt. `true` om något avbokades.
    pub fn continue_turned_off(&self, session_id: Uuid) -> Result<bool> {
        let mut cancelled = false;
        if self
            .wakeup(session_id)?
            .is_some_and(|w| w.state == "pending" && !is_agents(&w))
        {
            cancelled = self.cancel_wakeup(session_id)?;
        }
        if self
            .pending_quota_safety(session_id)?
            .is_some_and(|job| job.attempts > 0)
        {
            self.clear_pending_quota_safety(session_id)?;
            cancelled = true;
        }
        Ok(cancelled)
    }

    pub fn set_quota_stop(&self, session_id: Uuid, stop: &QuotaStop) -> Result<()> {
        let json = serde_json::to_string(stop).unwrap_or_default();
        self.set_meta(&format!("quota-stop:{session_id}"), &json)
    }

    pub fn quota_stop(&self, session_id: Uuid) -> Result<Option<QuotaStop>> {
        Ok(self
            .meta(&format!("quota-stop:{session_id}"))?
            .and_then(|v| serde_json::from_str(&v).ok()))
    }

    /// Chatten står inte längre stoppad på kvot: ny tur, Stopp, /clear eller radering.
    pub fn clear_quota_state(&self, session_id: Uuid) -> Result<()> {
        self.0.execute(
            "DELETE FROM meta WHERE key=?1",
            [format!("quota-stop:{session_id}")],
        )?;
        self.clear_pending_quota_safety(session_id)
    }

    /// Tar över en avläsning vars tid är inne, så att ingen annan gör den samtidigt.
    pub fn claim_due_quota_retries(&self, now: i64) -> Result<Vec<(Uuid, PendingQuotaSafety)>> {
        let mut due = self.all_pending_quota_safety()?;
        due.retain(|(_, job)| job.next_at <= now);
        for (id, job) in &due {
            let leased = PendingQuotaSafety {
                next_at: now + sc_core::wakeup::QUOTA_PROBE_LEASE_SECS,
                ..job.clone()
            };
            self.set_pending_quota_safety(*id, &leased)?;
        }
        Ok(due)
    }

    /// Valet som en ny chat ärver: det användaren gjorde senast.
    pub fn continue_default(&self) -> bool {
        self.meta("continue-on-reset")
            .ok()
            .flatten()
            .is_some_and(|v| v == "1")
    }

    pub fn set_continue_default(&self, on: bool) -> Result<()> {
        self.set_meta("continue-on-reset", if on { "1" } else { "0" })
    }

    // ---- Användning ----

    /// Sparar en turs tokens. Synkas inte; varje dator räknar sina egna körningar.
    pub fn add_usage(
        &self,
        session_id: Uuid,
        provider: Provider,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
        cost_usd: Option<f64>,
    ) -> Result<()> {
        self.0.execute(
            "INSERT INTO usage (session_id, provider, model, input_tokens, output_tokens, cost_usd,
                 created_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                session_id.to_string(),
                provider.id(),
                model,
                input_tokens as i64,
                output_tokens as i64,
                cost_usd,
                sc_core::now_millis()
            ],
        )?;
        Ok(())
    }

    /// Summor per leverantör och modell sedan `since` (ms), störst först.
    pub fn usage_since(&self, since: i64) -> Result<Vec<UsageTotal>> {
        let mut q = self.0.prepare(
            "SELECT provider, model, SUM(input_tokens), SUM(output_tokens),
                 COALESCE(SUM(cost_usd), 0), COUNT(*)
             FROM usage WHERE created_at >= ?1 GROUP BY provider, model
             ORDER BY SUM(input_tokens) + SUM(output_tokens) DESC",
        )?;
        q.query_map([since], |r| {
            Ok(UsageTotal {
                provider: provider_col(r, 0)?,
                model: r.get(1)?,
                input_tokens: r.get::<_, i64>(2)? as u64,
                output_tokens: r.get::<_, i64>(3)? as u64,
                cost_usd: r.get(4)?,
                turns: r.get::<_, i64>(5)? as u64,
            })
        })?
        .collect()
    }

    /// Ledarturer och hjälpagentkörningar per leverantör sedan `since` (ms), på den här
    /// datorn. Tokens sparas inte för hjälpagenter, så antalet körningar är måttet.
    pub fn agent_activity_since(&self, since: i64) -> Result<Vec<(Provider, u64, u64)>> {
        let mut q = self.0.prepare(
            "SELECT provider, SUM(turns), SUM(helpers) FROM (
                 SELECT provider, 1 AS turns, 0 AS helpers FROM usage WHERE created_at >= ?1
                 UNION ALL
                 SELECT provider, 0, 1 FROM tasks WHERE created_at >= ?1
             ) GROUP BY provider",
        )?;
        q.query_map([since], |r| {
            Ok((
                provider_col(r, 0)?,
                r.get::<_, i64>(1)? as u64,
                r.get::<_, i64>(2)? as u64,
            ))
        })?
        .collect()
    }

    pub fn approval_card(&self, id: Uuid) -> Result<sc_core::Approvals> {
        Ok(self
            .meta(&format!("approval-card:{id}"))?
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default())
    }

    pub fn save_approval_card(&self, id: Uuid, state: &sc_core::Approvals) -> Result<()> {
        self.set_meta(
            &format!("approval-card:{id}"),
            &serde_json::to_string(state).unwrap(),
        )
    }

    pub fn allowed_tools(&self, id: Uuid) -> Vec<String> {
        let mut tools: Vec<String> = self
            .meta(&format!("allowed-tools:{id}"))
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default();
        tools.retain(|t| t != EXIT_PLAN_MODE);
        tools
    }

    pub fn remember_approval(&self, event: &sc_core::AgentEvent) -> Result<()> {
        if let sc_core::AgentEvent::ApprovalResolved {
            request, answer, ..
        } = event
            && answer.allow
            && answer.always_for_chat
            && !request.is_plan()
        {
            let mut tools = self.allowed_tools(request.session_id);
            if !tools.contains(&request.tool) {
                tools.push(request.tool.clone());
                self.set_meta(
                    &format!("allowed-tools:{}", request.session_id),
                    &serde_json::to_string(&tools).unwrap(),
                )?;
            }
        }
        Ok(())
    }

    /// Glömmer *Always allow* i chatten. En pågående körning har en egen kopia: se
    /// `RunHandle::reset_allowed`.
    pub fn clear_allowed_tools(&self, id: Uuid) -> Result<()> {
        self.set_meta(&format!("allowed-tools:{id}"), "[]")
    }

    // ---- Använda modeller ----
    // Ligger i `meta`: bara på den här datorn, synkas aldrig.

    /// Modellen och nivån chatten senast faktiskt körde på. `None` efter byte av agent.
    pub fn used_model(&self, session_id: Uuid) -> Option<(String, Option<String>)> {
        let json = self.meta(&format!("used-model:{session_id}")).ok()??;
        let (leader, model, effort): (String, String, Option<String>) =
            serde_json::from_str(&json).ok()?;
        let current = self.session(session_id).ok()??.leader;
        (leader == current.id()).then_some((model, effort))
    }

    pub fn set_used_model(
        &self,
        session_id: Uuid,
        model: &str,
        effort: Option<&str>,
    ) -> Result<()> {
        let Some(session) = self.session(session_id)? else {
            return Ok(());
        };
        let picked = serde_json::json!([session.model, session.effort]);
        self.set_meta(&format!("used-pick:{session_id}"), &picked.to_string())?;
        let json = serde_json::json!([session.leader.id(), model, effort]);
        self.set_meta(&format!("used-model:{session_id}"), &json.to_string())
    }

    /// Vad som var valt (modell, nivå) när `used_model` sparades.
    pub fn used_pick(&self, session_id: Uuid) -> Option<(Option<String>, Option<String>)> {
        let json = self.meta(&format!("used-pick:{session_id}")).ok()??;
        serde_json::from_str(&json).ok()
    }

    /// Vad "Default" betydde senast på maskinen: (modell, nivå). `None` = inte känt än.
    pub fn default_model(
        &self,
        target: &Target,
        provider: Provider,
    ) -> (Option<String>, Option<String>) {
        self.meta(&default_model_key(target, provider))
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default()
    }

    /// Ange bara det som inte var valt i körningen. En ny modell glömmer den gamla nivån.
    pub fn set_default_model(
        &self,
        target: &Target,
        provider: Provider,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<()> {
        let (mut known_model, mut known_effort) = self.default_model(target, provider);
        if let Some(model) = model {
            if known_model.as_deref() != Some(model) {
                known_effort = None;
            }
            known_model = Some(model.into());
        }
        if let Some(effort) = effort {
            known_effort = Some(effort.into());
        }
        let json = serde_json::json!([known_model, known_effort]);
        self.set_meta(&default_model_key(target, provider), &json.to_string())
    }

    // ---- Betrodda mappar ----

    /// Får mappens egna Claude-inställningar (hooks, MCP-servrar) användas här?
    /// Ligger i `meta`, som aldrig synkas. På datorn kan inget protokollmeddelande ändra det;
    /// på VM:en kan den som har daemonens token (`ClientMsg::FolderTrust`).
    pub fn folder_trusted(&self, path: &str) -> bool {
        self.meta(&trust_key(path))
            .is_ok_and(|v| v.as_deref() == Some("1"))
    }

    pub fn set_folder_trusted(&self, path: &str, trusted: bool) -> Result<()> {
        self.set_meta(&trust_key(path), if trusted { "1" } else { "0" })
    }

    // ---- Meta ----

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.0
            .query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
            .optional()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.0.execute(
            "INSERT INTO meta (key, value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2",
            params![key, value],
        )?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn sample(store: &Store) -> (Project, Session) {
        let project = Project::new("/tmp/repo", Target::Local);
        store.upsert_project(&project).unwrap();
        let session = Session::new(&project, Provider::Claude);
        store.upsert_session(&session).unwrap();
        (project, session)
    }

    #[test]
    fn opening_a_new_database_at_once_keeps_what_was_written() {
        for _ in 0..5 {
            let path = std::env::temp_dir().join(format!("sc-open-{}.db", Uuid::new_v4()));
            let threads: Vec<_> = (0..4)
                .map(|i| {
                    let path = path.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(i));
                        let store = Store::open(&path).unwrap();
                        let project = Project::new(&format!("/p{i}"), Target::Local);
                        store.upsert_project(&project).unwrap();
                        let session = Session::new(&project, Provider::Claude);
                        store.upsert_session(&session).unwrap();
                        session.id
                    })
                })
                .collect();
            let ids: Vec<Uuid> = threads.into_iter().map(|t| t.join().unwrap()).collect();
            let store = Store::open(&path).unwrap();
            for id in ids {
                assert!(store.session(id).unwrap().is_some());
            }
            drop(store);
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
            }
        }
    }

    #[test]
    fn messages_round_trip_and_require_a_session() {
        let store = Store::in_memory().unwrap();
        let (_, session) = sample(&store);
        let m = Message::new(session.id, Role::User, "", "hej");
        store.add_message(&m).unwrap();
        store.add_message(&m).unwrap();
        assert_eq!(store.messages(session.id).unwrap(), [m]);
        let orphan = Message::new(Uuid::new_v4(), Role::User, "", "x");
        assert!(store.add_message(&orphan).is_err());
    }

    #[test]
    fn a_message_keeps_its_sender_and_old_rows_have_none() {
        let store = Store::in_memory().unwrap();
        let (_, session) = sample(&store);
        let mut m = Message::new(session.id, Role::User, "", "[Message from chat]");
        m.sender = Some(sc_core::Sender::chat(Provider::Codex, "Other"));
        store.add_message(&m).unwrap();
        assert_eq!(store.messages(session.id).unwrap(), [m.clone()]);
        // En rad skriven av en äldre version.
        store
            .0
            .execute("UPDATE messages SET sender=NULL", [])
            .unwrap();
        assert_eq!(store.messages(session.id).unwrap()[0].sender, None);
    }

    #[test]
    fn sessions_are_listed_latest_first_and_can_be_deleted() {
        let store = Store::in_memory().unwrap();
        let (project, first) = sample(&store);
        let mut second = Session::new(&project, Provider::Codex);
        second.updated_at = first.updated_at + 1;
        store.upsert_session(&second).unwrap();
        let ids: Vec<_> = store.sessions().unwrap().iter().map(|s| s.id).collect();
        assert_eq!(ids, [second.id, first.id]);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let updated = store
            .update_session(first.id, |s| s.conversation_id = Some("abc".into()))
            .unwrap();
        assert!(updated.updated_at > first.updated_at);
        assert_eq!(store.sessions().unwrap()[0].id, first.id);
        store.delete_session(first.id).unwrap();
        assert_eq!(store.sessions().unwrap().len(), 1);
        assert!(store.session(first.id).unwrap().is_none());
    }

    #[test]
    fn search_finds_title_and_message_text() {
        let store = Store::in_memory().unwrap();
        let (_, session) = sample(&store);
        store
            .add_message(&Message::new(
                session.id,
                Role::User,
                "",
                "fixa 100% av buggen",
            ))
            .unwrap();
        assert_eq!(store.search("100%").unwrap(), [session.id]);
        assert_eq!(store.search("new chat").unwrap(), [session.id]);
        assert!(store.search("finns_inte").unwrap().is_empty());
    }

    #[test]
    fn new_session_fields_round_trip() {
        let store = Store::in_memory().unwrap();
        let (_, session) = sample(&store);
        let s = store
            .update_session(session.id, |s| {
                s.archived = true;
                s.effort = Some("high".into());
                s.workflow = Some("leader".into());
            })
            .unwrap();
        assert_eq!(store.session(session.id).unwrap().unwrap(), s);
    }

    #[test]
    fn run_mode_is_stored_and_old_rows_are_manual() {
        let store = Store::in_memory().unwrap();
        let (_, session) = sample(&store);
        for mode in [RunMode::Plan, RunMode::Auto, RunMode::Manual] {
            store.update_session(session.id, |s| s.mode = mode).unwrap();
            assert_eq!(store.session(session.id).unwrap().unwrap().mode, mode);
        }
        for stored in ["NULL", "'from the future'"] {
            store
                .0
                .execute_batch(&format!("UPDATE sessions SET mode={stored}"))
                .unwrap();
            assert_eq!(
                store.session(session.id).unwrap().unwrap().mode,
                RunMode::Manual
            );
        }
        // Som databasen såg ut före kolumnen.
        store
            .0
            .execute_batch("ALTER TABLE sessions DROP COLUMN mode")
            .unwrap();
        let store = Store::init(store.0).unwrap();
        assert_eq!(
            store.session(session.id).unwrap().unwrap().mode,
            RunMode::Manual
        );
    }

    #[test]
    fn a_plan_is_never_an_allowed_tool() {
        let store = Store::in_memory().unwrap();
        let (_, session) = sample(&store);
        let request = sc_core::ApprovalRequest {
            id: "p".into(),
            session_id: session.id,
            tool: EXIT_PLAN_MODE.into(),
            summary: "Plan".into(),
            input_json: "{}".into(),
            created_at: 0,
        };
        store
            .remember_approval(&sc_core::AgentEvent::ApprovalResolved {
                request: Box::new(request),
                answer: sc_core::ApprovalAnswer::new("p".into(), true, true),
                by: "User".into(),
                at: 1,
            })
            .unwrap();
        assert!(store.allowed_tools(session.id).is_empty());
        store
            .set_meta(
                &format!("allowed-tools:{}", session.id),
                r#"["ExitPlanMode","Bash"]"#,
            )
            .unwrap();
        assert_eq!(store.allowed_tools(session.id), ["Bash"]);
    }

    #[test]
    fn used_and_default_models() {
        let store = Store::in_memory().unwrap();
        let (_, session) = sample(&store);
        assert_eq!(store.used_model(session.id), None);
        store
            .set_used_model(session.id, "claude-sonnet-5-6", Some("low"))
            .unwrap();
        assert_eq!(
            store.used_model(session.id),
            Some(("claude-sonnet-5-6".into(), Some("low".into())))
        );
        assert_eq!(store.used_pick(session.id), Some((None, None)));
        // Another agent has not used any model in this chat yet.
        store
            .update_session(session.id, |s| s.leader = Provider::Codex)
            .unwrap();
        assert_eq!(store.used_model(session.id), None);

        let vm = Target::Remote { name: "vm".into() };
        let get = |target| store.default_model(target, Provider::Claude);
        let set = |model, effort| {
            store
                .set_default_model(&Target::Local, Provider::Claude, model, effort)
                .unwrap()
        };
        assert_eq!(get(&Target::Local), (None, None));
        set(Some("a"), Some("high"));
        set(Some("a"), None);
        assert_eq!(get(&Target::Local), (Some("a".into()), Some("high".into())));
        set(Some("b"), None);
        assert_eq!(get(&Target::Local), (Some("b".into()), None));
        set(None, Some("low"));
        assert_eq!(get(&Target::Local), (Some("b".into()), Some("low".into())));
        assert_eq!(get(&vm), (None, None));
        assert_eq!(
            store.default_model(&Target::Local, Provider::Codex),
            (None, None)
        );
        assert!(
            !serde_json::to_string(&store.pending_changes().unwrap())
                .unwrap()
                .contains("claude-sonnet")
        );
    }

    #[test]
    fn version_2_database_gets_new_columns() {
        let dir = std::env::temp_dir().join(format!("sc-migrate-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.db");
        {
            let c = Connection::open(&path).unwrap();
            let old = SCHEMA
                .split("CREATE TABLE IF NOT EXISTS usage")
                .next()
                .unwrap();
            c.execute_batch(old).unwrap();
            c.pragma_update(None, "user_version", 2).unwrap();
        }
        {
            let store = Store::open(&path).unwrap();
            sample(&store);
        }
        // Data från version 2 ska finnas kvar efter migreringen.
        let c = Connection::open(&path).unwrap();
        c.pragma_update(None, "user_version", 2).unwrap();
        drop(c);
        let store = Store::open(&path).unwrap();
        let sessions = store.sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(!sessions[0].archived);
        assert_eq!(store.owned_sessions().unwrap().len(), 1);
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_rows_from_before_the_upgrade_are_owned_and_only_once() {
        let dir = std::env::temp_dir().join(format!("sc-owned-{}", Uuid::new_v4()));
        let path = dir.join("data.db");
        let (project, session) = {
            let store = Store::open(&path).unwrap();
            let (p, s) = sample(&store);
            let vm = Project::new("/vm", Target::Remote { name: "vm".into() });
            store.upsert_project(&vm).unwrap();
            // Som databasen såg ut före uppgraderingen.
            store
                .0
                .execute_batch(
                    "ALTER TABLE projects DROP COLUMN owned; ALTER TABLE sessions DROP COLUMN owned;
                     DELETE FROM meta WHERE key='owned_rows'; PRAGMA user_version=3;",
                )
                .unwrap();
            (p.id, s.id)
        };
        let store = Store::open(&path).unwrap();
        assert_eq!(store.owned_projects().unwrap(), [project].into());
        assert_eq!(store.owned_sessions().unwrap(), [session].into());
        // En äldre app skriver tillbaka sitt versionsnummer; synkade rader förblir främmande.
        store
            .0
            .execute_batch("UPDATE sessions SET owned=0; PRAGMA user_version=2;")
            .unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        assert!(store.owned_sessions().unwrap().is_empty());
        // Att spara raden räcker inte, bara att användaren tar över den.
        store
            .update_session(session, |s| s.archived = true)
            .unwrap();
        assert!(store.owned_sessions().unwrap().is_empty());
        store.adopt_session(session).unwrap();
        assert_eq!(store.owned_sessions().unwrap(), [session].into());
        assert!(
            !serde_json::to_string(&store.pending_changes().unwrap())
                .unwrap()
                .contains("owned")
        );
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folder_trust_is_off_by_default_and_never_leaves_the_machine() {
        let store = Store::in_memory().unwrap();
        let (project, _) = sample(&store);
        assert!(!store.folder_trusted(&project.path));
        store.set_folder_trusted(&project.path, true).unwrap();
        assert!(store.folder_trusted(&project.path));
        assert!(!store.folder_trusted("/tmp"));
        let sent = serde_json::to_string(&store.pending_changes().unwrap()).unwrap();
        assert!(!sent.contains("trusted"), "{sent}");
        store.set_folder_trusted(&project.path, false).unwrap();
        assert!(!store.folder_trusted(&project.path));
    }

    #[test]
    fn allowed_tools_are_cleared_for_one_chat() {
        let store = Store::in_memory().unwrap();
        let ids = [Uuid::new_v4(), Uuid::new_v4()];
        for id in ids {
            store
                .set_meta(&format!("allowed-tools:{id}"), r#"["Bash"]"#)
                .unwrap();
        }
        store.clear_allowed_tools(ids[0]).unwrap();
        assert!(store.allowed_tools(ids[0]).is_empty());
        assert_eq!(store.allowed_tools(ids[1]), ["Bash"]);
    }

    #[test]
    fn usage_is_summed_per_model() {
        let store = Store::in_memory().unwrap();
        let id = Uuid::new_v4();
        store
            .add_usage(id, Provider::Claude, "opus", 10, 5, Some(0.5))
            .unwrap();
        store
            .add_usage(id, Provider::Claude, "opus", 20, 5, None)
            .unwrap();
        store
            .add_usage(id, Provider::Codex, "", 1, 1, None)
            .unwrap();
        let totals = store.usage_since(0).unwrap();
        assert_eq!(totals.len(), 2);
        assert_eq!(totals[0].input_tokens, 30);
        assert_eq!(totals[0].turns, 2);
        assert_eq!(totals[0].cost_usd, 0.5);
    }

    #[test]
    fn activity_counts_turns_and_helper_runs() {
        let store = Store::in_memory().unwrap();
        let (_, session) = sample(&store);
        for _ in 0..2 {
            store
                .add_usage(session.id, Provider::Claude, "opus", 1, 1, None)
                .unwrap();
        }
        store
            .upsert_task(&Task {
                id: Uuid::new_v4(),
                session_id: session.id,
                provider: Provider::Codex,
                model: None,
                prompt: "test".into(),
                workdir: "/tmp/repo".into(),
                worktree: None,
                status: RunStatus::Done,
                result: String::new(),
                log: String::new(),
                created_at: sc_core::now_millis(),
                updated_at: sc_core::now_millis(),
            })
            .unwrap();
        let mut activity = store.agent_activity_since(0).unwrap();
        activity.sort_by_key(|a| a.1);
        assert_eq!(
            activity,
            [(Provider::Codex, 0, 1), (Provider::Claude, 2, 0)]
        );
        let later = sc_core::now_millis() + 60_000;
        assert!(store.agent_activity_since(later).unwrap().is_empty());
    }

    #[test]
    fn tasks_round_trip() {
        let store = Store::in_memory().unwrap();
        let (_, session) = sample(&store);
        let mut task = Task {
            id: Uuid::new_v4(),
            session_id: session.id,
            provider: Provider::Codex,
            model: None,
            prompt: "skriv tester".into(),
            workdir: "/tmp/repo".into(),
            worktree: None,
            status: RunStatus::Running,
            result: String::new(),
            log: String::new(),
            created_at: 1,
            updated_at: 1,
        };
        store.upsert_task(&task).unwrap();
        task.status = RunStatus::Done;
        task.result = "klart".into();
        store.upsert_task(&task).unwrap();
        assert_eq!(store.task(task.id).unwrap().unwrap(), task);
        assert_eq!(store.tasks(session.id).unwrap(), [task.clone()]);
        assert_eq!(store.task_counts().unwrap()[&session.id], (1, 0));
    }

    #[test]
    fn fail_running_tasks_variants_update_status_timestamp_and_dirty() {
        let store = Store::in_memory().unwrap();
        let (_, local_session) = sample(&store);
        let remote_project = Project::new("/vm/repo", Target::Remote { name: "vm".into() });
        store.upsert_project(&remote_project).unwrap();
        let remote_session = Session::new(&remote_project, Provider::Claude);
        store.upsert_session(&remote_session).unwrap();

        let make = |session_id, status, result: &str, updated_at| Task {
            id: Uuid::new_v4(),
            session_id,
            provider: Provider::Codex,
            model: None,
            prompt: "work".into(),
            workdir: "/tmp/repo".into(),
            worktree: None,
            status,
            result: result.into(),
            log: String::new(),
            created_at: 10,
            updated_at,
        };
        let now = sc_core::now_millis();
        let local_running = make(local_session.id, RunStatus::Running, "", now + 5000);
        let local_done = make(local_session.id, RunStatus::Done, "finished", now);
        let remote_running = make(remote_session.id, RunStatus::Running, "partial", now);
        for t in [&local_running, &local_done, &remote_running] {
            store.upsert_task(t).unwrap();
        }
        // Clear dirty flags so we can verify only modified rows become dirty again.
        store.0.execute("UPDATE tasks SET dirty = 0", []).unwrap();

        assert!(store.has_running_tasks(local_session.id).unwrap());
        assert_eq!(store.fail_local_running_tasks("App restarted").unwrap(), 1);
        assert!(!store.has_running_tasks(local_session.id).unwrap());
        assert!(store.has_running_tasks(remote_session.id).unwrap());

        let got_local = store.task(local_running.id).unwrap().unwrap();
        assert_eq!(got_local.status, RunStatus::Cancelled);
        assert_eq!(got_local.result, "App restarted");
        assert!(got_local.updated_at > local_running.updated_at);

        let got_done = store.task(local_done.id).unwrap().unwrap();
        assert_eq!(got_done, local_done);

        let got_remote = store.task(remote_running.id).unwrap().unwrap();
        assert_eq!(got_remote, remote_running);

        let dirty_ids: Vec<_> = store
            .pending_changes()
            .unwrap()
            .into_iter()
            .filter(|c| c.table == "tasks")
            .map(|c| c.id)
            .collect();
        assert_eq!(dirty_ids, [local_running.id.to_string()]);

        // Now fail_all_running_tasks catches the remote session's running task too,
        // preserving its non-empty result.
        assert_eq!(
            store
                .fail_all_running_tasks("The VM service restarted")
                .unwrap(),
            1
        );
        let got_remote = store.task(remote_running.id).unwrap().unwrap();
        assert_eq!(got_remote.status, RunStatus::Cancelled);
        assert_eq!(got_remote.result, "partial");
        assert!(got_remote.updated_at > remote_running.updated_at);
        assert!(!store.has_running_tasks(remote_session.id).unwrap());

        // A late log line does not bring it back, but the helper's real end does count.
        let mut late = remote_running.clone();
        late.log = "Text: late".into();
        store.save_task_progress(&late).unwrap();
        assert_eq!(store.task(late.id).unwrap().unwrap(), got_remote);
        let mut live = make(local_session.id, RunStatus::Running, "", now);
        store.upsert_task(&live).unwrap();
        live.log = "Text: working".into();
        live.updated_at = now + 1;
        store.save_task_progress(&live).unwrap();
        assert_eq!(store.task(live.id).unwrap().unwrap(), live);

        // Another store holding a stale 'running' copy accepts the newer cancelled row via sync.
        let peer = Store::in_memory().unwrap();
        let server = crate::sync::ServerStore::in_memory().unwrap();
        let peer_proj = Project::new("/vm/repo", Target::Remote { name: "vm".into() });
        peer.upsert_project(&peer_proj).unwrap();
        let mut peer_sess = Session::new(&peer_proj, Provider::Claude);
        peer_sess.id = remote_session.id;
        peer.upsert_session(&peer_sess).unwrap();
        peer.upsert_task(&remote_running).unwrap();
        struct Direct<'a>(&'a crate::sync::ServerStore);
        impl crate::sync::Transport for Direct<'_> {
            fn push(
                &mut self,
                c: &[crate::sync::Change],
            ) -> anyhow::Result<crate::sync::PushResult> {
                Ok(self.0.push(c)?)
            }
            fn changes(&mut self, since: i64) -> anyhow::Result<crate::sync::ChangesPage> {
                Ok(self.0.changes_since(since, 100)?)
            }
        }
        crate::sync::sync(&store, &mut Direct(&server)).unwrap();
        crate::sync::sync(&peer, &mut Direct(&server)).unwrap();
        let synced = peer.task(remote_running.id).unwrap().unwrap();
        assert_eq!(synced.status, RunStatus::Cancelled);
        assert_eq!(synced.updated_at, got_remote.updated_at);
    }

    #[test]
    fn file_database_reopens_with_data() {
        let dir = std::env::temp_dir().join(format!("sc-store-{}", Uuid::new_v4()));
        let path = dir.join("data.db");
        let id = {
            let store = Store::open(&path).unwrap();
            sample(&store).1.id
        };
        let store = Store::open(&path).unwrap();
        assert!(store.session(id).unwrap().is_some());
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wakeups_migrate_safely_and_never_sync() {
        let dir = std::env::temp_dir().join(format!("sc-wakeup-mig-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.db");
        let id = {
            // Skapa en befintlig version 3-databas utan `wakeups`-tabellen.
            let store = Store::open(&path).unwrap();
            let (_, s) = sample(&store);
            store.0.execute_batch("DROP TABLE wakeups;").unwrap();
            s.id
        };
        let store = Store::open(&path).unwrap();
        assert!(store.session(id).unwrap().is_some());
        store
            .set_wakeup(id, 2000, "continue work", "agent", 1000)
            .unwrap();
        let w = store.wakeup(id).unwrap().unwrap();
        assert_eq!(w.wake_at, 2000);
        assert_eq!(w.note, "continue work");
        assert_eq!(w.source, "agent");
        assert_eq!(w.state, "pending");
        // Ersätter befintlig väckning (högst en per chat).
        store
            .set_wakeup(id, 3000, "updated note", "quota", 1500)
            .unwrap();
        let w = store.wakeup(id).unwrap().unwrap();
        assert_eq!(w.wake_at, 3000);
        assert_eq!(w.note, "updated note");
        assert_eq!(w.source, "quota");
        // Väckningar och kvoträknare synkas aldrig.
        store.set_auto_quota_streak(id, 2).unwrap();
        assert_eq!(store.auto_quota_streak(id), 2);
        let changes = serde_json::to_string(&store.pending_changes().unwrap()).unwrap();
        assert!(!changes.contains("updated note"), "{changes}");
        assert!(!changes.contains("auto-quota-streak"), "{changes}");
        // Radering av sessionen städar bort väckningen och räknaren.
        store.delete_session(id).unwrap();
        assert!(store.wakeup(id).unwrap().is_none());
        assert_eq!(store.auto_quota_streak(id), 0);
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wakeup_claim_is_atomic_and_handles_retry_and_recovery() {
        let dir = std::env::temp_dir().join(format!("sc-wakeup-claim-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.db");
        let id = Uuid::new_v4();
        {
            let store = Store::open(&path).unwrap();
            store
                .set_wakeup(id, 1000, "resume here", "agent", 900)
                .unwrap();
        }
        // Flera trådar/värdar försöker ta över samma väckning samtidigt: exakt en vinner.
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(6));
        let handles: Vec<_> = (0..6)
            .map(|i| {
                let p = path.clone();
                let b = barrier.clone();
                std::thread::spawn(move || {
                    let store = Store::open(&p).unwrap();
                    let host = format!("host-{i}");
                    b.wait();
                    store.claim_wakeup(id, &host, 1000).unwrap().is_some()
                })
            })
            .collect();
        let winners: usize = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|&won| won)
            .count();
        assert_eq!(winners, 1);

        // Misslyckat startförsök -> backoff via retry_after, ingen snabb loop.
        let store = Store::open(&path).unwrap();
        let w = store.wakeup(id).unwrap().unwrap();
        let owner = w.claimed_by.unwrap();
        assert_eq!(store.fail_wakeup(id, &owner, 1060).unwrap(), Some(1));
        assert!(store.due_wakeups(1059).unwrap().is_empty());
        assert!(store.claim_wakeup(id, "daemon", 1059).unwrap().is_none());
        let claimed = store.claim_wakeup(id, "daemon", 1060).unwrap().unwrap();
        assert_eq!(claimed.attempts, 1);
        assert_eq!(claimed.state, "claimed");

        // Krasch/omstart av värden släpper övertagandet så att väckningen körs vid start.
        assert_eq!(store.release_claimed_wakeups("app").unwrap(), 0);
        assert_eq!(store.release_claimed_wakeups("daemon").unwrap(), 1);
        let claimed = store.claim_wakeup(id, "daemon", 1060).unwrap().unwrap();
        assert_eq!(claimed.claimed_by.as_deref(), Some("daemon"));
        // Slutförd väckning tas bort.
        assert!(store.complete_wakeup(id, "daemon").unwrap());
        assert!(store.wakeup(id).unwrap().is_none());

        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn quota_safety_net_decision_covers_due_agent_wakeup_and_cap_of_three() {
        use sc_core::LimitWindow;
        use sc_core::wakeup::{MAX_CONSECUTIVE_AUTO_QUOTA, QuotaResumeOutcome};

        let store = Store::in_memory().unwrap();
        let now = 1_700_000_000;
        let exhausted = |resets_at: Option<i64>| {
            vec![LimitWindow {
                name: "5 hours".into(),
                used_percent: 100.0,
                resets_at,
            }]
        };

        let job = |auto_resume: bool| PendingQuotaSafety {
            provider: Provider::Claude,
            auto_resume,
            turn_limits: Vec::new(),
            model: None,
            attempts: 0,
            next_at: 0,
        };

        // Vanligt kvotfel utan agentväckning -> schemalägg reset + 60s.
        let id = Uuid::new_v4();
        assert_eq!(
            store.apply_quota_safety_net(id, &job(false), true, &exhausted(Some(now + 3600)), now),
            QuotaResumeOutcome::Scheduled(now + 3660)
        );
        let w = store.wakeup(id).unwrap().unwrap();
        assert_eq!(w.source, "quota");
        assert_eq!(w.wake_at, now + 3660);
        assert_eq!(store.auto_quota_streak(id), 0);

        // Agentväckning efter återställningen behålls oförändrad.
        store
            .set_wakeup(id, now + 4000, "agent later", "agent", now)
            .unwrap();
        assert_eq!(
            store.apply_quota_safety_net(id, &job(false), true, &exhausted(Some(now + 3600)), now),
            QuotaResumeOutcome::Scheduled(now + 4000)
        );
        let w = store.wakeup(id).unwrap().unwrap();
        assert_eq!(w.source, "agent");
        assert_eq!(w.note, "agent later");

        // Agentväckning före återställningen flyttas till reset + 60s med bevarad anteckning.
        store
            .set_wakeup(id, now + 1200, "agent earlier", "agent", now)
            .unwrap();
        assert_eq!(
            store.apply_quota_safety_net(id, &job(false), true, &exhausted(Some(now + 3600)), now),
            QuotaResumeOutcome::Scheduled(now + 3660)
        );
        let w = store.wakeup(id).unwrap().unwrap();
        assert_eq!(w.source, "quota");
        assert!(w.note.contains("agent earlier"), "{}", w.note);

        // Ett nytt kvotfel efter flytten behåller agentens anteckning, och att stänga av
        // inställningen avbokar den inte.
        assert_eq!(
            store.apply_quota_safety_net(id, &job(false), false, &exhausted(Some(now + 7200)), now),
            QuotaResumeOutcome::Scheduled(now + 7260)
        );
        let w = store.wakeup(id).unwrap().unwrap();
        assert_eq!(w.note.matches("Previous handover note:").count(), 1);
        assert!(w.note.ends_with("agent earlier"), "{}", w.note);
        assert!(!store.continue_turned_off(id).unwrap());
        assert!(store.wakeup(id).unwrap().is_some());

        // Ingen känd återställningstid utan agentväckning -> nya avläsningar, sedan ger vi upp.
        let id2 = Uuid::new_v4();
        let mut next = job(false);
        for delay in sc_core::wakeup::QUOTA_PROBE_DELAYS {
            assert_eq!(
                store.apply_quota_safety_net(id2, &next, true, &[], now),
                QuotaResumeOutcome::Retrying(now + delay)
            );
            next = store.pending_quota_safety(id2).unwrap().unwrap();
        }
        assert_eq!(
            store.apply_quota_safety_net(id2, &next, true, &[], now),
            QuotaResumeOutcome::NoResetTime
        );
        assert_eq!(store.pending_quota_safety(id2).unwrap(), None);
        assert!(store.wakeup(id2).unwrap().is_none());

        // Ingen känd återställningstid, men agentväckning som REDAN har förfallit -> Scheduled.
        store
            .set_wakeup(id2, now - 15, "already due", "agent", now - 60)
            .unwrap();
        assert_eq!(
            store.apply_quota_safety_net(id2, &job(false), true, &[], now),
            QuotaResumeOutcome::Scheduled(now - 15)
        );
        let w = store.wakeup(id2).unwrap().unwrap();
        assert_eq!(w.source, "agent");
        assert_eq!(w.wake_at, now - 15);

        // Taket på 3 på varandra följande automatiska kvotfel tar bort även en agentväckning.
        store
            .set_auto_quota_streak(id2, MAX_CONSECUTIVE_AUTO_QUOTA - 1)
            .unwrap();
        assert_eq!(
            store.apply_quota_safety_net(id2, &job(true), true, &[], now),
            QuotaResumeOutcome::LoopLimitReached
        );
        assert_eq!(store.auto_quota_streak(id2), MAX_CONSECUTIVE_AUTO_QUOTA);
        assert!(store.wakeup(id2).unwrap().is_none());

        // Även en framtida agentväckning tas bort när taket nås med känd återställningstid.
        store
            .set_wakeup(id2, now + 5000, "future agent", "agent", now)
            .unwrap();
        assert_eq!(
            store.apply_quota_safety_net(id2, &job(false), true, &exhausted(Some(now + 3600)), now),
            QuotaResumeOutcome::LoopLimitReached
        );
        assert!(store.wakeup(id2).unwrap().is_none());
    }

    #[test]
    fn continue_on_reset_off_and_on_while_stopped() {
        use sc_core::LimitWindow;
        use sc_core::wakeup::QuotaResumeOutcome;

        let store = Store::in_memory().unwrap();
        let (_, session) = sample(&store);
        let id = session.id;
        assert!(!session.continue_on_reset && !store.continue_default());
        store
            .update_session(id, |s| s.continue_on_reset = true)
            .unwrap();
        assert!(store.session(id).unwrap().unwrap().continue_on_reset);
        store.set_continue_default(true).unwrap();
        assert!(store.continue_default());

        let now = 1_700_000_000;
        let job = PendingQuotaSafety {
            provider: Provider::Antigravity,
            auto_resume: false,
            turn_limits: Vec::new(),
            model: None,
            attempts: 0,
            next_at: 0,
        };
        let window = |name: &str, reset: i64| LimitWindow {
            name: name.into(),
            used_percent: 100.0,
            resets_at: Some(reset),
        };
        let windows = [
            window("Gemini · 5 hours", now + 3600),
            window("Claude and GPT · Week", now + 3 * 86_400),
        ];
        // Inget stopp än.
        assert_eq!(store.continue_turned_on(id, now), None);
        // Av: inget schemaläggs. Bara Gemini-fönstret räknas för standardmodellen.
        assert_eq!(
            store.apply_quota_safety_net(id, &job, false, &windows, now),
            QuotaResumeOutcome::Off(Some(now + 3660))
        );
        assert!(store.wakeup(id).unwrap().is_none());
        // På: direkt till samma tid. Av igen: avbokad.
        assert_eq!(
            store.continue_turned_on(id, now),
            Some(QuotaResumeOutcome::Scheduled(now + 3660))
        );
        assert_eq!(store.wakeup(id).unwrap().unwrap().source, "quota");
        assert_eq!(store.continue_turned_on(id, now), None);
        assert!(store.continue_turned_off(id).unwrap());
        assert!(store.wakeup(id).unwrap().is_none());
        // Har återställningen redan varit startar den genast.
        assert_eq!(
            store.continue_turned_on(id, now + 7200),
            Some(QuotaResumeOutcome::Scheduled(now + 7200))
        );
        // Något har skickats sedan dess.
        store.cancel_wakeup(id).unwrap();
        store.clear_quota_state(id).unwrap();
        assert_eq!(store.continue_turned_on(id, now), None);
        // En väckning från resume_later rörs aldrig.
        store
            .set_wakeup(id, now + 60, "mine", "agent", now)
            .unwrap();
        assert!(!store.continue_turned_off(id).unwrap());
        assert!(store.wakeup(id).unwrap().is_some());

        // Utan känd tid läses kvoten av igen, även efter en omstart (sparat i databasen).
        store.cancel_wakeup(id).unwrap();
        assert_eq!(
            store.apply_quota_safety_net(id, &job, false, &[], now),
            QuotaResumeOutcome::Off(None)
        );
        assert_eq!(
            store.continue_turned_on(id, now),
            Some(QuotaResumeOutcome::Retrying(now))
        );
        let due = store.claim_due_quota_retries(now).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1.attempts, 1);
        assert!(store.claim_due_quota_retries(now).unwrap().is_empty());
    }

    #[test]
    fn phone_turn_flag_and_pending_quota_safety_round_trip_and_cleanup() {
        let store = Store::in_memory().unwrap();
        let (_, session) = sample(&store);
        let id = session.id;
        assert_eq!(store.last_turn_from_phone(id), None);
        store.set_last_turn_from_phone(id, true).unwrap();
        assert_eq!(store.last_turn_from_phone(id), Some(true));
        store.set_last_turn_from_phone(id, false).unwrap();
        assert_eq!(store.last_turn_from_phone(id), Some(false));

        let pending = PendingQuotaSafety {
            provider: Provider::Claude,
            auto_resume: true,
            turn_limits: vec![sc_core::LimitWindow {
                name: "5 hours".into(),
                used_percent: 100.0,
                resets_at: Some(2000),
            }],
            model: Some("opus".into()),
            attempts: 2,
            next_at: 1000,
        };
        store.set_pending_quota_safety(id, &pending).unwrap();
        assert_eq!(
            store.pending_quota_safety(id).unwrap(),
            Some(pending.clone())
        );
        assert_eq!(
            store.all_pending_quota_safety().unwrap(),
            vec![(id, pending)]
        );

        // Synkas aldrig.
        let changes = serde_json::to_string(&store.pending_changes().unwrap()).unwrap();
        assert!(!changes.contains("turn-from-phone"), "{changes}");
        assert!(!changes.contains("pending-quota-safety"), "{changes}");

        // Rensas när sessionen tas bort.
        store.delete_session(id).unwrap();
        assert_eq!(store.last_turn_from_phone(id), None);
        assert_eq!(store.pending_quota_safety(id).unwrap(), None);
    }

    fn sample_task(session_id: Uuid, status: RunStatus, created_at: i64) -> Task {
        Task {
            id: Uuid::new_v4(),
            session_id,
            provider: Provider::Codex,
            model: None,
            prompt: "do work".into(),
            workdir: "/tmp/repo".into(),
            worktree: None,
            status,
            result: String::new(),
            log: String::new(),
            created_at,
            updated_at: created_at,
        }
    }

    fn sample_request(task: &Task) -> TaskRequest {
        TaskRequest {
            task_id: task.id,
            spec: sc_core::protocol::RunSpec {
                continue_on_reset: None,
                session_id: task.session_id,
                provider: task.provider,
                model: task.model.clone(),
                workdir: task.workdir.clone(),
                prompt: task.prompt.clone(),
                resume: None,
                yolo: false,
                delegation: false,
                effort: None,
                instructions: None,
                edits_only: false,
                hidden: true,
                mode: RunMode::Manual,
                images: Vec::new(),
                attachments: Vec::new(),
                account: None,
            },
            trusted: false,
            timeout: std::time::Duration::from_secs(60),
        }
    }

    #[test]
    fn task_reports_migrate_safely_never_sync_and_clean_up_on_deletes() {
        let dir = std::env::temp_dir().join(format!("sc-report-mig-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.db");
        let (project_id, session_id) = {
            // Skapa en befintlig version 3-databas utan `task_reports`.
            let store = Store::open(&path).unwrap();
            let (p, s) = sample(&store);
            store
                .0
                .execute_batch(
                    "DROP TRIGGER IF EXISTS clear_task_report_on_task_delete;
                     DROP TABLE task_reports;",
                )
                .unwrap();
            (p.id, s.id)
        };
        let store = Store::open(&path).unwrap();
        assert!(store.session(session_id).unwrap().is_some());

        // `add_task_request` skapar både beställningen och rapportraden.
        let t1 = sample_task(session_id, RunStatus::Running, 10);
        store.upsert_task(&t1).unwrap();
        store.add_task_request(&sample_request(&t1)).unwrap();
        assert_eq!(store.active_task_requests(session_id).unwrap(), 1);
        assert_eq!(store.waiting_helpers(session_id).unwrap(), 1);

        // Rapportrader synkas aldrig.
        let pending = serde_json::to_string(&store.pending_changes().unwrap()).unwrap();
        assert!(!pending.contains("task_reports"), "{pending}");
        assert!(!pending.contains("retry_after"), "{pending}");

        // Tillbakadragen obekräftad beställning tar bort rapportraden också.
        assert!(store.withdraw_task_request(t1.id).unwrap());
        assert_eq!(store.active_task_requests(session_id).unwrap(), 0);
        assert_eq!(store.waiting_helpers(session_id).unwrap(), 0);

        // `mark_task_reported` och `clear_task_reports`.
        let t2 = sample_task(session_id, RunStatus::Running, 20);
        let t3 = sample_task(session_id, RunStatus::Running, 30);
        for t in [&t2, &t3] {
            store.upsert_task(t).unwrap();
            store.add_task_request(&sample_request(t)).unwrap();
        }
        assert_eq!(store.waiting_helpers(session_id).unwrap(), 2);
        store.mark_task_reported(t2.id).unwrap();
        assert_eq!(store.waiting_helpers(session_id).unwrap(), 1);
        store.clear_task_reports(session_id).unwrap();
        assert_eq!(store.waiting_helpers(session_id).unwrap(), 0);

        // Radering direkt i `tasks` tar bort rapportraden via trigger.
        let t4 = sample_task(session_id, RunStatus::Running, 40);
        store.upsert_task(&t4).unwrap();
        store.add_task_request(&sample_request(&t4)).unwrap();
        assert_eq!(store.waiting_helpers(session_id).unwrap(), 1);
        store
            .0
            .execute("DELETE FROM tasks WHERE id=?1", [t4.id.to_string()])
            .unwrap();
        let remaining: i64 = store
            .0
            .query_row(
                "SELECT COUNT(*) FROM task_reports WHERE task_id=?1",
                [t4.id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0);

        // Radering av sessionen städar bort rapportrader.
        let t5 = sample_task(session_id, RunStatus::Done, 50);
        store.upsert_task(&t5).unwrap();
        store.add_task_request(&sample_request(&t5)).unwrap();
        assert_eq!(store.due_task_reports(100).unwrap().len(), 1);
        store.delete_session(session_id).unwrap();
        assert!(store.due_task_reports(100).unwrap().is_empty());

        // Radering av projektet städar bort rapportrader för projektets chattar.
        let proj = store.project(project_id).unwrap().unwrap();
        let s2 = Session::new(&proj, Provider::Claude);
        store.upsert_session(&s2).unwrap();
        let t6 = sample_task(s2.id, RunStatus::Done, 60);
        store.upsert_task(&t6).unwrap();
        store.add_task_request(&sample_request(&t6)).unwrap();
        assert_eq!(store.due_task_reports(100).unwrap().len(), 1);
        store.delete_project(project_id).unwrap();
        let rows_left: i64 = store
            .0
            .query_row("SELECT COUNT(*) FROM task_reports", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows_left, 0);

        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn due_task_reports_rules_ordering_retry_and_orphans() {
        let store = Store::in_memory().unwrap();
        let (project, leader_a) = sample(&store);
        let leader_b = Session::new(&project, Provider::Codex);
        store.upsert_session(&leader_b).unwrap();

        // Ledare A: två körande uppgifter -> inte aktuell.
        let mut a_late = sample_task(leader_a.id, RunStatus::Running, 200);
        let mut a_early = sample_task(leader_a.id, RunStatus::Running, 100);
        for t in [&a_late, &a_early] {
            store.upsert_task(t).unwrap();
            store.add_task_request(&sample_request(t)).unwrap();
        }
        assert_eq!(store.waiting_helpers(leader_a.id).unwrap(), 2);
        assert!(store.due_task_reports(1000).unwrap().is_empty());

        // En klar (Done), en fortfarande kör -> fortfarande inte aktuell.
        a_late.status = RunStatus::Done;
        a_late.result = "late done".into();
        store.upsert_task(&a_late).unwrap();
        assert_eq!(store.waiting_helpers(leader_a.id).unwrap(), 1);
        assert!(store.due_task_reports(1000).unwrap().is_empty());

        // Båda klara (Done + Cancelled) -> aktuell, sorterad på created_at.
        a_early.status = RunStatus::Cancelled;
        a_early.result = "stopped".into();
        store.upsert_task(&a_early).unwrap();
        assert_eq!(store.waiting_helpers(leader_a.id).unwrap(), 0);
        let due = store.due_task_reports(1000).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0, leader_a.id);
        let ids: Vec<Uuid> = due[0].1.iter().map(|t| t.id).collect();
        assert_eq!(ids, [a_early.id, a_late.id]);

        // Misslyckat startförsök sätter retry_after och ökar attempts.
        assert_eq!(store.fail_task_reports(&ids, 1060).unwrap(), 1);
        assert!(store.due_task_reports(1059).unwrap().is_empty());
        assert_eq!(store.due_task_reports(1060).unwrap().len(), 1);
        assert_eq!(store.fail_task_reports(&ids, 1180).unwrap(), 2);
        assert!(store.due_task_reports(1179).unwrap().is_empty());
        assert_eq!(store.due_task_reports(1180).unwrap().len(), 1);

        // `complete_task_reports` tar bort raderna.
        store.complete_task_reports(&ids).unwrap();
        assert!(store.due_task_reports(2000).unwrap().is_empty());

        // Ledare B: en Done, en Error och en Running -> Error gör ledaren aktuell direkt
        // med alla avslutade uppgifter (inte den körande).
        let mut b_done = sample_task(leader_b.id, RunStatus::Done, 10);
        b_done.result = "ok".into();
        let mut b_err = sample_task(leader_b.id, RunStatus::Error, 20);
        b_err.result = "boom".into();
        let mut b_run = sample_task(leader_b.id, RunStatus::Running, 30);
        for t in [&b_done, &b_err, &b_run] {
            store.upsert_task(t).unwrap();
            store.add_task_request(&sample_request(t)).unwrap();
        }
        assert_eq!(store.waiting_helpers(leader_b.id).unwrap(), 1);
        let due = store.due_task_reports(1000).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0, leader_b.id);
        let b_ids: Vec<Uuid> = due[0].1.iter().map(|t| t.id).collect();
        assert_eq!(b_ids, [b_done.id, b_err.id]);

        // När b_done och b_err slutförts väntar b_run vidare tills den blir klar.
        store.complete_task_reports(&b_ids).unwrap();
        assert_eq!(store.waiting_helpers(leader_b.id).unwrap(), 1);
        assert!(store.due_task_reports(1000).unwrap().is_empty());
        b_run.status = RunStatus::Done;
        store.upsert_task(&b_run).unwrap();
        let due = store.due_task_reports(1000).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(
            due[0].1.iter().map(|t| t.id).collect::<Vec<_>>(),
            [b_run.id]
        );
        store.complete_task_reports(&[b_run.id]).unwrap();

        // Föräldralös rapportrad utan motsvarande rad i `tasks` rensas av `due_task_reports`.
        let ghost = sample_task(leader_a.id, RunStatus::Done, 50);
        store.add_task_request(&sample_request(&ghost)).unwrap();
        assert!(store.due_task_reports(1000).unwrap().is_empty());
        let leftover: i64 = store
            .0
            .query_row(
                "SELECT COUNT(*) FROM task_reports WHERE task_id=?1",
                [ghost.id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(leftover, 0);
    }

    #[test]
    fn created_by_persists_migrates_from_old_db_and_cannot_be_cleared() {
        let dir = std::env::temp_dir().join(format!("sc-store-created-by-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");

        // 1. Gammal databas utan `created_by`-kolumn migreras rent vid `Store::open`.
        let p_id = Uuid::new_v4();
        let old_id = Uuid::new_v4();
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.pragma_update(None, "user_version", 2).unwrap();
            c.execute(
                "INSERT INTO projects (id, name, path, target, updated_at, dirty)
                 VALUES (?1, 'repo', '/repo', 'local', 1, 0)",
                [p_id.to_string()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO sessions (id, project_id, title, leader, workdir, target, yolo,
                    remote_control, status, updated_at, dirty)
                 VALUES (?1, ?2, 'Old', 'claude', '/repo', 'local', 0, 0, 'idle', 1, 0)",
                params![old_id.to_string(), p_id.to_string()],
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.session(old_id).unwrap().unwrap().created_by, None);

        // 2. Spara en agent-skapad chatt; `created_by` överlever omstart och skrivs aldrig över med None.
        let project = store.project(p_id).unwrap().unwrap();
        let creator_id = Uuid::new_v4();
        let mut child = Session::new(&project, Provider::Claude);
        child.title = "Created".into();
        child.created_by = Some(creator_id);
        store.upsert_session(&child).unwrap();

        let mut cleared = child.clone();
        cleared.created_by = None;
        cleared.title = "Renamed".into();
        store.upsert_session(&cleared).unwrap();
        drop(store);

        let reopened = Store::open(&path).unwrap();
        let loaded = reopened.session(child.id).unwrap().unwrap();
        assert_eq!(loaded.title, "Renamed");
        assert_eq!(loaded.created_by, Some(creator_id));
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn task_report_snapshot_migrates_survives_follow_up_and_excludes_from_waiting() {
        let dir = std::env::temp_dir().join(format!("sc-report-snap-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");

        // 1. Gammal databas utan `status`/`result` på `task_reports` migreras vid `Store::open`.
        let leader_id = {
            let store = Store::open(&path).unwrap();
            let (_, session) = sample(&store);
            store
                .0
                .execute_batch(
                    "DROP TABLE task_reports;
                     CREATE TABLE task_reports (
                         task_id TEXT PRIMARY KEY,
                         session_id TEXT NOT NULL,
                         created_at INTEGER NOT NULL,
                         attempts INTEGER NOT NULL DEFAULT 0,
                         retry_after INTEGER NOT NULL DEFAULT 0
                     );",
                )
                .unwrap();
            session.id
        };
        let store = Store::open(&path).unwrap();

        // 2. Två hjälpagenter: t1 avslutar ledarens tur och får en följdfråga medan t2 kör.
        let mut t1 = sample_task(leader_id, RunStatus::Running, 100);
        let mut t2 = sample_task(leader_id, RunStatus::Running, 200);
        for t in [&t1, &t2] {
            store.upsert_task(t).unwrap();
            store.add_task_request(&sample_request(t)).unwrap();
        }
        assert_eq!(store.waiting_helpers(leader_id).unwrap(), 2);
        assert_eq!(
            store.waiting_helper_counts().unwrap().get(&leader_id),
            Some(&2)
        );

        t1.status = RunStatus::Done;
        t1.result = "leader answer".into();
        t1.updated_at += 1;
        store.finish_leader_task(&t1).unwrap();
        assert_eq!(
            store.task_report_snapshot(t1.id).unwrap(),
            Some((RunStatus::Done, "leader answer".into()))
        );

        // Användarens följdfråga sätter t1 tillbaka till Running och tömmer tasks.result.
        let follow = store.start_follow_up_task(t1.id).unwrap().unwrap();
        assert_eq!(follow.status, RunStatus::Running);
        assert_eq!(follow.result, "");
        // t1 har sparat snapshot: bara t2 räknas som väntande, men båda syns i task_counts.
        assert_eq!(store.waiting_helpers(leader_id).unwrap(), 1);
        assert_eq!(
            store.waiting_helper_counts().unwrap().get(&leader_id),
            Some(&1)
        );
        assert_eq!(store.task_counts().unwrap().get(&leader_id), Some(&(2, 2)));
        assert!(store.due_task_reports(1000).unwrap().is_empty());

        // När t2 blir klar blockerar INTE t1:s pågående följdfråga leveransen, och ledaren
        // får t1:s sparade svar.
        t2.status = RunStatus::Done;
        t2.result = "sibling answer".into();
        t2.updated_at += 1;
        store.finish_leader_task(&t2).unwrap();
        assert_eq!(store.waiting_helpers(leader_id).unwrap(), 0);
        assert!(
            !store
                .waiting_helper_counts()
                .unwrap()
                .contains_key(&leader_id)
        );
        let due = store.due_task_reports(1000).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0, leader_id);
        assert_eq!(due[0].1.len(), 2);
        assert_eq!(due[0].1[0].id, t1.id);
        assert_eq!(due[0].1[0].status, RunStatus::Done);
        assert_eq!(due[0].1[0].result, "leader answer");
        assert_eq!(due[0].1[1].id, t2.id);
        assert_eq!(due[0].1[1].result, "sibling answer");

        // Även om följdfrågan avslutas med ett annat resultat behåller rapporten ledarens svar.
        let mut follow_done = store.task(t1.id).unwrap().unwrap();
        follow_done.status = RunStatus::Error;
        follow_done.result = "follow-up failed".into();
        follow_done.updated_at += 1;
        store.upsert_task(&follow_done).unwrap();
        let due = store.due_task_reports(1000).unwrap();
        assert_eq!(due[0].1[0].status, RunStatus::Done);
        assert_eq!(due[0].1[0].result, "leader answer");

        // Rapporterad uppgift med ny följdfråga räknas inte i waiting_helpers / waiting_helper_counts.
        store.complete_task_reports(&[t1.id, t2.id]).unwrap();
        store.start_follow_up_task(t2.id).unwrap();
        assert_eq!(store.waiting_helpers(leader_id).unwrap(), 0);
        assert!(store.waiting_helper_counts().unwrap().is_empty());
        assert_eq!(store.task_counts().unwrap().get(&leader_id), Some(&(2, 1)));

        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

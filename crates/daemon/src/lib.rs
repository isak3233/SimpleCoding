//! `simplecoding-daemon`: kör agenter på en VM åt appen.
//!
//! WebSocket på `127.0.0.1:7879/ws` med `Authorization: Bearer <token>` (SPEC avsnitt 9).
//! Daemonen äger processerna och sparar varje händelse med ett löpnummer per session,
//! så att appen kan stängas och sedan fortsätta med `attach`.

use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::{StatusCode, header::AUTHORIZATION};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::{Router, routing::get};
use rusqlite::{Connection, params};
use sc_adapters::process::{RunHandle, RunOutput};
use sc_core::protocol::{ClientMsg, RunSpec, ServerMsg, SessionInfo};
use sc_core::{AgentEvent, Project, RunMode, RunStatus, Session, Target};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

mod chat_link;
mod folders;
mod helpers;
mod models;
mod push;
mod queue;
mod relay;
mod rules;
mod update;
mod usage;
mod wakeups;
mod workflows;

/// Jämför utan att avbryta vid första avvikande byte.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

pub fn authorized(header: Option<&str>, token: &str) -> bool {
    header
        .and_then(|h| h.strip_prefix("Bearer "))
        .is_some_and(|given| same(given.as_bytes(), token.as_bytes()))
}

/// Cachad sammanfattning av senaste turen i `EventLog` för billig `unanswered_since`.
#[derive(Clone, Copy)]
struct TurnState {
    seq: u64,
    question_at: Option<i64>,
    done_at: Option<i64>,
}

/// Händelselogg i SQLite: (session, seq) → JSON.
struct EventLog(Connection, std::cell::RefCell<HashMap<Uuid, TurnState>>);

impl EventLog {
    fn open(path: &Path) -> rusqlite::Result<EventLog> {
        sc_core::private::database(path);
        let c = Connection::open(path)?;
        c.busy_timeout(std::time::Duration::from_secs(10))?;
        c.pragma_update(None, "journal_mode", "WAL")?;
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS events (
                session_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                json TEXT NOT NULL,
                PRIMARY KEY (session_id, seq)
            );
            CREATE TABLE IF NOT EXISTS sessions (
                session_id TEXT PRIMARY KEY, workdir TEXT NOT NULL, provider TEXT NOT NULL,
                model TEXT, title TEXT NOT NULL, yolo INTEGER NOT NULL,
                updated_at INTEGER NOT NULL, conversation_id TEXT
            );",
        )?;
        if !c.column_exists(None, "events", "created_at")? {
            c.execute_batch("ALTER TABLE events ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0")?;
        }
        if !c.column_exists(None, "events", "usage_provider")? {
            c.execute_batch("ALTER TABLE events ADD COLUMN usage_provider TEXT")?;
        }
        c.execute_batch(
            "CREATE INDEX IF NOT EXISTS usage_events ON events(usage_provider, created_at)
                         WHERE usage_provider IS NOT NULL",
        )?;
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS queues(session_id TEXT PRIMARY KEY,items TEXT NOT NULL)",
        )?;
        if !c.column_exists(None, "sessions", "template")? {
            c.execute_batch("ALTER TABLE sessions ADD COLUMN template TEXT")?;
        }
        if !c.column_exists(None, "sessions", "paused")? {
            c.execute_batch("ALTER TABLE sessions ADD COLUMN paused INTEGER NOT NULL DEFAULT 0")?;
        }
        if !c.column_exists(None, "sessions", "archived")? {
            c.execute_batch("ALTER TABLE sessions ADD COLUMN archived INTEGER NOT NULL DEFAULT 0")?;
        }
        if !c.column_exists(None, "sessions", "archived_at")? {
            c.execute_batch("ALTER TABLE sessions ADD COLUMN archived_at INTEGER")?;
        }
        if !c.column_exists(None, "sessions", "deleted_at")? {
            c.execute_batch("ALTER TABLE sessions ADD COLUMN deleted_at INTEGER")?;
        }
        // Satt för hjälpagenters chattar, som inte är med i chattlistan.
        if !c.column_exists(None, "sessions", "parent")? {
            c.execute_batch("ALTER TABLE sessions ADD COLUMN parent TEXT")?;
        }
        // Ledarchatten som skapade denna vanliga chat via `create_chat`.
        if !c.column_exists(None, "sessions", "created_by")? {
            c.execute_batch("ALTER TABLE sessions ADD COLUMN created_by TEXT")?;
        }
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS received(id TEXT PRIMARY KEY, session_id TEXT NOT NULL)",
        )?;
        c.execute_batch("CREATE TABLE IF NOT EXISTS update_resume(id INTEGER PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS update_starts(session_id TEXT PRIMARY KEY, spec TEXT NOT NULL)")?;
        c.execute_batch(push::TABLE)?;
        Ok(EventLog(c, Default::default()))
    }

    fn record_start(&self, run: &RunSpec) -> rusqlite::Result<()> {
        self.record_start_inner(run, true, None, None)
    }

    fn record_start_inner(
        &self,
        run: &RunSpec,
        unpause: bool,
        title_override: Option<&str>,
        created_by: Option<Uuid>,
    ) -> rusqlite::Result<()> {
        let mut template = run.clone();
        template.prompt.clear();
        let title: String = match title_override.filter(|t| !t.trim().is_empty()) {
            Some(t) => t.to_string(),
            None => run
                .prompt
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(80)
                .collect(),
        };
        self.0.execute(
            "INSERT INTO sessions (session_id, workdir, provider, model, title, yolo, updated_at,template,conversation_id,created_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, unixepoch(),?7,?8,?10)
             ON CONFLICT(session_id) DO UPDATE SET workdir=excluded.workdir,
             provider=excluded.provider, model=excluded.model, yolo=excluded.yolo,
             updated_at=excluded.updated_at,template=excluded.template,
             paused=CASE WHEN ?9 THEN 0 ELSE sessions.paused END,
             archived_at=CASE WHEN sessions.archived=1 THEN unixepoch() ELSE sessions.archived_at END,
             archived=0,conversation_id=excluded.conversation_id,
             created_by=COALESCE(sessions.created_by, excluded.created_by)",
            params![
                run.session_id.to_string(),
                run.workdir,
                run.provider.id(),
                run.model,
                title,
                run.yolo,
                serde_json::to_string(&template).unwrap(),
                run.resume,
                unpause,
                created_by.map(|id| id.to_string()),
            ],
        )?;
        Ok(())
    }

    fn set_parent(&self, session_id: Uuid, parent: Uuid) -> rusqlite::Result<usize> {
        self.0.execute(
            "UPDATE sessions SET parent=?1 WHERE session_id=?2",
            params![parent.to_string(), session_id.to_string()],
        )
    }

    fn set_archived(&self, session_id: Uuid, archived: bool) -> rusqlite::Result<usize> {
        self.0.execute(
            "UPDATE sessions SET archived=?1, archived_at=unixepoch() WHERE session_id=?2",
            params![archived, session_id.to_string()],
        )
    }

    fn is_deleted(&self, session_id: Uuid) -> bool {
        self.0
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id=? AND deleted_at IS NOT NULL)",
                [session_id.to_string()],
                |r| r.get(0),
            )
            .unwrap_or(false)
    }

    fn is_helper(&self, session_id: Uuid) -> bool {
        self.0
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id=? AND parent IS NOT NULL)",
                [session_id.to_string()],
                |r| r.get(0),
            )
            .unwrap_or(false)
    }

    /// Lämnar en gravsten, även för en chat som inte setts här. `erase` tar också bort
    /// historiken, även sido- och sammanfattningschattarnas.
    fn delete(&self, session_id: Uuid, erase: bool) -> rusqlite::Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO sessions (session_id,workdir,provider,title,yolo,updated_at,deleted_at)
             VALUES (?1,'','claude','',0,unixepoch(),unixepoch())
             ON CONFLICT(session_id) DO UPDATE SET deleted_at=COALESCE(deleted_at,unixepoch())",
            [session_id.to_string()],
        )?;
        let ids = [
            session_id.to_string(),
            sc_core::side::side_id(session_id).to_string(),
        ];
        tx.execute(
            "DELETE FROM queues WHERE session_id IN (?1,?2)",
            ids.clone(),
        )?;
        tx.execute(
            "DELETE FROM update_starts WHERE session_id IN (?1,?2,?3)",
            params![
                ids[0],
                ids[1],
                sc_core::summary::summary_id(session_id).to_string()
            ],
        )?;
        tx.execute("DELETE FROM received WHERE session_id IN (?1,?2)", ids)?;
        if erase {
            let side = sc_core::side::side_id(session_id).to_string();
            let summary = sc_core::summary::summary_id(session_id).to_string();
            // Gravstenar även för sido- och sammanfattningschatten, så att sena händelser
            // inte sparas. `parent` och tom mapp håller dem utanför `deleted`.
            for id in [&side, &summary] {
                tx.execute(
                    "INSERT INTO sessions (session_id,workdir,provider,title,yolo,updated_at,deleted_at,parent)
                     VALUES (?1,'','claude','',0,unixepoch(),unixepoch(),?2)
                     ON CONFLICT(session_id) DO UPDATE SET deleted_at=COALESCE(deleted_at,unixepoch())",
                    params![id, session_id.to_string()],
                )?;
            }
            tx.execute(
                "DELETE FROM events WHERE session_id IN (?1,?2,?3)",
                params![session_id.to_string(), side, summary],
            )?;
        }
        tx.commit()
    }

    /// Senast borttagna först.
    fn deleted(&self) -> anyhow::Result<Vec<Uuid>> {
        let mut stmt = self.0.prepare(
            "SELECT session_id FROM sessions WHERE deleted_at IS NOT NULL
             AND NOT (parent IS NOT NULL AND workdir='')
             ORDER BY deleted_at DESC, rowid DESC LIMIT 500",
        )?;
        let ids = stmt.query_map([], |r| r.get::<_, String>(0))?;
        ids.map(|id| Ok(Uuid::parse_str(&id?)?)).collect()
    }

    /// En rad ur `sessions`. `yolo` är chattens inställning, inte den pågående turens.
    fn session_from_row(
        row: &rusqlite::Row<'_>,
        runs: &HashMap<Uuid, Run>,
    ) -> anyhow::Result<SessionInfo> {
        let session_id = Uuid::parse_str(&row.get::<_, String>(0)?)?;
        let provider = sc_core::Provider::from_id(&row.get::<_, String>(2)?)
            .ok_or_else(|| anyhow::anyhow!("Unknown provider for {session_id}"))?;
        let template = row
            .get::<_, Option<String>>(11)?
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
        let field = |name| template.as_ref().and_then(|t| t[name].as_str());
        Ok(SessionInfo {
            created_by: row
                .get::<_, Option<String>>(12)?
                .and_then(|s| Uuid::parse_str(&s).ok()),
            needs_approval: runs
                .get(&session_id)
                .is_some_and(|r| r.handle.needs_approval()),
            session_id,
            workdir: row.get(1)?,
            provider,
            model: row.get(3)?,
            title: row.get(4)?,
            yolo: row.get(5)?,
            mode: field("mode").map(RunMode::from_id).unwrap_or_default(),
            continue_on_reset: Some(
                template
                    .as_ref()
                    .is_some_and(|t| t["continue_on_reset"] == true),
            ),
            wakeup_at: None,
            account: field("account")
                .map(str::trim)
                .filter(|a| !a.is_empty())
                .map(Into::into),
            effort: field("effort").map(Into::into),
            workflow: None,
            used_model: None,
            used_effort: None,
            updated_at: row.get(6)?,
            conversation_id: row.get(7)?,
            archived: row.get(8)?,
            archived_at: row
                .get::<_, Option<i64>>(9)?
                .and_then(|t| u64::try_from(t).ok()),
            last_seq: row.get::<_, i64>(10)?.try_into()?,
            running: runs.contains_key(&session_id),
            helper_total: 0,
            helper_running: 0,
            helper_active: 0,
        })
    }

    /// En chat som andra chattar får nå: inte borttagen och inte en hjälpagents.
    fn session(
        &self,
        session_id: Uuid,
        runs: &HashMap<Uuid, Run>,
    ) -> anyhow::Result<Option<SessionInfo>> {
        let mut stmt = self.0.prepare(
            "SELECT session_id, workdir, provider, model, title, yolo, updated_at, conversation_id, archived, archived_at,
             (SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id=s.session_id),
             template, created_by
             FROM sessions s WHERE session_id=?1 AND deleted_at IS NULL AND parent IS NULL",
        )?;
        let mut rows = stmt.query([session_id.to_string()])?;
        rows.next()?
            .map(|row| Self::session_from_row(row, runs))
            .transpose()
    }

    fn sessions(&self, runs: &HashMap<Uuid, Run>) -> anyhow::Result<Vec<SessionInfo>> {
        let mut stmt = self.0.prepare(
            "SELECT session_id, workdir, provider, model, title, yolo, updated_at, conversation_id, archived, archived_at,
             (SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id=s.session_id),
             template, created_by
             FROM sessions s WHERE deleted_at IS NULL AND parent IS NULL
             ORDER BY updated_at DESC, rowid DESC",
        )?;
        let mut rows = stmt.query([])?;
        let mut sessions = Vec::new();
        while let Some(row) = rows.next()? {
            sessions.push(Self::session_from_row(row, runs)?);
        }
        Ok(sessions)
    }

    fn last_seq(&self, session: Uuid) -> u64 {
        self.0
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id = ?1",
                [session.to_string()],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0) as u64
    }

    fn append(&self, session: Uuid, seq: u64, provider: sc_core::Provider, msg: &ServerMsg) {
        match msg {
            ServerMsg::Event {
                event: AgentEvent::Started { conversation_id },
                ..
            } if !conversation_id.is_empty() => {
                let _ = self.0.execute(
                    "UPDATE sessions SET conversation_id=?1 WHERE session_id=?2",
                    params![conversation_id, session.to_string()],
                );
            }
            ServerMsg::Done { .. } => {
                let _ = self.0.execute(
                    "UPDATE sessions SET updated_at=unixepoch() WHERE session_id=?1",
                    [session.to_string()],
                );
            }
            _ => {}
        }
        let usage_provider = match msg {
            // Ett extra kontos kvot får inte bli ihågkommen som den vanliga inloggningens.
            ServerMsg::Event {
                event: AgentEvent::Limits { .. },
                ..
            } if self.account(session).is_some() => None,
            ServerMsg::Event {
                event: AgentEvent::Limits { .. } | AgentEvent::Usage { .. },
                ..
            } => Some(provider.id()),
            _ => None,
        };
        let _ = self.0.execute(
            "INSERT OR REPLACE INTO events (session_id, seq, json, created_at, usage_provider)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                session.to_string(),
                seq as i64,
                serde_json::to_string(msg).unwrap_or_default(),
                match msg {
                    ServerMsg::Event { at, .. } | ServerMsg::Done { at, .. } => *at,
                    _ => sc_core::now(),
                },
                usage_provider
            ],
        );
    }

    /// Det extra konto chatten kör på; `None` för den vanliga inloggningen.
    fn account(&self, session: Uuid) -> Option<String> {
        let spec = self.template(session).ok().flatten()?;
        spec.account
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
    }

    /// Läser och cachar `(question_at, done_at)` efter senaste `User`-händelsen.
    fn last_turn_state(&self, session: Uuid, last_seq: u64) -> (Option<i64>, Option<i64>) {
        if let Some(&state) = self.1.borrow().get(&session)
            && state.seq == last_seq
        {
            return (state.question_at, state.done_at);
        }
        let mut question_at = None;
        let mut done_at = None;
        let mut saw_done = false;
        let mut saw_text = false;
        let mut delta_at = None;
        let mut deltas: Vec<String> = Vec::new();
        if let Ok(mut q) = self.0.prepare(
            "SELECT json, created_at FROM events WHERE session_id = ?1 ORDER BY seq DESC LIMIT 2000",
        ) && let Ok(rows) = q.query_map([session.to_string()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        }) {
            for (json, created_at) in rows.flatten() {
                let Ok(msg) = serde_json::from_str::<ServerMsg>(&json) else {
                    continue;
                };
                match msg {
                    ServerMsg::Done { status, .. } => {
                        if !saw_done {
                            saw_done = true;
                            if status == RunStatus::Done {
                                done_at = Some(created_at);
                            }
                        }
                    }
                    ServerMsg::Event {
                        event: AgentEvent::User { .. },
                        ..
                    } => break,
                    ServerMsg::Event {
                        event: AgentEvent::Text { text },
                        ..
                    } if !saw_text && deltas.is_empty() => {
                        saw_text = true;
                        if text.contains("```questions") {
                            question_at = Some(created_at);
                        }
                        break;
                    }
                    ServerMsg::Event {
                        event: AgentEvent::TextDelta { text },
                        ..
                    } if !saw_text => {
                        delta_at.get_or_insert(created_at);
                        deltas.push(text);
                    }
                    ServerMsg::Event {
                        event: AgentEvent::ToolCall { .. },
                        ..
                    } if !deltas.is_empty() => break,
                    _ => {}
                }
            }
        }
        if !saw_text && !deltas.is_empty() {
            deltas.reverse();
            let answer = deltas.concat();
            if answer.contains("```questions") {
                question_at = delta_at;
            }
        }
        self.1.borrow_mut().insert(
            session,
            TurnState {
                seq: last_seq,
                question_at,
                done_at,
            },
        );
        (question_at, done_at)
    }

    /// När chattens senaste svar ställde frågor, eller gav en färdig Antigravity-plan som
    /// väntar på användaren (Unix-sekunder).
    fn unanswered_since(&self, session: Uuid) -> Option<i64> {
        let last = self
            .0
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id=?1",
                [session.to_string()],
                |r| r.get::<_, i64>(0),
            )
            .ok()?
            .max(0) as u64;
        if last == 0 {
            return None;
        }
        let (question_at, done_at) = self.last_turn_state(session, last);
        if question_at.is_some() {
            return question_at;
        }
        if done_at.is_some()
            && self
                .template(session)
                .ok()
                .flatten()
                .is_some_and(|t| t.provider != sc_core::Provider::Claude && t.mode == RunMode::Plan)
        {
            return done_at;
        }
        None
    }

    fn after(&self, session: Uuid, after: u64) -> Vec<ServerMsg> {
        let Ok(mut q) = self.0.prepare(
            "SELECT json, created_at FROM events WHERE session_id = ?1 AND seq > ?2 ORDER BY seq",
        ) else {
            return Vec::new();
        };
        q.query_map(params![session.to_string(), after as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map(|rows| {
            rows.flatten()
                .filter_map(|(json, created_at)| {
                    let mut msg = serde_json::from_str(&json).ok()?;
                    // Older rows stored the time only in the SQLite column.
                    if let ServerMsg::Event { at, .. } | ServerMsg::Done { at, .. } = &mut msg {
                        *at = created_at;
                    }
                    Some(msg)
                })
                .collect()
        })
        .unwrap_or_default()
    }
}

/// Vilken sorts start som körs i `start_locked_inner`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum TurnKind {
    #[default]
    Normal,
    Wakeup,
    HelperReport,
}

#[derive(Default)]
struct StartOptions {
    ordered: Option<bool>,
    kind: TurnKind,
    title: Option<String>,
    created_by: Option<Uuid>,
    restrict_approvals: bool,
    notify_sessions: bool,
    /// Vem som skrev turens första inlägg. `None`: användaren.
    sender: Option<sc_core::Sender>,
}

struct Run {
    handle: RunHandle,
    provider: sc_core::Provider,
    restart: Option<Uuid>,
    /// Läget turen körs i. `Plan` blir `Manual` när planen godkänts.
    mode: RunMode,
    /// Turen körs med Full access.
    yolo: bool,
    /// `/compact`: det som lades in i turen skulle försvinna med den.
    compact: bool,
    /// Startades turen automatiskt av en schemalagd väckning?
    auto_resume: bool,
    /// Token som tillhör just denna pågående tur på chat-bryggan.
    bridge_token: Option<String>,
    /// Turen startades med telefonbegränsning (ingen Auto, inget ärvt Always allow).
    restrict_approvals: bool,
}

pub struct Daemon {
    updater: update::Updater,
    relay: Mutex<relay::Hub>,
    chat_link: chat_link::ChatLink,
    agy_models: Mutex<
        Option<(
            std::time::Instant,
            sc_core::models::Models,
            sc_core::models::ModelEfforts,
        )>,
    >,
    log: Mutex<EventLog>,
    usage: usage::State,
    /// Appens databasformat, så att MCP-servern kan spara uppgifter här.
    db_path: PathBuf,
    runs: Mutex<HashMap<Uuid, Run>>,
    /// Hjälpagenternas pågående turer. Låses efter `runs`.
    helpers: Mutex<HashMap<Uuid, sc_mcp::host::HelperTurn>>,
    seqs: Mutex<HashMap<Uuid, u64>>,
    /// Ökas vid användaringripande/stopp så att en pågående kvotläsning inte skriver över det.
    wakeup_gen: Mutex<HashMap<Uuid, u64>>,
    tx: broadcast::Sender<ServerMsg>,
    /// Programmet som startas som MCP-server (`<exe> mcp`). `None` = ingen delegering.
    mcp_exe: Option<PathBuf>,
    stopping: AtomicBool,
    push: Arc<push::Push>,
}

impl Daemon {
    pub fn new(data_dir: &Path, mcp_exe: Option<PathBuf>) -> anyhow::Result<Arc<Daemon>> {
        sc_core::private::own_dir(data_dir)?;
        let db_path = data_dir.join("simplecoding.db");
        if db_path.exists()
            && let Ok(store) = sc_store::Store::open(&db_path)
        {
            let _ = store.fail_all_running_tasks(helpers::RESTARTED_HELPER);
            let _ = store.remove_task_requests(None);
            let _ = store.release_claimed_wakeups(wakeups::HOST);
        }
        let (tx, _) = broadcast::channel(4096);
        let delegates = mcp_exe.is_some();
        let (chat_link, listener) = chat_link::ChatLink::new()?;
        let pending_handle = chat_link.pending_computer_handle();
        let mut hub = relay::Hub::default();
        hub.set_on_computer_offline(move |computer_id| {
            chat_link::fail_computer_pending(
                &pending_handle,
                computer_id,
                "Computer disconnected.",
            );
        });
        let daemon = Arc::new(Daemon {
            updater: update::Updater::new(data_dir),
            relay: Mutex::new(hub),
            chat_link,
            agy_models: Default::default(),
            log: Mutex::new(EventLog::open(&data_dir.join("events.db"))?),
            usage: Default::default(),
            db_path,
            runs: Mutex::new(HashMap::new()),
            helpers: Default::default(),
            seqs: Mutex::new(HashMap::new()),
            wakeup_gen: Default::default(),
            tx,
            mcp_exe,
            stopping: Default::default(),
            push: Arc::new(push::Push::new(data_dir.join("firebase"))),
        });
        helpers::serve(Arc::downgrade(&daemon), delegates);
        chat_link::ChatLink::start_accept_thread(&daemon, listener);
        Ok(daemon)
    }

    /// Sparar och sänder ett meddelande med nästa löpnummer.
    fn emit(
        &self,
        session: Uuid,
        provider: sc_core::Provider,
        make: impl FnOnce(u64) -> ServerMsg,
    ) {
        // Injection and stdout can race. Keep allocation, storage and broadcast
        // in one critical section so followers never skip an earlier event.
        let mut seqs = self.seqs.lock().unwrap();
        let cursor = seqs
            .entry(session)
            .or_insert_with(|| self.log.lock().unwrap().last_seq(session));
        *cursor += 1;
        let seq = *cursor;
        let msg = make(seq);
        {
            let log = self.log.lock().unwrap();
            // Sena händelser får inte väcka en borttagen chat.
            if log.is_deleted(session) {
                return;
            }
            log.append(session, seq, provider, &msg);
        }
        self.chat_link.notify_server_msg(&msg);
        let _ = self.tx.send(msg);
    }

    pub fn running(&self) -> Vec<Uuid> {
        self.runs.lock().unwrap().keys().copied().collect()
    }

    /// Ser till att sessionen finns i daemonens databas (uppgifter refererar till den).
    fn ensure_session(&self, run: &RunSpec) -> anyhow::Result<()> {
        let store = sc_store::Store::open(&self.db_path)?;
        if store.session(run.session_id)?.is_some() {
            return Ok(());
        }
        let mut project = Project::new(&run.workdir, Target::Local);
        project.id = Uuid::new_v5(&Uuid::NAMESPACE_URL, run.workdir.as_bytes());
        store.upsert_project(&project)?;
        let mut session = Session::new(&project, run.provider);
        session.id = run.session_id;
        store.upsert_session(&session)?;
        Ok(())
    }

    pub fn start(self: &Arc<Self>, run: RunSpec) -> Result<(), String> {
        let id = run.session_id;
        let is_user_main = !run.edits_only && !run.hidden;
        let mut runs = self.runs.lock().unwrap();
        if is_user_main {
            self.user_intervened(id);
        }
        if self.updater.restarting() {
            return self.defer_start(&run).map_err(|e| e.to_string());
        }
        self.start_locked(run, &mut runs, None)?;
        if let Err(e) = self.hand_over_queued(&runs, id) {
            eprintln!("Queue: {e}");
        }
        Ok(())
    }
    /// `ordered`: ledarens beställning av en hjälpagent, med ledarens förtroende för mappen.
    fn start_locked(
        self: &Arc<Self>,
        run: RunSpec,
        runs: &mut HashMap<Uuid, Run>,
        ordered: Option<bool>,
    ) -> Result<(), String> {
        self.start_locked_inner(run, runs, ordered, TurnKind::Normal)
    }

    fn start_locked_inner(
        self: &Arc<Self>,
        run: RunSpec,
        runs: &mut HashMap<Uuid, Run>,
        ordered: Option<bool>,
        kind: TurnKind,
    ) -> Result<(), String> {
        self.start_locked_with(
            run,
            runs,
            StartOptions {
                ordered,
                kind,
                ..Default::default()
            },
        )
    }

    fn start_locked_with(
        self: &Arc<Self>,
        mut run: RunSpec,
        runs: &mut HashMap<Uuid, Run>,
        opts: StartOptions,
    ) -> Result<(), String> {
        let id = run.session_id;
        if self.updater.restarting() {
            return Err("VM service restarting".into());
        }
        if runs.contains_key(&id) {
            return Err("Session is already running.".into());
        }
        if self.log.lock().unwrap().is_deleted(id) {
            return Err(DELETED.into());
        }
        if opts.restrict_approvals && run.mode == RunMode::Auto {
            run.mode = RunMode::Manual;
        }
        // Normalize standalone chats (outside any project) to a dedicated folder.
        let is_standalone = run.workdir.trim().is_empty() || run.workdir.trim() == "standalone";
        if is_standalone {
            let dir = self
                .db_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("standalone");
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("Could not create standalone dir: {e}"))?;
            run.workdir = dir.display().to_string();
        } else if !run.hidden && !run.edits_only {
            sc_core::notes::ensure_project_files(Path::new(&run.workdir));
        }
        if !run.attachments.is_empty() {
            let saved = sc_core::attachments::save_attachments(id, &run.attachments)?;
            for path in saved {
                run.images.push(path.display().to_string());
            }
            run.attachments.clear();
        }
        let store = sc_store::Store::open(&self.db_path).map_err(|e| e.to_string())?;
        // Utan besked behålls chattens val. En ny chat får det senaste valet.
        if run.continue_on_reset.is_none() && !run.edits_only && !run.hidden {
            run.continue_on_reset = match self.log.lock().unwrap().template(id) {
                Ok(Some(saved)) => saved.continue_on_reset,
                _ => Some(store.continue_default()),
            };
        }
        // Varje ny vanlig tur eller väckning avslutar ett tidigare kvotstopp; en
        // hjälparrapport rör inte kvotläget.
        if !run.edits_only && !run.hidden && opts.kind != TurnKind::HelperReport {
            let _ = store.clear_quota_state(id);
        }
        // Det användaren skrev, även om agenten får med uppgiften också.
        let shown = run.prompt.clone();
        let sender = opts.sender.clone().unwrap_or(sc_core::Sender::User);
        let helper = self.helper_turn(&store, &mut run)?;
        let parent = helper.as_ref().map(|t| t.session_id);
        let trusted = opts.ordered.unwrap_or_else(|| {
            store.folder_trusted(&run.workdir)
                || helper
                    .as_ref()
                    .is_some_and(|t| store.folder_trusted(&t.workdir))
        });
        let mut bridge_token: Option<String> = None;
        let mcp = match (&self.mcp_exe, run.delegation) {
            (Some(exe), true) => {
                self.ensure_session(&run).map_err(|e| e.to_string())?;
                let token = self.chat_link.mint_token(run.session_id, run.yolo);
                let addr = self.chat_link.addr();
                match sc_mcp::server_for_with_bridge(
                    &run,
                    trusted,
                    exe,
                    &["mcp"],
                    &self.db_path,
                    Some((addr, &token)),
                ) {
                    Ok(server) => {
                        bridge_token = Some(token);
                        Some(server)
                    }
                    Err(_) => {
                        self.chat_link.revoke_token(&token);
                        None
                    }
                }
            }
            _ => None,
        };
        let provider = run.provider;
        let mode = run.mode;
        let yolo = run.yolo;
        let side = run.edits_only;
        let main = !run.edits_only && !run.hidden;
        let main_chat = main && parent.is_none();
        let compact = run.prompt.ends_with(sc_core::queue::COMPACT_PROMPT);
        let mut reply = String::new();
        let mut quota = false;
        let mut quota_gen: Option<u64> = None;
        let mut turn_limits: Vec<sc_core::LimitWindow> = Vec::new();
        // Modellen turen faktiskt körde på, för kvotfönstren per modell.
        let mut turn_model = run.model.clone();
        let turn_workdir = run.workdir.clone();
        let mut sent_md_images = std::collections::HashSet::<PathBuf>::new();
        // Antigravity och Codex frågar inte om planen: en klar tur i plan-läge är en färdig plan.
        let planning = run.provider != sc_core::Provider::Claude && run.mode == RunMode::Plan;
        let me = self.clone();
        let exit_token = bridge_token.clone();
        // Processen kan svara direkt. Vänta på registrering och User före första utdata.
        let (ready, wait) = std::sync::mpsc::channel();
        let mut registered = false;
        let mut permissions = sc_adapters::process::Permissions {
            allowed: if opts.restrict_approvals {
                Vec::new()
            } else {
                store.allowed_tools(id)
            },
            trusted,
            ..Default::default()
        };
        if cfg!(test) {
            permissions.timeout = std::time::Duration::from_secs(2);
            permissions.plan_timeout = permissions.timeout;
            permissions.echo_timeout = permissions.timeout;
        }
        let recorder = helper.and_then(|_| self.store());
        let spawned = sc_adapters::spawn_turn(permissions, &run, mcp, move |out| {
            if !registered {
                if wait.recv().is_err() {
                    return;
                }
                registered = true;
            }
            // Ledarens tur i en hjälpagent kan inte fråga användaren om lov.
            let mut ask_leader = None;
            if let Some(store) = &recorder
                && !matches!(out, RunOutput::Exit(_))
                && let Some(turn) = me.helpers.lock().unwrap().get_mut(&id)
            {
                turn.apply(store, &out);
                if turn.from_leader
                    && let RunOutput::Event(AgentEvent::ApprovalRequested { request }) = &out
                {
                    ask_leader = Some(request.id.clone());
                }
            }
            if let Some(request) = ask_leader {
                if let Some(run) = me.runs.lock().unwrap().get(&id) {
                    run.handle.answer(sc_mcp::host::refusal(request), "Helper");
                }
                return;
            }
            if let RunOutput::Event(AgentEvent::ApprovalResolved { by, .. }) = &out
                && by == "Helper"
            {
                return;
            }
            match out {
                RunOutput::Delivered(key) => {
                    if let Err(e) = me.delivered(id, provider, key) {
                        eprintln!("Queue: {e}");
                    }
                }
                RunOutput::Event(event) => {
                    if let AgentEvent::ApprovalResolved { request, .. } = &event {
                        me.push.resolved(id, &request.id);
                    }
                    if let AgentEvent::ApprovalResolved {
                        answer, request, ..
                    } = &event
                        && answer.always_for_chat
                    {
                        // Låst som i `allowed_tools`, så att en nollställning inte görs om.
                        let runs = me.runs.lock().unwrap();
                        if runs
                            .get(&id)
                            .is_some_and(|r| r.handle.allows(&request.tool))
                            && let Err(e) = sc_store::Store::open(&me.db_path)
                                .and_then(|s| s.remember_approval(&event))
                        {
                            eprintln!("Cannot remember approval: {e}");
                        }
                    }
                    // Före händelsen, så att den som frågar efter den ser det nya läget.
                    if let AgentEvent::ApprovalResolved {
                        answer, request, ..
                    } = &event
                        && answer.allow
                        && request.is_plan()
                        && let Err(e) = me.plan_approved(id)
                    {
                        eprintln!("Cannot leave plan mode: {e}");
                    }
                    match &event {
                        AgentEvent::TextDelta { text } if side => reply.push_str(text),
                        AgentEvent::Text { text } if side => reply.clone_from(text),
                        AgentEvent::ToolCall { .. } if side => reply.clear(),
                        AgentEvent::Limits { windows } if !windows.is_empty() => {
                            turn_limits.clone_from(windows);
                        }
                        AgentEvent::Model { model, .. } => turn_model = Some(model.clone()),
                        AgentEvent::Error { quota: true, .. } => {
                            quota = true;
                            if main_chat {
                                quota_gen.get_or_insert_with(|| me.wakeup_gen_of(id));
                            }
                        }
                        _ => {}
                    }
                    // Telefonens notis, för samma frågor som datorns.
                    let ask = match &event {
                        AgentEvent::ApprovalRequested { request } if main => Some((
                            if request.is_plan() {
                                push::Kind::Plan
                            } else {
                                push::Kind::Approval
                            },
                            request.id.clone(),
                        )),
                        _ => None,
                    };
                    let event = match event {
                        AgentEvent::Error {
                            quota: true,
                            mut message,
                        } if main => {
                            message.push_str(
                                " Automatic queue delivery paused. Queued messages are kept.",
                            );
                            AgentEvent::Error {
                                quota: true,
                                message,
                            }
                        }
                        other => other,
                    };
                    let md_images = if let AgentEvent::Text { text } = &event
                        && main
                    {
                        sc_core::attachments::extract_markdown_image_paths(
                            text,
                            Path::new(&turn_workdir),
                        )
                    } else {
                        Vec::new()
                    };
                    me.emit(id, provider, |seq| ServerMsg::Event {
                        at: sc_core::now(),
                        session_id: id,
                        seq,
                        event,
                    });
                    for (alt, img_path) in md_images {
                        if sent_md_images.insert(img_path.clone())
                            && let Ok(image) = sc_core::attachments::read_image_file(&img_path)
                        {
                            me.emit(id, provider, |seq| ServerMsg::Event {
                                at: sc_core::now(),
                                session_id: id,
                                seq,
                                event: AgentEvent::Image {
                                    caption: alt,
                                    image,
                                },
                            });
                        }
                    }
                    if let Some((kind, request)) = ask {
                        me.notify(id, kind, Some(&request));
                    }
                }
                RunOutput::Exit(status) => {
                    if let Some(tok) = &exit_token {
                        me.chat_link.revoke_token(tok);
                    }
                    let mut runs = me.runs.lock().unwrap();
                    let removed = runs.remove(&id);
                    let restart = removed.as_ref().is_some_and(|r| r.restart.is_some());
                    let was_auto_resume = removed.as_ref().is_some_and(|r| r.auto_resume);
                    me.push.run_ended(id);
                    // Ledarens beställning ger ingen notis; läses innan turen glöms.
                    let from_leader = me
                        .helpers
                        .lock()
                        .unwrap()
                        .get(&id)
                        .is_some_and(|t| t.from_leader);
                    // När tjänsten stängs pausas inget: `resume` levererar efter omstarten
                    // det som turen inte hann läsa.
                    let stopping = me.stopping.load(Ordering::SeqCst);
                    let mut notify_sessions = false;
                    // Före kön, så att ett köat meddelande blir en ny tur i uppgiften.
                    // Stängs tjänsten står uppgiften kvar tills omstarten avslutar den.
                    if !stopping
                        && let Some(store) = &recorder
                        && let Some(mut turn) = me.helpers.lock().unwrap().remove(&id)
                    {
                        turn.apply(store, &RunOutput::Exit(status));
                        let _ = store.remove_task_request(id);
                        notify_sessions = true;
                    }
                    if !stopping && let Err(e) = me.unsend(id) {
                        eprintln!("Queue: {e}");
                    }
                    let user_stopped = status == RunStatus::Cancelled && !restart && !stopping;
                    let pause = quota || user_stopped;
                    if main {
                        if pause {
                            let _ = me.log.lock().unwrap().0.execute(
                                "UPDATE sessions SET paused=1 WHERE session_id=?",
                                [id.to_string()],
                            );
                        }
                        // Hjälpagenter stoppas bara när användaren verkligen stoppat ledaren.
                        if user_stopped {
                            notify_sessions |= me.end_helpers(&mut runs, id);
                        } else if main_chat
                            && !stopping
                            && me
                                .store()
                                .is_some_and(|s| s.has_running_tasks(id).unwrap_or(false))
                        {
                            // Ledaren blev ledig medan hjälpagenter fortfarande kör.
                            notify_sessions = true;
                        }
                    }
                    // Kvotsäkerhetsnätet körs på en egen tråd efter Done, men aldrig vid Stopp.
                    let safety_job = if main_chat && !stopping {
                        if quota && status != RunStatus::Cancelled {
                            let expected_gen = quota_gen.unwrap_or_else(|| me.wakeup_gen_of(id));
                            let deleted = me.log.lock().unwrap().is_deleted(id);
                            if !deleted && me.wakeup_gen_of(id) == expected_gen {
                                let job = sc_store::PendingQuotaSafety {
                                    provider,
                                    auto_resume: was_auto_resume,
                                    turn_limits: turn_limits.clone(),
                                    model: turn_model.clone(),
                                    attempts: 0,
                                    next_at: 0,
                                };
                                me.save_pending_quota_safety(id, &job);
                                Some((expected_gen, job))
                            } else {
                                None
                            }
                        } else {
                            if !quota && status == RunStatus::Done {
                                me.reset_quota_streak(id);
                            }
                            None
                        }
                    } else {
                        None
                    };
                    if notify_sessions {
                        let _ = me.tx.send(me.sessions_msg_locked(&runs));
                    }
                    me.emit(id, provider, |seq| ServerMsg::Done {
                        at: sc_core::now(),
                        session_id: id,
                        seq,
                        status,
                    });
                    if main
                        && !pause
                        && !stopping
                        && let Err(e) = me.advance(&mut runs, id, restart)
                    {
                        eprintln!("Queue: {e}");
                    }
                    // Börjar nästa köade meddelande direkt är arbetet inte klart än.
                    let finished = main && !stopping && !from_leader && !runs.contains_key(&id);
                    drop(runs);
                    if let Some((expected_gen, job)) = safety_job {
                        me.spawn_quota_safety_net(id, expected_gen, job);
                    }
                    if finished {
                        me.notify_finished(id, status, planning, quota);
                    }
                    if side && status == RunStatus::Done {
                        let reply = sc_core::side::split_reply(&reply);
                        if reply.has_message()
                            && let Err(e) = me.change(ClientMsg::QueueAdd {
                                session_id: sc_core::side::side_id(id),
                                text: sc_core::side::to_main(&reply),
                                source: sc_core::queue::Source::Side,
                                id: None,
                                attachments: Vec::new(),
                            })
                        {
                            eprintln!("Side queue: {e}");
                        }
                    }
                }
            }
        });
        let handle = match spawned {
            Ok(handle) => handle,
            Err(e) => {
                self.end_turn(id, &e);
                if let Some(tok) = &bridge_token {
                    self.chat_link.revoke_token(tok);
                }
                return Err(e);
            }
        };
        if !run.edits_only && !run.hidden {
            let recorded = {
                let log = self.log.lock().unwrap();
                log.record_start_inner(
                    &run,
                    opts.kind != TurnKind::HelperReport,
                    opts.title.as_deref(),
                    opts.created_by,
                )
                .and_then(|()| parent.map_or(Ok(0), |p| log.set_parent(id, p)))
            };
            if let Err(e) = recorded {
                if let Some(tok) = &bridge_token {
                    self.chat_link.revoke_token(tok);
                }
                handle.cancel();
                return Err(e.to_string());
            }
            self.emit(id, run.provider, |seq| ServerMsg::Event {
                at: sc_core::now(),
                session_id: id,
                seq,
                event: AgentEvent::User {
                    sender: Some(sender),
                    during_work: false,
                    text: shown,
                },
            });
        }
        runs.insert(
            id,
            Run {
                handle,
                provider,
                restart: None,
                mode,
                yolo,
                compact,
                auto_resume: opts.kind == TurnKind::Wakeup,
                bridge_token,
                restrict_approvals: opts.restrict_approvals,
            },
        );
        if parent.is_some() || opts.notify_sessions {
            // Skickas före `ready`, så klienterna ser att chatten startat före den kan avslutas.
            let _ = self.tx.send(self.sessions_msg_locked(runs));
        }
        let _ = ready.send(());
        Ok(())
    }

    /// Köade meddelanden ska inte börja i plan-läge igen.
    fn plan_approved(&self, session: Uuid) -> anyhow::Result<()> {
        let mut runs = self.runs.lock().unwrap();
        if let Some(run) = runs.get_mut(&session)
            && run.mode == RunMode::Plan
        {
            run.mode = RunMode::Manual;
        }
        let log = self.log.lock().unwrap();
        if log
            .template(session)?
            .is_some_and(|t| t.mode == RunMode::Plan)
        {
            log.set_mode(session, RunMode::Manual)?;
        }
        Ok(())
    }

    fn set_mode(&self, session: Uuid, mode: RunMode) -> anyhow::Result<()> {
        // Låst även för `advance`, så att ett köat meddelande inte hinner före.
        let runs = self.runs.lock().unwrap();
        self.log.lock().unwrap().set_mode(session, mode)?;
        // Ett meddelande som väntat på plan-läget kan nu få gå in i turen.
        self.hand_over_queued(&runs, session)
    }

    /// Som `set_mode` för modell, nivå, workflow och Full access.
    fn set_settings(
        &self,
        session: Uuid,
        settings: sc_core::protocol::ChatSettings,
    ) -> anyhow::Result<()> {
        // Workflowet läses här, som telefonen läser det: `""` är inget workflow.
        let instructions = match settings.workflow.as_deref() {
            None => Ok(None),
            Some("") => Ok(Some(sc_core::workflows::format_instructions(None))),
            Some(id) => sc_core::workflows::global_dir()
                .ok_or_else(|| "Could not locate the workflows folder.".to_string())
                .and_then(|dir| {
                    sc_core::workflows::ensure_defaults(&dir);
                    let text = sc_core::workflows::read(&dir, id)?;
                    Ok(Some(sc_core::workflows::format_instructions(Some(&text))))
                }),
        };
        // Går workflowet inte att läsa gäller resten ändå: Full access ska kunna stängas av.
        let (instructions, failed) = match instructions {
            Ok(i) => (i, None),
            Err(e) => (None, Some(e)),
        };
        let runs = self.runs.lock().unwrap();
        let before = self.log.lock().unwrap().template(session)?;
        self.log
            .lock()
            .unwrap()
            .set_settings(session, &settings, instructions)?;
        if let (Some(on), Some(before)) = (settings.continue_on_reset, before) {
            let changed = before.continue_on_reset.unwrap_or(false) != on;
            self.continue_changed(session, before.provider, on, changed, &runs)?;
        }
        // Utan Full access får kön inte in i en tur med det, men annars kan den.
        self.hand_over_queued(&runs, session)?;
        match failed {
            Some(e) => Err(anyhow::Error::msg(e)),
            None => Ok(()),
        }
    }

    /// "Continue when usage resets" valdes: en chat som står stoppad på kvot schemaläggs
    /// eller avbokas direkt.
    fn continue_changed(
        &self,
        session: Uuid,
        provider: sc_core::Provider,
        on: bool,
        changed: bool,
        runs: &HashMap<Uuid, Run>,
    ) -> anyhow::Result<()> {
        let store = sc_store::Store::open(&self.db_path)?;
        store.set_continue_default(on)?;
        if !changed || self.log.lock().unwrap().is_helper(session) {
            return Ok(());
        }
        if !on {
            store.continue_turned_off(session)?;
        } else if !runs.contains_key(&session) {
            let now = sc_core::now();
            if let Some(outcome) = store.continue_turned_on(session, now) {
                self.quota_note(session, provider, outcome, now);
            }
        }
        Ok(())
    }

    /// När väntande väckningar startar chattarna, för klienternas listor.
    fn attach_wakeups(&self, sessions: &mut [SessionInfo]) {
        let Some(store) = self.store() else {
            return;
        };
        let pending: HashMap<Uuid, i64> = store
            .pending_wakeups()
            .unwrap_or_default()
            .into_iter()
            .map(|w| (w.session_id, w.wake_at))
            .collect();
        for s in sessions {
            s.wakeup_at = pending.get(&s.session_id).copied();
        }
    }

    /// Stoppar chatten och dess hjälpare och tar bort den för alltid. `keep_history`: bara
    /// gravstenen, så att chatten försvinner ur listorna men historiken finns kvar.
    fn delete_session(&self, session: Uuid, keep_history: bool) -> anyhow::Result<()> {
        let mut runs = self.runs.lock().unwrap();
        self.cancel_wakeup_only(session);
        let store = self.store();
        let helpers: Vec<Uuid> = match &store {
            Some(store) => store.tasks(session)?.iter().map(|t| t.id).collect(),
            None => Vec::new(),
        };
        self.log.lock().unwrap().delete(session, !keep_history)?;
        for &id in &helpers {
            self.helpers.lock().unwrap().remove(&id);
            if !keep_history {
                self.log.lock().unwrap().delete(id, true)?;
            }
        }
        for id in [
            session,
            sc_core::side::side_id(session),
            sc_core::summary::summary_id(session),
        ]
        .into_iter()
        .chain(helpers)
        {
            if let Some(run) = runs.get_mut(&id) {
                run.restart = None;
                run.handle.cancel();
            }
            // Deleted chats emit nothing more, so whoever waits for one is told here.
            self.chat_link
                .notify_waiters(id, chat_link::WaitSignal::Deleted);
        }
        if let Some(store) = store {
            store.fail_running_tasks(session, "Chat deleted")?;
            store.remove_task_requests(Some(session))?;
            store.clear_task_reports(session)?;
            if !keep_history && store.session(session)?.is_some() {
                store.delete_session(session)?;
            }
        }
        Ok(())
    }

    fn sessions_msg(&self) -> ServerMsg {
        let runs = self.runs.lock().unwrap();
        self.sessions_msg_locked(&runs)
    }

    fn sessions_msg_locked(&self, runs: &HashMap<Uuid, Run>) -> ServerMsg {
        let read = || -> anyhow::Result<(Vec<SessionInfo>, Vec<Uuid>)> {
            let log = self.log.lock().unwrap();
            Ok((log.sessions(runs)?, log.deleted()?))
        };
        match read() {
            Ok((mut sessions, deleted)) => {
                self.attach_helper_counts(&mut sessions);
                self.attach_wakeups(&mut sessions);
                ServerMsg::Sessions {
                    sessions,
                    deleted,
                    can_create_chat: true,
                }
            }
            Err(e) => ServerMsg::Error {
                message: e.to_string(),
            },
        }
    }

    pub fn cancel(&self, session: Uuid) {
        self.cancel_with(session, false);
    }

    pub fn cancel_with(&self, session: Uuid, wakeup_only: bool) {
        let waiting = self
            .store()
            .is_some_and(|s| s.wakeup(session).ok().flatten().is_some());
        self.cancel_wakeup_only(session);
        if wakeup_only {
            if waiting {
                let _ = self.tx.send(self.sessions_msg());
            }
            return;
        }
        let mut runs = self.runs.lock().unwrap();
        if self.updater.restarting() {
            let _ = self.log.lock().unwrap().0.execute(
                "DELETE FROM update_starts WHERE session_id=?",
                [session.to_string()],
            );
        }
        if let Some(run) = runs.get_mut(&session) {
            run.restart = None;
            run.handle.cancel();
        }
        // Stoppar pågående hjälpagenter och rensar rapportrader även om ledaren är ledig.
        let stopped_helpers = self.end_helpers(&mut runs, session);
        let notify = (waiting || stopped_helpers).then(|| self.sessions_msg_locked(&runs));
        drop(runs);
        if let Some(msg) = notify {
            let _ = self.tx.send(msg);
        }
    }

    fn folder_trust(&self, path: String, set: Option<bool>) -> ServerMsg {
        let read = || -> anyhow::Result<(bool, bool)> {
            let dir = Path::new(&path);
            anyhow::ensure!(dir.is_absolute(), "Use an absolute path.");
            anyhow::ensure!(dir.canonicalize()?.is_dir(), "Not a folder.");
            let store = sc_store::Store::open(&self.db_path)?;
            if let Some(trusted) = set {
                store.set_folder_trusted(&path, trusted)?;
            }
            Ok((
                sc_adapters::has_agent_settings(dir),
                store.folder_trusted(&path),
            ))
        };
        let result = read();
        let (has_settings, trusted) = *result.as_ref().unwrap_or(&(false, false));
        ServerMsg::FolderTrust {
            has_settings,
            trusted,
            error: result.err().map(|e| e.to_string()),
            path,
        }
    }

    fn allowed_tools(&self, session_id: Uuid, clear: bool) -> ServerMsg {
        // Låst även för `start`, så att en ny tur inte hinner läsa den gamla listan.
        let runs = self.runs.lock().unwrap();
        let result = sc_store::Store::open(&self.db_path).and_then(|store| {
            if clear {
                if let Some(run) = runs.get(&session_id) {
                    run.handle.reset_allowed();
                }
                store.clear_allowed_tools(session_id)?;
            }
            Ok(store.allowed_tools(session_id))
        });
        match result {
            Ok(tools) => ServerMsg::AllowedTools { session_id, tools },
            Err(e) => ServerMsg::Error {
                message: e.to_string(),
            },
        }
    }

    /// Uppgifter för en session (för uppgiftskorten i appen).
    fn tasks(&self, session: Uuid) -> Vec<sc_core::Task> {
        if !self.db_path.exists() {
            return Vec::new();
        }
        sc_store::Store::open(&self.db_path)
            .and_then(|s| {
                let mut tasks = s.tasks(session)?;
                // En hjälpagents egen chat får veta hur uppgiften går.
                tasks.extend(s.task(session)?);
                Ok(tasks)
            })
            .unwrap_or_default()
    }

    fn attach_helper_counts(&self, sessions: &mut [SessionInfo]) {
        if !self.db_path.exists() {
            return;
        }
        if let Ok(store) = sc_store::Store::open(&self.db_path)
            && let Ok(counts) = store.task_counts()
        {
            let waiting = store.waiting_helper_counts().unwrap_or_default();
            for s in sessions {
                if let Some(&(total, active)) = counts.get(&s.session_id) {
                    s.helper_total = total as u32;
                    s.helper_active = active as u32;
                }
                if let Some(&w) = waiting.get(&s.session_id) {
                    s.helper_running = w as u32;
                }
            }
        }
    }

    pub fn stop_all(&self) {
        for run in self.runs.lock().unwrap().values_mut() {
            run.restart = None;
            run.handle.cancel();
        }
    }

    /// Stoppar alla agenter innan processen avslutas, på under en sekund: skripten som
    /// startar om tjänsten utan systemd väntar inte längre.
    pub async fn shutdown(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.chat_link.stop();
        let handles: Vec<_> = {
            let runs = self.runs.lock().unwrap();
            runs.values().map(|r| r.handle.clone()).collect()
        };
        self.stop_all();
        for _ in 0..12 {
            if self.running().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        // Barn som struntar i SIGTERM, även om agenten själv redan avslutats.
        for handle in handles {
            handle.kill_now();
        }
    }
}

/// Ctrl+C, eller SIGTERM från `systemctl stop`, `pkill` och installationsskriptet.
pub async fn stop_signal() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

const DELETED: &str = "This chat was deleted.";

/// Ett fel som börjar körningen men aldrig startar processen visas som händelse + done.
fn start_failed(daemon: &Daemon, session: Uuid, provider: sc_core::Provider, message: String) {
    daemon.emit(session, provider, |seq| ServerMsg::Event {
        at: sc_core::now(),
        session_id: session,
        seq,
        event: AgentEvent::Error {
            quota: false,
            message,
        },
    });
    daemon.emit(session, provider, |seq| ServerMsg::Done {
        at: sc_core::now(),
        session_id: session,
        seq,
        status: RunStatus::Error,
    });
}

fn session_of(msg: &ServerMsg) -> Option<(Uuid, u64)> {
    match msg {
        ServerMsg::Event {
            session_id, seq, ..
        }
        | ServerMsg::Done {
            session_id, seq, ..
        } => Some((*session_id, *seq)),
        _ => None,
    }
}

async fn send(socket: &mut WebSocket, msg: &ServerMsg) -> bool {
    let text = serde_json::to_string(msg).unwrap_or_default();
    socket.send(WsMessage::Text(text.into())).await.is_ok()
}

async fn send_tasks(
    socket: &mut WebSocket,
    daemon: &Daemon,
    session_id: Uuid,
    sent_tasks: &mut HashMap<Uuid, i64>,
) -> bool {
    for task in daemon.tasks(session_id) {
        if sent_tasks.get(&task.id) != Some(&task.updated_at) {
            sent_tasks.insert(task.id, task.updated_at);
            if !send(socket, &ServerMsg::Task { task }).await {
                return false;
            }
        }
    }
    true
}

async fn connection(mut socket: WebSocket, daemon: Arc<Daemon>, client: &'static str) {
    let (peer, mut inbox) = relay::connect(&daemon);
    // Högst en pågående kvotkontroll per anslutning.
    let mut usage_job: Option<tokio::sync::mpsc::UnboundedReceiver<ServerMsg>> = None;
    let (chat_tx, mut chat_rx) = tokio::sync::mpsc::channel(64);
    let mut model_jobs = tokio::task::JoinSet::new();
    let mut push_jobs = tokio::task::JoinSet::new();
    let mut github_jobs = tokio::task::JoinSet::new();
    // Högst fyra gh åt gången; resten väntar på sin tur.
    let github_slots = Arc::new(tokio::sync::Semaphore::new(4));
    let mut rx = daemon.tx.subscribe();
    // Sessioner som klienten följer, med senast skickade seq.
    let mut following: HashMap<Uuid, u64> = HashMap::new();
    let mut task_timer = tokio::time::interval(std::time::Duration::from_secs(2));
    let mut sent_tasks: HashMap<Uuid, i64> = HashMap::new();
    loop {
        tokio::select! {
            reply = inbox.recv() => {
                let Some(reply) = reply else { break };
                if !send(&mut socket, &reply).await { break; }
            }
            reply = async { usage_job.as_mut()?.recv().await }, if usage_job.is_some() => {
                let Some(reply) = reply else { break };
                // Klienten får fråga igen så fort den har sett det sista svaret.
                if !matches!(&reply, ServerMsg::Usage { pending, .. } if !pending.is_empty()) {
                    usage_job = None;
                }
                if !send(&mut socket, &reply).await { break; }
            }
            Some(reply) = chat_rx.recv() => {
                if !send(&mut socket, &reply).await { break; }
            }
            Some(reply) = model_jobs.join_next(), if !model_jobs.is_empty() => {
                if let Ok(reply) = reply && !send(&mut socket, &reply).await { break; }
            }
            Some(reply) = push_jobs.join_next(), if !push_jobs.is_empty() => {
                if let Ok(reply) = reply && !send(&mut socket, &reply).await { break; }
            }
            Some(reply) = github_jobs.join_next(), if !github_jobs.is_empty() => {
                if let Ok(Ok(reply)) = reply && !send(&mut socket, &reply).await { break; }
            }
            incoming = socket.recv() => {
                let Some(Ok(frame)) = incoming else { break };
                let text = match frame {
                    WsMessage::Text(t) => t.to_string(),
                    WsMessage::Close(_) => break,
                    _ => continue,
                };
                let msg: ClientMsg = match serde_json::from_str(&text) {
                    Ok(m) => m,
                    Err(e) => {
                        send(&mut socket, &ServerMsg::Error { message: format!("invalid message: {e}") }).await;
                        continue;
                    }
                };
                // Ett eget meddelande, så att en äldre daemon vägrar i stället för att köra på
                // riktigt. Här är det en vanlig start i plan-läge.
                let msg = match msg {
                    ClientMsg::StartPlan { mut run } => {
                        run.mode = RunMode::Plan;
                        ClientMsg::Start { run }
                    }
                    other => other,
                };
                match msg {
                    ClientMsg::VmUpdate(request) => {
                        daemon.update_request(request.action);
                    }
                    ClientMsg::ModelCatalog => {
                        if model_jobs.is_empty() {
                            model_jobs.spawn(models::request(daemon.clone()));
                        }
                    }
                    ClientMsg::Usage { stream, force, .. } => {
                        if usage_job.is_none() {
                            usage_job = Some(usage::request(daemon.clone(), stream, force));
                        }
                    }
                    ClientMsg::PushConfig => {
                        let push = daemon.push.clone();
                        if push_jobs.len() < 4 {
                            push_jobs.spawn_blocking(move || push.client_config());
                        }
                    }
                    ClientMsg::PushTest { token } => {
                        let push = daemon.push.clone();
                        if push_jobs.len() < 4 {
                            push_jobs.spawn_blocking(move || push.test(&token));
                        }
                    }
                    ClientMsg::PushRegister { token, approval, plan, run, replaces } => {
                        let result = daemon.log.lock().unwrap().register_device(
                            &push::Device { token, approval, plan, run },
                            replaces.as_deref(),
                        );
                        if let Err(e) = result {
                            let message = format!("Cannot save the phone for notifications: {e}");
                            if !send(&mut socket, &ServerMsg::Error { message }).await { break; }
                        }
                    }
                    ClientMsg::DesktopActivity { idle_secs } => daemon.push.active(idle_secs),
                    ClientMsg::ComputerPush {
                        session_id,
                        kind,
                        title,
                        request_id,
                    } => {
                        let computer_id = daemon.relay.lock().unwrap().computer_id_for_owner(peer.id);
                        if let Some(computer_id) = computer_id {
                            daemon.notify_computer(
                                computer_id,
                                session_id,
                                kind,
                                title,
                                request_id.as_deref(),
                            );
                        }
                    }
                    ClientMsg::ComputerPushResolved {
                        session_id,
                        request_id,
                    } => {
                        if daemon
                            .relay
                            .lock()
                            .unwrap()
                            .computer_id_for_owner(peer.id)
                            .is_some()
                        {
                            match request_id {
                                Some(request) => daemon.push.resolved(session_id, &request),
                                None => daemon.push.run_ended(session_id),
                            }
                        }
                    }
                    ClientMsg::PushUnregister { token } => {
                        let result = daemon.log.lock().unwrap().remove_device(&token);
                        if let Err(e) = result {
                            eprintln!("Push: {e}");
                        }
                    }
                    ClientMsg::ListDir { .. } | ClientMsg::MakeDir { .. } => {
                        let Ok(reply) = tokio::task::spawn_blocking(move || folders::request(msg)).await else { break };
                        if !send(&mut socket, &reply).await { break; }
                    }
                    ClientMsg::Workflow { op } => {
                        let Ok(reply) = tokio::task::spawn_blocking(move || workflows::request(op)).await else { break };
                        if !send(&mut socket, &reply).await { break; }
                    }
                    ClientMsg::Rules { id, op } => {
                        let Ok(reply) = tokio::task::spawn_blocking(move || rules::request(id, op)).await else { break };
                        if !send(&mut socket, &reply).await { break; }
                    }
                    ClientMsg::FolderTrust { path, set } => {
                        let d = daemon.clone();
                        let Ok(reply) = tokio::task::spawn_blocking(move || d.folder_trust(path, set)).await else { break };
                        if !send(&mut socket, &reply).await { break; }
                    }
                    ClientMsg::AllowedTools { session_id, clear } => {
                        let reply = daemon.allowed_tools(session_id, clear);
                        if !send(&mut socket, &reply).await { break; }
                    }
                    ClientMsg::Start { run } => {
                        let id = run.session_id;
                        let provider = run.provider;
                        let deleted = daemon.log.lock().unwrap().is_deleted(id);
                        let last = daemon.log.lock().unwrap().last_seq(id);
                        if deleted {
                            // Sparas inte, men klienten får inte vänta på turen.
                            let error = ServerMsg::Event {
                                at: sc_core::now(),
                                session_id: id,
                                seq: last + 1,
                                event: AgentEvent::Error { quota: false, message: DELETED.into() },
                            };
                            let done = ServerMsg::Done {
                                at: sc_core::now(),
                                session_id: id,
                                seq: last + 2,
                                status: RunStatus::Error,
                            };
                            if !send(&mut socket, &error).await
                                || !send(&mut socket, &done).await
                                || !send(&mut socket, &daemon.sessions_msg()).await
                            {
                                break;
                            }
                            continue;
                        }
                        following.insert(id, last);
                        if let Err(e) = daemon.start(run) {
                            start_failed(&daemon, id, provider, e);
                        }
                    }
                    m @ (ClientMsg::QueueAdd { .. } | ClientMsg::QueueRemove { .. } | ClientMsg::QueueSendNow { .. }) => {
                        let id = match &m {
                            ClientMsg::QueueAdd { session_id, .. } => Some(*session_id),
                            _ => None,
                        };
                        if let Some(id) = id
                            && daemon.log.lock().unwrap().is_deleted(id)
                        {
                            if !send(&mut socket, &daemon.sessions_msg()).await { break; }
                        } else {
                            if let Some(id) = id {
                                daemon.open_helper(id);
                            }
                            if let Err(e) = daemon.change(m) {
                                send(&mut socket, &ServerMsg::Error { message: e.to_string() }).await;
                            }
                        }
                    }
                    ClientMsg::ApprovalAnswer{session_id,answer} => {
                        if let Some(run)=daemon.runs.lock().unwrap().get(&session_id){run.handle.answer(answer,client);}
                    }
                    ClientMsg::Cancel {
                        session_id,
                        wakeup_only,
                    } => daemon.cancel_with(session_id, wakeup_only),
                    ClientMsg::SetMode { session_id, mode } => {
                        if let Err(e) = daemon.set_mode(session_id, mode) {
                            send(&mut socket, &ServerMsg::Error { message: e.to_string() }).await;
                        }
                    }
                    ClientMsg::SetSettings { session_id, settings } => {
                        match daemon.set_settings(session_id, settings) {
                            Ok(()) => {
                                send(&mut socket, &ServerMsg::SettingsSaved { session_id }).await;
                                let _ = daemon.tx.send(daemon.sessions_msg());
                            }
                            Err(e) => {
                                send(&mut socket, &ServerMsg::Error { message: e.to_string() }).await;
                            }
                        }
                    }
                    ClientMsg::Attach { session_id, after_seq } => {
                        if daemon.log.lock().unwrap().is_deleted(session_id) {
                            following.remove(&session_id);
                            if !send(&mut socket, &daemon.sessions_msg()).await { break; }
                            continue;
                        }
                        daemon.open_helper(session_id);
                        // A followed chat may have events that are not sent yet. They must
                        // not be skipped, so never move forward past them.
                        let after_seq = following
                            .get(&session_id)
                            .map_or(after_seq, |sent| after_seq.min(*sent));
                        let replay = daemon.log.lock().unwrap().after(session_id, after_seq);
                        let mut last = after_seq;
                        for m in &replay {
                            if let Some((_, seq)) = session_of(m) { last = seq; }
                            if !send(&mut socket, m).await { return; }
                        }
                        following.insert(session_id, last);
                        if !send(&mut socket, &daemon.snapshot(session_id)).await { break; }
                        if !send_tasks(&mut socket, &daemon, session_id, &mut sent_tasks).await {
                            break;
                        }
                    }
                    ClientMsg::Sessions => {
                        if !send(&mut socket, &daemon.sessions_msg()).await { break; }
                    }
                    ClientMsg::DeleteSession { session_id, keep_history } => {
                        following.remove(&session_id);
                        match daemon.delete_session(session_id, keep_history) {
                            Ok(()) => {
                                let _ = daemon.tx.send(daemon.sessions_msg());
                            }
                            Err(e) => {
                                let message = e.to_string();
                                if !send(&mut socket, &ServerMsg::Error { message }).await { break; }
                            }
                        }
                    }
                    ClientMsg::Archive { session_id, archived } => {
                        let result = daemon.log.lock().unwrap().set_archived(session_id, archived);
                        match result {
                            Ok(_) => {
                                let _ = daemon.tx.send(daemon.sessions_msg());
                            }
                            Err(e) => {
                                let message = e.to_string();
                                if !send(&mut socket, &ServerMsg::Error { message }).await { break; }
                            }
                        }
                    }
                    ClientMsg::List => {
                        let sessions = daemon.running();
                        if !send(&mut socket, &ServerMsg::Running { sessions }).await { break; }
                    }
                    ClientMsg::ComputerChatReply {
                        request_id,
                        ok,
                        text,
                    } => {
                        let computer_id = daemon.relay.lock().unwrap().computer_id_for_owner(peer.id);
                        if let Some(computer_id) = computer_id {
                            daemon
                                .chat_link
                                .deliver_computer_reply(computer_id, request_id, ok, text);
                        }
                    }
                    ClientMsg::CreateAgentChat {
                        request_id,
                        creation,
                    } => {
                        let d = daemon.clone();
                        let tx = chat_tx.clone();
                        tokio::task::spawn_blocking(move || {
                            let (ok, text) = match d.handle_remote_create_chat(*creation) {
                                Ok(text) => (true, text),
                                Err(err) => (false, err),
                            };
                            let _ = tx.blocking_send(ServerMsg::ChatReply {
                                request_id,
                                ok,
                                text,
                            });
                        });
                    }
                    ClientMsg::ChatSend {
                        request_id,
                        caller_session_id,
                        caller_title,
                        caller_location,
                        caller_agent,
                        caller_full_access,
                        target_session_id,
                        message,
                        wait_seconds,
                    } => {
                        let d = daemon.clone();
                        let tx = chat_tx.clone();
                        tokio::task::spawn_blocking(move || {
                            let (ok, text) = match d.handle_remote_chat_send(
                                caller_session_id,
                                &caller_title,
                                &caller_location,
                                caller_agent,
                                caller_full_access,
                                target_session_id,
                                &message,
                                wait_seconds,
                            ) {
                                Ok(text) => (true, text),
                                Err(err) => (false, err),
                            };
                            let _ = tx.blocking_send(ServerMsg::ChatReply {
                                request_id,
                                ok,
                                text,
                            });
                        });
                    }
                    ClientMsg::ChatRead {
                        request_id,
                        caller_session_id,
                        caller_full_access,
                        target_session_id,
                        limit,
                        wait_seconds,
                    } => {
                        let d = daemon.clone();
                        let tx = chat_tx.clone();
                        tokio::task::spawn_blocking(move || {
                            let (ok, text) = match d.handle_remote_chat_read(
                                caller_session_id,
                                caller_full_access,
                                target_session_id,
                                limit,
                                wait_seconds,
                            ) {
                                Ok(text) => (true, text),
                                Err(err) => (false, err),
                            };
                            let _ = tx.blocking_send(ServerMsg::ChatReply {
                                request_id,
                                ok,
                                text,
                            });
                        });
                    }
                    ClientMsg::ProjectNotesRead { workdir } => {
                        let dir = PathBuf::from(&workdir);
                        let reply = if !dir.is_dir() {
                            ServerMsg::ProjectNotes {
                                workdir,
                                roadmap: String::new(),
                                fixes: String::new(),
                                error: Some("Project folder does not exist.".into()),
                            }
                        } else {
                            sc_core::notes::ensure_project_files(&dir);
                            let read_capped = |name: &str| -> Result<String, String> {
                                let p = dir.join(name);
                                match std::fs::read_to_string(&p) {
                                    Ok(mut text) => {
                                        if text.len() > sc_core::notes::MAX_BYTES {
                                            let mut end = sc_core::notes::MAX_BYTES;
                                            while !text.is_char_boundary(end) {
                                                end -= 1;
                                            }
                                            text.truncate(end);
                                        }
                                        Ok(text)
                                    }
                                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                                        Ok(String::new())
                                    }
                                    Err(e) => Err(format!("Could not read {name}: {e}")),
                                }
                            };
                            match (
                                read_capped(sc_core::notes::ROADMAP_FILE),
                                read_capped(sc_core::notes::FIXES_FILE),
                            ) {
                                (Ok(roadmap), Ok(fixes)) => ServerMsg::ProjectNotes {
                                    workdir,
                                    roadmap,
                                    fixes,
                                    error: None,
                                },
                                (Err(e), _) | (_, Err(e)) => ServerMsg::ProjectNotes {
                                    workdir,
                                    roadmap: String::new(),
                                    fixes: String::new(),
                                    error: Some(e),
                                },
                            }
                        };
                        if !send(&mut socket, &reply).await {
                            break;
                        }
                    }
                    ClientMsg::ProjectNotesWrite {
                        workdir,
                        roadmap,
                        fixes,
                    } => {
                        let dir = PathBuf::from(&workdir);
                        let mut err: Option<String> = None;
                        if !dir.is_dir() {
                            err = Some("Project folder does not exist.".into());
                        } else {
                            for (name, content) in [
                                (sc_core::notes::ROADMAP_FILE, roadmap),
                                (sc_core::notes::FIXES_FILE, fixes),
                            ] {
                                if let Some(text) = content {
                                    if text.len() > sc_core::notes::MAX_BYTES {
                                        err = Some(format!("{name} exceeds size limit."));
                                        break;
                                    }
                                    if let Err(e) = std::fs::write(dir.join(name), text) {
                                        err = Some(format!("Could not write {name}: {e}"));
                                        break;
                                    }
                                }
                            }
                        }
                        if !send(
                            &mut socket,
                            &ServerMsg::ProjectNotesSaved {
                                workdir,
                                error: err,
                            },
                        )
                        .await
                        {
                            break;
                        }
                    }
                    ClientMsg::GitBranches { workdir } => {
                        let wd = workdir.clone();
                        let info = tokio::task::spawn_blocking(move || {
                            sc_adapters::git::branch_info(Path::new(&wd))
                        })
                        .await
                        .unwrap_or_default();
                        if !send(
                            &mut socket,
                            &ServerMsg::GitBranches {
                                workdir,
                                is_repo: info.is_repo,
                                current: info.current,
                                branches: info.branches,
                                error: info.error,
                            },
                        )
                        .await
                        {
                            break;
                        }
                    }
                    ClientMsg::GitSwitchBranch { workdir, branch } => {
                        let wd = workdir.clone();
                        let info = tokio::task::spawn_blocking(move || {
                            sc_adapters::git::switch_branch(Path::new(&wd), &branch)
                        })
                        .await
                        .unwrap_or_default();
                        if !send(
                            &mut socket,
                            &ServerMsg::GitBranches {
                                workdir,
                                is_repo: info.is_repo,
                                current: info.current,
                                branches: info.branches,
                                error: info.error,
                            },
                        )
                        .await
                        {
                            break;
                        }
                    }
                    ClientMsg::GitChanges { workdir } => {
                        let wd = workdir.clone();
                        let info = tokio::task::spawn_blocking(move || {
                            sc_adapters::git::changed_files(Path::new(&wd))
                        })
                        .await
                        .unwrap_or_default();
                        if !send(
                            &mut socket,
                            &ServerMsg::GitChanges {
                                workdir,
                                is_repo: info.is_repo,
                                branch: info.branch,
                                base_ref: info.base_ref,
                                files: info.files,
                                error: info.error,
                            },
                        )
                        .await
                        {
                            break;
                        }
                    }
                    ClientMsg::GitHubActions { workdir, request } => {
                        // Vid sidan om, så att ett långsamt nät inte stoppar chatten.
                        let slots = github_slots.clone();
                        github_jobs.spawn(async move {
                            let _slot = slots.acquire_owned().await;
                            tokio::task::spawn_blocking(move || {
                                let reply =
                                    sc_adapters::github::handle(Path::new(&workdir), request);
                                ServerMsg::GitHubActions { workdir, reply }
                            })
                            .await
                        });
                    }
                    ClientMsg::GitFileDiff {
                        workdir,
                        path,
                        whole,
                    } => {
                        let wd = workdir.clone();
                        let p = path.clone();
                        let info = tokio::task::spawn_blocking(move || {
                            sc_adapters::git::file_diff(Path::new(&wd), &p, whole)
                        })
                        .await
                        .unwrap_or_default();
                        if !send(
                            &mut socket,
                            &ServerMsg::GitFileDiff {
                                workdir,
                                path,
                                diff: info.diff,
                                truncated: info.truncated,
                                whole: info.whole,
                                error: info.error,
                            },
                        )
                        .await
                        {
                            break;
                        }
                    }
                    other => daemon.relay.lock().unwrap().route(peer.id, other),
                }
            }
            live = rx.recv() => {
                let msg = match live {
                    Ok(m) => m,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // Hämta det missade från loggen.
                        let ids: Vec<(Uuid, u64)> = following.iter().map(|(k, v)| (*k, *v)).collect();
                        for (id, after) in ids {
                            let replay = daemon.log.lock().unwrap().after(id, after);
                            for m in &replay {
                                if let Some((_, seq)) = session_of(m) { following.insert(id, seq); }
                                if !send(&mut socket, m).await { return; }
                            }
                            if !send(&mut socket,&daemon.snapshot(id)).await { return; }
                        }
                        continue;
                    }
                    Err(_) => break,
                };
                if matches!(&msg, ServerMsg::VmUpdate { .. }) {
                    if !send(&mut socket, &msg).await { break; }
                    continue;
                }
                if let ServerMsg::Queue { session_id, .. } = &msg {
                    if following.contains_key(session_id) && !send(&mut socket, &daemon.snapshot(*session_id)).await { break; }
                    continue;
                }
                if let ServerMsg::Sessions { deleted, .. } = &msg {
                    following.retain(|id, _| !deleted.contains(id));
                    if !send(&mut socket, &msg).await { break; }
                    continue;
                }
                let Some((id, seq)) = session_of(&msg) else { continue };
                match following.get(&id) {
                    Some(last) if seq > *last => {
                        following.insert(id, seq);
                        let is_done = matches!(msg, ServerMsg::Done { .. });
                        if !send(&mut socket, &msg).await { break; }
                        if is_done
                            && !send_tasks(&mut socket, &daemon, id, &mut sent_tasks).await
                        {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            _ = task_timer.tick() => {
                let ids: Vec<Uuid> = following.keys().copied().collect();
                for id in ids {
                    if !send_tasks(&mut socket, &daemon, id, &mut sent_tasks).await {
                        return;
                    }
                }
            }
        }
    }
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Response {
    let daemon = state.daemon.clone();
    // Display label only. Authentication is handled by require_token.
    let client = match headers
        .get("x-simplecoding-client")
        .and_then(|v| v.to_str().ok())
    {
        Some("android") => "Android",
        Some("desktop") => "Desktop",
        _ => "User",
    };
    ws.max_message_size(16 * 1024 * 1024)
        .max_frame_size(16 * 1024 * 1024)
        .on_upgrade(move |socket| connection(socket, daemon, client))
}

#[derive(Clone)]
struct AppState {
    daemon: Arc<Daemon>,
    token: Arc<str>,
}

async fn require_token(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let header = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    if authorized(header, &state.token) {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

pub fn router(daemon: Arc<Daemon>, token: &str) -> Router {
    let state = AppState {
        daemon,
        token: token.into(),
    };
    let agents = sc_core::Provider::ALL.map(|p| p.id()).join(",");
    Router::new()
        .route("/ws", get(ws_handler))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_token))
        .route(
            "/health",
            get(move || async move { format!("ok {agents}") }),
        )
        .with_state(state)
}

#[cfg(test)]
mod tests;

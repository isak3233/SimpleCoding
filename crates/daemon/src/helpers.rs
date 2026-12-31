//! Hjälpagenter som ledaren beställt. De körs som vanliga chattar med uppgiftens id, så
//! att klienterna kan öppna dem och skriva till dem med de vanliga meddelandena.

use super::*;
use sc_core::Task;
use sc_core::wakeup::{MAX_START_ATTEMPTS, retry_backoff_secs};
use sc_mcp::host::{self, HelperTurn};
use sc_store::{Store, TaskRequest};

const POLL: std::time::Duration = std::time::Duration::from_millis(300);
const WAKEUP_POLL: std::time::Duration = std::time::Duration::from_secs(1);
/// Så länge får en fråga till användaren hålla kvar resultaten. Tjänsten ser inte om
/// användaren avfärdat frågan i appen, så de får inte vänta för alltid.
const QUESTION_HOLD_SECS: i64 = 30 * 60;
pub(super) const AGENT_EXITED: &str = "Agent exited";
pub(super) const RESTARTED_HELPER: &str =
    "The agent service was restarted while this helper was running.";

/// Billig skrivfri kontroll innan `due_task_reports` anropas.
fn has_pending_reports(conn: &mut Option<Connection>, db_path: &Path) -> bool {
    if conn.is_none() {
        *conn = Connection::open(db_path).ok().inspect(|c| {
            let _ = c.busy_timeout(std::time::Duration::from_secs(10));
        });
    }
    let Some(c) = conn.as_ref() else {
        return false;
    };
    c.query_row("SELECT EXISTS(SELECT 1 FROM task_reports)", [], |r| {
        r.get::<_, bool>(0)
    })
    .unwrap_or(false)
}

/// Kör beställningar av hjälpagenter, hjälparrapporter och schemalagda väckningar tills
/// daemonen släpps.
pub(super) fn serve(daemon: std::sync::Weak<Daemon>, delegates: bool) {
    std::thread::spawn(move || {
        // Samma anslutning hela tiden, i stället för att öppna databasen vid varje varv.
        let mut store = None;
        let mut report_check = None;
        let mut last_wakeup = std::time::Instant::now()
            .checked_sub(WAKEUP_POLL)
            .unwrap_or_else(std::time::Instant::now);
        let mut last_scan = std::time::Instant::now();
        let mut term_helpers: HashMap<Uuid, Task> = HashMap::new();
        while let Some(d) = daemon.upgrade() {
            // Beställningar, avbrott och tidsgränser när ledare eller hjälpagenter kör.
            if delegates && !d.runs.lock().unwrap().is_empty() {
                store = store.or_else(|| d.store());
                if let Some(store) = &store {
                    d.host_helpers(store);
                }
            }
            if last_scan.elapsed() >= std::time::Duration::from_secs(3) {
                if !d.runs.lock().unwrap().is_empty() || !term_helpers.is_empty() {
                    store = store.or_else(|| d.store());
                    if let Some(store) = &store {
                        d.scan_terminal_helpers(store, &mut term_helpers);
                    }
                }
                last_scan = std::time::Instant::now();
            }
            if last_wakeup.elapsed() >= WAKEUP_POLL {
                if d.db_path.exists() {
                    store = store.or_else(|| d.store());
                    if let Some(store) = &store {
                        let now = sc_core::now();
                        d.poll_wakeups_with(store, now);
                        // Plocka även upp beställningar som kom in precis innan ledaren slutade.
                        if delegates && store.has_task_requests().unwrap_or(false) {
                            d.host_helpers(store);
                        }
                        if has_pending_reports(&mut report_check, &d.db_path) {
                            d.poll_task_reports_with(store, now);
                        }
                    }
                }
                last_wakeup = std::time::Instant::now();
            }
            drop(d);
            std::thread::sleep(POLL);
        }
    });
}

/// Hjälpagentens mapp: dess worktree om den har ett.
fn run_dir(task: &Task) -> String {
    task.worktree
        .as_deref()
        .map_or(task.workdir.as_str(), host::worktree_path)
        .to_string()
}

impl Daemon {
    pub(super) fn store(&self) -> Option<Store> {
        self.db_path
            .exists()
            .then(|| Store::open(&self.db_path).ok())
            .flatten()
    }

    pub(super) fn scan_terminal_helpers(&self, store: &Store, active: &mut HashMap<Uuid, Task>) {
        let leaders: Vec<(Uuid, u32)> = {
            let runs = self.runs.lock().unwrap();
            runs.iter()
                .map(|(&id, run)| (id, run.handle.pid()))
                .collect()
        };
        let mut seen = std::collections::HashSet::new();
        let now = sc_core::now();
        for (session_id, pid) in leaders {
            let workdir: String = self
                .log
                .lock()
                .unwrap()
                .0
                .query_row(
                    "SELECT workdir FROM sessions WHERE session_id = ?1",
                    [session_id.to_string()],
                    |r| r.get(0),
                )
                .unwrap_or_default();
            for h in sc_adapters::process::child_helpers(pid) {
                let id = Uuid::new_v5(
                    &Uuid::NAMESPACE_OID,
                    format!("term-helper:{session_id}:{}", h.pid).as_bytes(),
                );
                seen.insert(id);
                if active.contains_key(&id) {
                    continue;
                }
                let task = Task {
                    id,
                    session_id,
                    provider: h.provider,
                    model: None,
                    prompt: h.goal,
                    workdir: workdir.clone(),
                    worktree: None,
                    status: RunStatus::Running,
                    result: String::new(),
                    log: "Started in terminal (live logs require delegate_to_*).".into(),
                    created_at: now,
                    updated_at: now,
                };
                if store.upsert_task(&task).is_ok() {
                    active.insert(id, task);
                }
            }
        }
        let finished: Vec<Uuid> = active
            .keys()
            .copied()
            .filter(|id| !seen.contains(id))
            .collect();
        for id in finished {
            if let Some(mut task) = active.remove(&id) {
                task.status = RunStatus::Done;
                task.updated_at = now;
                let _ = store.upsert_task(&task);
            }
        }
    }

    pub(super) fn host_helpers(self: &Arc<Self>, store: &Store) {
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let mut runs = self.runs.lock().unwrap();
        for request in store.claim_task_requests().unwrap_or_default() {
            self.start_helper(store, request, &mut runs);
        }
        let cancelled = store.cancelled_task_requests().unwrap_or_default();
        let mut stop = Vec::new();
        for (id, turn) in self.helpers.lock().unwrap().iter_mut() {
            if cancelled.contains(id) && turn.from_leader {
                turn.stopping(AGENT_EXITED);
                stop.push(*id);
            } else if turn.expired() {
                stop.push(*id);
            }
        }
        for id in cancelled {
            if !runs.contains_key(&id) {
                let _ = store.remove_task_request(id);
            }
        }
        for id in stop {
            if let Some(run) = runs.get_mut(&id) {
                run.restart = None;
                run.handle.cancel();
            }
        }
    }

    fn start_helper(
        self: &Arc<Self>,
        store: &Store,
        request: TaskRequest,
        runs: &mut HashMap<Uuid, Run>,
    ) {
        let id = request.task_id;
        let leader = request.spec.session_id;
        let deleted = self.log.lock().unwrap().is_deleted(leader);
        let turn = HelperTurn::delegated(store, id, request.timeout).filter(|_| !deleted);
        let Some(turn) = turn else {
            let _ = store.remove_task_request(id);
            return;
        };
        self.helpers.lock().unwrap().insert(id, turn);
        let spec = host::run_spec(id, request.spec);
        let provider = spec.provider;
        // Ledaren skrev uppgiften, inte användaren.
        let sender = sc_core::Sender::Chat {
            agent: self.session_provider(leader),
            title: self.session_title_locked(runs, leader),
        };
        let opts = StartOptions {
            ordered: Some(request.trusted),
            sender: Some(sender),
            ..Default::default()
        };
        if let Err(e) = self.start_locked_with(spec, runs, opts) {
            self.end_turn(id, &e);
            start_failed(self, id, provider, e);
            let _ = self.tx.send(self.sessions_msg_locked(runs));
        }
    }

    /// Turen kom aldrig igång.
    pub(super) fn end_turn(&self, id: Uuid, error: &str) {
        let Some(mut turn) = self.helpers.lock().unwrap().remove(&id) else {
            return;
        };
        if let Some(store) = self.store() {
            let message = error.to_string();
            let event = AgentEvent::Error {
                quota: false,
                message,
            };
            turn.apply(&store, &RunOutput::Event(event));
            turn.apply(&store, &RunOutput::Exit(RunStatus::Error));
            let _ = store.remove_task_request(id);
        }
    }

    /// Ledaren stoppades: dess hjälpagenter stoppas och väntande rapporter rensas.
    /// Turer som användaren startat får gå klart. Returnerar `true` om någon hjälpagent stoppades.
    pub(super) fn end_helpers(&self, runs: &mut HashMap<Uuid, Run>, leader: Uuid) -> bool {
        let Some(store) = self.store() else {
            return false;
        };
        let mut keep = Vec::new();
        let mut stopped = false;
        for (id, turn) in self.helpers.lock().unwrap().iter_mut() {
            if turn.leader() != leader {
                continue;
            }
            if !turn.from_leader {
                keep.push(*id);
            } else if let Some(run) = runs.get_mut(id) {
                turn.stopping(AGENT_EXITED);
                run.restart = None;
                run.handle.cancel();
                stopped = true;
            }
        }
        let had_running = stopped
            || store.tasks(leader).ok().is_some_and(|tasks| {
                tasks
                    .iter()
                    .any(|t| t.status == RunStatus::Running && !keep.contains(&t.id))
            })
            || store.active_task_requests(leader).unwrap_or(0) > 0;
        let _ = store.fail_running_tasks_except(leader, AGENT_EXITED, &keep);
        let _ = store.remove_task_requests(Some(leader));
        let _ = store.clear_task_reports(leader);
        had_running
    }

    /// Läser högst antal tidigare misslyckade startförsök för de här rapportraderna.
    pub(super) fn report_attempts(&self, task_ids: &[Uuid]) -> u32 {
        let Ok(conn) = Connection::open(&self.db_path) else {
            return 0;
        };
        let _ = conn.busy_timeout(std::time::Duration::from_secs(10));
        task_ids
            .iter()
            .filter_map(|id| {
                conn.query_row(
                    "SELECT attempts FROM task_reports WHERE task_id=?1",
                    [id.to_string()],
                    |r| r.get::<_, i64>(0),
                )
                .ok()
            })
            .map(|a| a.max(0) as u32)
            .max()
            .unwrap_or(0)
    }

    /// Levererar förfallna hjälparrapporter till ledarchattar på den här daemonen.
    pub fn poll_task_reports(self: &Arc<Self>) {
        self.poll_task_reports_at(sc_core::now());
    }

    pub fn poll_task_reports_at(self: &Arc<Self>, now: i64) {
        if self.updater.restarting() || self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let Some(store) = self.store() else {
            return;
        };
        self.poll_task_reports_with(&store, now);
    }

    pub(super) fn poll_task_reports_with(self: &Arc<Self>, store: &Store, now: i64) {
        if self.updater.restarting() || self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let due = store.due_task_reports(now).unwrap_or_default();
        for (id, _) in due {
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            let mut runs = self.runs.lock().unwrap();
            if self.updater.restarting() {
                return;
            }
            if runs.contains_key(&id) {
                continue;
            }
            let target = {
                let log = self.log.lock().unwrap();
                match self.auto_target(store, &log, id) {
                    wakeups::AutoTarget::Ready(spec) => {
                        let pending_restart = log.has_update_start(id).unwrap_or(false);
                        let auto_queue = !log.is_paused(id).unwrap_or(false)
                            && log.queue(id).ok().is_some_and(|q| {
                                q.0.iter().any(|m| !spec.yolo || !m.no_full_access)
                            });
                        // En automatisk tur skulle ta bort frågan som användaren svarar på.
                        let asked = log
                            .unanswered_since(id)
                            .is_some_and(|at| now < at.saturating_add(QUESTION_HOLD_SECS));
                        if pending_restart || auto_queue || asked {
                            wakeups::AutoTarget::Skip
                        } else {
                            wakeups::AutoTarget::Ready(spec)
                        }
                    }
                    other => other,
                }
            };
            let spec = match target {
                wakeups::AutoTarget::Ready(spec) => *spec,
                wakeups::AutoTarget::Drop => {
                    let _ = store.clear_task_reports(id);
                    continue;
                }
                wakeups::AutoTarget::Skip => continue,
            };
            if self.is_quota_stopped(store, id) {
                continue;
            }
            // Kontrollera under `runs`-låset så att ett samtidigt Cancel inte tävlar med starten.
            let Some((_, finished)) = store
                .due_task_reports(now)
                .unwrap_or_default()
                .into_iter()
                .find(|(leader, _)| *leader == id)
            else {
                continue;
            };
            let task_ids: Vec<Uuid> = finished.iter().map(|t| t.id).collect();
            let still_running = store.waiting_helpers(id).unwrap_or(0);
            let prompt = sc_core::helper_report::prompt(&finished, still_running);
            let provider = spec.provider;
            let sender = sc_core::Sender::helpers(finished.iter().map(|t| t.provider));
            match self.start_auto_turn(spec, prompt, &mut runs, TurnKind::HelperReport, sender) {
                Ok(()) => {
                    let _ = store.complete_task_reports(&task_ids);
                    drop(runs);
                    let _ = self.tx.send(self.sessions_msg());
                }
                Err(e) => {
                    let prior = self.report_attempts(&task_ids);
                    let backoff = retry_backoff_secs(prior);
                    let attempts = store
                        .fail_task_reports(&task_ids, now.saturating_add(backoff))
                        .unwrap_or(MAX_START_ATTEMPTS);
                    if attempts >= MAX_START_ATTEMPTS {
                        let _ = store.complete_task_reports(&task_ids);
                        start_failed(
                            self,
                            id,
                            provider,
                            format!("Helper report failed after {attempts} attempts: {e}"),
                        );
                    } else {
                        eprintln!("Helper report start failed for {id} (attempt {attempts}): {e}");
                    }
                }
            }
        }
    }

    /// Gör en hjälpagents tur till en vanlig chattur: aldrig delegering, alltid i dess egen
    /// mapp. Returnerar uppgiften om `run` gäller en hjälpagent.
    pub(super) fn helper_turn(
        &self,
        store: &Store,
        run: &mut RunSpec,
    ) -> Result<Option<Task>, String> {
        let id = run.session_id;
        let Some(task) = store.task(id).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        run.delegation = false;
        run.instructions = None;
        run.edits_only = false;
        run.hidden = false;
        run.workdir = run_dir(&task);
        let mut helpers = self.helpers.lock().unwrap();
        if let std::collections::hash_map::Entry::Vacant(entry) = helpers.entry(id) {
            if run.resume.is_none() {
                run.prompt = host::with_task(&task, &run.prompt);
            }
            if let Some(turn) = HelperTurn::follow_up(store, id).map_err(|e| e.to_string())? {
                entry.insert(turn);
            }
        }
        drop(helpers);
        Ok(Some(task))
    }

    /// Innan någon läser eller skriver i en hjälpagents chat ska den finnas här.
    pub(super) fn open_helper(self: &Arc<Self>, id: Uuid) {
        let Some(store) = self.store() else { return };
        if !matches!(store.task(id), Ok(Some(_))) {
            return;
        }
        if matches!(store.task_request_state(id), Ok(Some(s)) if s == "new") {
            self.host_helpers(&store);
        }
        let known = {
            let log = self.log.lock().unwrap();
            log.is_deleted(id) || log.last_seq(id) > 0
        };
        let Ok(Some(task)) = store.task(id) else {
            return;
        };
        if known || task.status == RunStatus::Running {
            return;
        }
        // En hjälpagent från före den här versionen: bygg chatten ur uppgiften.
        let spec = RunSpec {
            continue_on_reset: None,
            session_id: id,
            provider: task.provider,
            model: task.model.clone(),
            workdir: run_dir(&task),
            prompt: task.prompt.clone(),
            resume: None,
            yolo: false,
            delegation: false,
            effort: None,
            instructions: None,
            edits_only: false,
            hidden: false,
            mode: RunMode::Manual,
            images: Vec::new(),
            attachments: Vec::new(),
            account: None,
        };
        {
            let log = self.log.lock().unwrap();
            if log.record_start(&spec).is_err() || log.set_parent(id, task.session_id).is_err() {
                return;
            }
        }
        let title = self.session_title(task.session_id);
        let leader = self
            .session_provider(task.session_id)
            .map(|agent| (agent, title.as_str()));
        for event in sc_core::summary::replay(&task, leader) {
            self.emit(id, task.provider, |seq| ServerMsg::Event {
                at: task.created_at / 1000,
                session_id: id,
                seq,
                event,
            });
        }
        self.emit(id, task.provider, |seq| ServerMsg::Done {
            at: task.updated_at / 1000,
            session_id: id,
            seq,
            status: task.status,
        });
    }
}

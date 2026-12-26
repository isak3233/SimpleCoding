//! Hjälpagenter som ledaren beställt. De körs som vanliga chattar med uppgiftens id, så
//! att klienterna kan öppna dem och skriva till dem med de vanliga meddelandena.

use super::*;
use sc_core::Task;
use sc_mcp::host::{self, HelperTurn};
use sc_store::{Store, TaskRequest};

const POLL: std::time::Duration = std::time::Duration::from_millis(300);
const WAKEUP_POLL: std::time::Duration = std::time::Duration::from_secs(1);
pub(super) const AGENT_EXITED: &str = "Agent exited";

/// Kör beställningar av hjälpagenter och schemalagda väckningar tills daemonen släpps.
pub(super) fn serve(daemon: std::sync::Weak<Daemon>, delegates: bool) {
    std::thread::spawn(move || {
        // Samma anslutning hela tiden, i stället för att öppna databasen vid varje varv.
        let mut store = None;
        let mut last_wakeup = std::time::Instant::now()
            .checked_sub(WAKEUP_POLL)
            .unwrap_or_else(std::time::Instant::now);
        while let Some(d) = daemon.upgrade() {
            // Beställningar och avbrott kommer bara från en körande ledare.
            if delegates && !d.runs.lock().unwrap().is_empty() {
                store = store.or_else(|| d.store());
                if let Some(store) = &store {
                    d.host_helpers(store);
                }
            }
            if last_wakeup.elapsed() >= WAKEUP_POLL {
                d.poll_wakeups();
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
        if let Err(e) = self.start_locked(spec, runs, Some(request.trusted)) {
            self.end_turn(id, &e);
            start_failed(self, id, provider, e);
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

    /// Ledaren är slut: dess hjälpagenter stoppas. Turer som användaren startat får gå klart.
    pub(super) fn end_helpers(&self, runs: &mut HashMap<Uuid, Run>, leader: Uuid) {
        let Some(store) = self.store() else { return };
        let mut keep = Vec::new();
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
            }
        }
        let _ = store.fail_running_tasks_except(leader, AGENT_EXITED, &keep);
        let _ = store.remove_task_requests(Some(leader));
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
        };
        {
            let log = self.log.lock().unwrap();
            if log.record_start(&spec).is_err() || log.set_parent(id, task.session_id).is_err() {
                return;
            }
        }
        for event in sc_core::summary::replay(&task) {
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

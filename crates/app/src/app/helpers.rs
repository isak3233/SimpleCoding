//! Hjälpagenter i sidopanelen (fäll ut en chat och se agenterna den startat) och
//! "Summarize": en kort AI-sammanfattning av vad chatten gör och har gjort.

use super::*;
use sc_adapters::process::Permissions;
use sc_core::Task;
use sc_core::summary;
pub use sc_core::summary::summary_id;
use sc_mcp::host::{self, HelperTurn};
use sc_store::TaskRequest;

const AGENT_EXITED: &str = "Agent exited";
pub(crate) const APP_CLOSED_HELPER: &str = "SimpleCoding was closed while this helper was running.";
pub(crate) const OLD_AGENT_SERVICE: &str =
    "Update the agent service on the VM to write to this helper.";

#[derive(Default)]
pub(crate) struct ProjectNotes {
    project_id: Option<Uuid>,
    target: Target,
    project: String,
    workdir: String,
    tab: i32,
    show_all: bool,
    roadmap: Option<String>,
    fixes: Option<String>,
    status: String,
    loading: bool,
    request_id: u64,
}

#[derive(Default, Clone)]
pub(crate) struct ProjectNoteCache {
    roadmap: Option<String>,
    fixes: Option<String>,
    loading: bool,
    status: String,
}

fn read_local_notes(workdir: &std::path::Path) -> (Option<String>, Option<String>, String) {
    let read_one = |name: &str| match std::fs::read_to_string(workdir.join(name)) {
        Ok(text) => (Some(text), None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (None, None),
        Err(e) => (None, Some(format!("Could not read {name}: {e}"))),
    };
    let (roadmap, r_err) = read_one("ROADMAP.md");
    let (fixes, f_err) = read_one("FIXES.md");
    let status = [r_err, f_err]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    (roadmap, fixes, status)
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn parse_remote_notes(out: &str, marker: &str) -> (Option<String>, Option<String>) {
    let (roadmap_part, fixes_part) = out.split_once(marker).unwrap_or((out, ""));
    let clean = |s: &str| {
        let trimmed = s.trim_matches(['\r', '\n']);
        (!trimmed.trim().is_empty()).then(|| trimmed.to_string())
    };
    (clean(roadmap_part), clean(fixes_part))
}

/// Markerar lokala hjälpagenter som körde när appen stängdes eller kraschade som avbrutna,
/// och låter deras rapportrader ligga kvar så att ledaren får besked vid start.
pub(crate) fn recover_startup(store: &Store) {
    let _ = store.reset_running();
    let _ = store.fail_local_running_tasks(APP_CLOSED_HELPER);
    let _ = store.remove_task_requests(None);
}

/// Mappen för en hjälpagent som saknar chat. Uppgiftsraden kan vara synkad från en annan
/// dator, så den får bara peka in i projektet eller på ett av våra egna worktrees.
fn helper_dir(parent: &Session, task: &Task) -> String {
    let dir = task
        .worktree
        .as_deref()
        .map_or(task.workdir.as_str(), host::worktree_path);
    if parent.target != Target::Local {
        return dir.to_string();
    }
    let path = std::path::Path::new(dir);
    let own = std::path::Path::new(&parent.workdir);
    let plain = !path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir));
    let allowed = plain
        && (path.starts_with(sc_core::data_dir().join("worktrees"))
            || path.starts_with(own)
            || sc_adapters::git_root(own).is_some_and(|root| path.starts_with(root)));
    if allowed { dir } else { &parent.workdir }.to_string()
}

/// Collapsible helper-agent group under a chat in the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum HelperGroup {
    InProgress,
    Done,
}

impl HelperGroup {
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::InProgress => "running",
            Self::Done => "done",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<Self> {
        match id {
            "running" => Some(Self::InProgress),
            "done" => Some(Self::Done),
            _ => None,
        }
    }

    pub(crate) fn of(status: RunStatus) -> Self {
        match status {
            RunStatus::Running => Self::InProgress,
            _ => Self::Done,
        }
    }

    pub(crate) fn default_open(self) -> bool {
        match self {
            Self::InProgress => true,
            Self::Done => false,
        }
    }

    pub(crate) fn title(self, count: usize) -> String {
        match self {
            Self::InProgress => format!("In progress ({count})"),
            Self::Done => format!("Done ({count})"),
        }
    }
}

/// Split helper tasks into "In progress" (running) and "Done" (every other status),
/// keeping relative order within each group.
pub(crate) fn split_tasks(tasks: &[sc_core::Task]) -> (Vec<&sc_core::Task>, Vec<&sc_core::Task>) {
    let mut in_progress = Vec::new();
    let mut done = Vec::new();
    for t in tasks {
        match HelperGroup::of(t.status) {
            HelperGroup::InProgress => in_progress.push(t),
            HelperGroup::Done => done.push(t),
        }
    }
    (in_progress, done)
}

/// Per-(chat, group) open/collapsed overrides in the sidebar. Defaults to "In progress"
/// open and "Done" collapsed.
#[derive(Default, Debug, Clone)]
pub(crate) struct GroupOpenState {
    overrides: HashMap<(Uuid, HelperGroup), bool>,
}

impl GroupOpenState {
    pub(crate) fn is_open(&self, chat: Uuid, group: HelperGroup) -> bool {
        self.overrides
            .get(&(chat, group))
            .copied()
            .unwrap_or_else(|| group.default_open())
    }

    pub(crate) fn toggle(&mut self, chat: Uuid, group: HelperGroup) -> bool {
        let next = !self.is_open(chat, group);
        self.overrides.insert((chat, group), next);
        next
    }

    pub(crate) fn remove_chat(&mut self, chat: Uuid) {
        self.overrides.retain(|(id, _), _| *id != chat);
    }
}

/// Sidebar chat expansion state: auto-opens when a helper is running, and keeps a user
/// collapse until a new helper starts from having none running.
#[derive(Default, Debug, Clone)]
pub(crate) struct ChatHelperExpansion {
    expanded: HashSet<Uuid>,
    collapsed: HashSet<Uuid>,
}

impl ChatHelperExpansion {
    pub(crate) fn is_open(&self, chat: Uuid, total: usize, running: usize) -> bool {
        total > 0
            && !self.collapsed.contains(&chat)
            && (self.expanded.contains(&chat) || running > 0)
    }

    pub(crate) fn toggle(&mut self, chat: Uuid, total: usize, running: usize) -> bool {
        if self.is_open(chat, total, running) {
            self.expanded.remove(&chat);
            self.collapsed.insert(chat);
            false
        } else {
            self.collapsed.remove(&chat);
            self.expanded.insert(chat);
            true
        }
    }

    /// Reconcile running helper counts; a collapsed chat only auto-opens again when a new
    /// helper starts from having zero running.
    pub(crate) fn reconcile_counts(
        &mut self,
        prev: &HashMap<Uuid, (usize, usize)>,
        next: &HashMap<Uuid, (usize, usize)>,
    ) {
        for (id, &(_total, running)) in next {
            let prev_running = prev.get(id).map_or(0, |&(_, r)| r);
            if prev_running == 0 && running > 0 {
                self.collapsed.remove(id);
            }
        }
    }

    pub(crate) fn remove_chat(&mut self, chat: Uuid) {
        self.expanded.remove(&chat);
        self.collapsed.remove(&chat);
    }
}

fn activity(i: &chat::Item) -> summary::Activity<'_> {
    summary::Activity {
        role: i.msg.role,
        title: &i.msg.title,
        body: &i.msg.body,
        open: i.open,
    }
}

impl App {
    // ---- Hjälpagenter i sidopanelen ----

    /// Chattar som ska visas utfällda: valda av användaren, eller med körande hjälpagenter.
    pub(crate) fn expanded_tasks(&self) -> HashMap<Uuid, Vec<sc_core::Task>> {
        self.task_counts
            .iter()
            .filter(|(id, (total, running))| self.chat_helpers.is_open(**id, *total, *running))
            .map(|(id, _)| (*id, self.store.tasks(*id).unwrap_or_default()))
            .collect()
    }

    pub(crate) fn sync_task_counts(&mut self) -> bool {
        let mut counts = self.store.task_counts().unwrap_or_default();
        let mut waiting = self.store.waiting_helper_counts().unwrap_or_default();
        for s in &self.sessions {
            if let Target::Remote { name } = &s.target {
                if let Some(info) = self.remote.remote_session_info(name, s.id) {
                    let active = info.active_helpers() as usize;
                    if info.helper_total > 0 || active > 0 {
                        counts
                            .entry(s.id)
                            .or_insert((info.helper_total as usize, active));
                    }
                    if info.helper_running > 0 {
                        waiting.insert(s.id, info.helper_running as usize);
                    }
                } else if let Some(&(_, running)) = counts.get(&s.id)
                    && running > 0
                {
                    waiting.insert(s.id, running);
                }
            }
        }
        let changed = counts != self.task_counts || waiting != self.waiting_counts;
        if counts != self.task_counts {
            self.chat_helpers
                .reconcile_counts(&self.task_counts, &counts);
            self.task_counts = counts;
        }
        self.waiting_counts = waiting;
        changed
    }

    pub fn toggle_chat_tasks(&mut self, id: Uuid) {
        let (total, running) = self.task_counts.get(&id).copied().unwrap_or((0, 0));
        self.chat_helpers.toggle(id, total, running);
        self.refresh_sidebar();
    }

    pub fn toggle_sidebar_group(&mut self, chat_id: Uuid, group: &str) {
        if let Some(group) = HelperGroup::from_id(group) {
            self.sidebar_groups.toggle(chat_id, group);
            self.refresh_sidebar();
        }
    }

    /// Läser om antalet uppgifter och uppdaterar sidopanelen om något ändrats.
    pub(crate) fn poll_helpers(&mut self) {
        self.scan_terminal_helpers();
        if self.sync_task_counts() {
            self.refresh_sidebar();
            if self.current.is_some() {
                self.show_chat();
            }
        }
    }

    fn scan_terminal_helpers(&mut self) {
        use std::cell::RefCell;
        use std::time::{Duration, Instant};
        thread_local! {
            static STATE: RefCell<(Instant, HashMap<Uuid, Task>)> =
                RefCell::new((Instant::now() - Duration::from_secs(10), HashMap::new()));
        }
        let leaders: Vec<(Uuid, u32, String)> = self
            .runs
            .iter()
            .filter_map(|(&id, run)| {
                let RunCtl::Local(h) = &run.ctl else {
                    return None;
                };
                let workdir = self.session(id)?.workdir.clone();
                Some((id, h.pid(), workdir))
            })
            .collect();
        STATE.with_borrow_mut(|(last, active)| {
            if leaders.is_empty() && active.is_empty() {
                return;
            }
            if last.elapsed() < Duration::from_secs(3) {
                return;
            }
            *last = Instant::now();
            let now = sc_core::now();
            let mut seen = HashSet::new();
            for (session_id, pid, workdir) in leaders {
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
                    if self.store.upsert_task(&task).is_ok() {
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
                    let _ = self.store.upsert_task(&task);
                }
            }
        });
    }

    // ---- Hjälpagenternas chattar ----

    /// Chatten som startade `id`, om `id` är en hjälpagents chat.
    pub(crate) fn parent_of(&self, id: Uuid) -> Option<Uuid> {
        self.helper_sessions.get(&id).and_then(|s| s.parent)
    }

    pub(crate) fn helpers_of(&self, parent: Uuid) -> Vec<Uuid> {
        self.helper_sessions
            .values()
            .filter(|s| s.parent == Some(parent))
            .map(|s| s.id)
            .collect()
    }

    pub fn select_task(&mut self, id: Uuid) {
        let Some(parent) = self.ensure_helper(id) else {
            return;
        };
        if let Ok(Some(task)) = self.store.task(id) {
            let group = HelperGroup::of(task.status);
            if !self.sidebar_groups.is_open(parent, group) {
                self.sidebar_groups.toggle(parent, group);
            }
        }
        self.select_chat(id);
        if let Some(vm) = self.vm_of(id) {
            crate::remote::open_helper(self, &vm, id);
        }
    }

    pub fn back_to_parent(&mut self) {
        if let Some(parent) = self.current.and_then(|id| self.parent_of(id)) {
            self.select_chat(parent);
        }
    }

    /// Ser till att uppgiften har en chat och returnerar chatten som startade den. En
    /// hjälpagent från före den här versionen får uppdrag, logg och resultat som rader.
    pub(crate) fn ensure_helper(&mut self, id: Uuid) -> Option<Uuid> {
        if matches!(self.store.task_request_state(id), Ok(Some(s)) if s == "new") {
            self.host_helpers();
        }
        if let Some(parent) = self.parent_of(id) {
            return Some(parent);
        }
        if let Ok(Some(s)) = self.store.session(id) {
            let parent = s.parent?;
            self.helper_sessions.insert(id, s);
            return Some(parent);
        }
        let task = self.store.task(id).ok().flatten()?;
        let parent = self.store.session(task.session_id).ok().flatten()?;
        let mut session = self.helper_session(&parent, &task);
        if parent.target != Target::Local {
            // Det ledaren hade, hade också hjälpagenten.
            session.yolo = parent.yolo;
            if parent.mode == RunMode::Auto {
                session.mode = RunMode::Auto;
            }
        }
        self.add_helper(session)?;
        if parent.target == Target::Local {
            let leader = Some((parent.leader, parent.title.as_str()));
            for event in summary::replay(&task, leader) {
                let messages = self.transcript(id).apply(&event);
                self.persist(&messages);
            }
            let messages = self.transcript(id).finish_at(None, task.status);
            self.persist(&messages);
        }
        Some(parent.id)
    }

    fn helper_session(&self, parent: &Session, task: &Task) -> Session {
        Session {
            id: task.id,
            project_id: parent.project_id,
            title: title_from(&task.prompt),
            leader: task.provider,
            model: task.model.clone(),
            workdir: helper_dir(parent, task),
            target: parent.target.clone(),
            yolo: false,
            remote_control: false,
            conversation_id: None,
            status: task.status,
            updated_at: task.updated_at,
            archived: false,
            effort: None,
            workflow: None,
            mode: RunMode::Manual,
            parent: Some(parent.id),
            created_by: None,
            continue_on_reset: false,
            account: None,
        }
    }

    fn add_helper(&mut self, session: Session) -> Option<()> {
        if let Err(e) = self.store.upsert_session(&session) {
            self.status(format!("Could not open the helper: {e}"));
            return None;
        }
        self.helper_sessions.insert(session.id, session);
        Some(())
    }

    // ---- Appen som värd för hjälpagenter ----

    /// Kör det ledarnas MCP-servrar har beställt. Anropas ofta.
    pub fn host_helpers(&mut self) {
        for request in self.store.claim_task_requests().unwrap_or_default() {
            self.start_helper(request);
        }
        let cancelled = self.store.cancelled_task_requests().unwrap_or_default();
        let mut stop = Vec::new();
        for (id, turn) in &mut self.helper_turns {
            if cancelled.contains(id) && turn.from_leader {
                turn.stopping(AGENT_EXITED);
                stop.push(*id);
            } else if turn.expired() {
                stop.push(*id);
            }
        }
        for id in cancelled {
            if !self.runs.contains_key(&id) {
                let _ = self.store.remove_task_request(id);
            }
        }
        for id in stop {
            self.restart.remove(&id);
            if let Some(run) = self.runs.get(&id) {
                run.ctl.cancel();
            }
        }
    }

    fn start_helper(&mut self, request: TaskRequest) {
        let id = request.task_id;
        let parent = self.store.session(request.spec.session_id).ok().flatten();
        let turn = HelperTurn::delegated(&self.store, id, request.timeout);
        let task = self.store.task(id).ok().flatten();
        let (Some(parent), Some(turn), Some(task)) = (parent, turn, task) else {
            let _ = self.store.remove_task_request(id);
            return;
        };
        let spec = host::run_spec(id, request.spec);
        let mut session = self.helper_session(&parent, &task);
        session.workdir.clone_from(&spec.workdir);
        session.yolo = spec.yolo;
        session.mode = spec.mode;
        session.effort.clone_from(&spec.effort);
        if self.add_helper(session).is_none() {
            return;
        }
        self.helper_turns.insert(id, turn);
        // Ledaren skrev uppgiften, inte användaren.
        let sender = sc_core::Sender::chat(parent.leader, &parent.title);
        let message = self
            .transcript(id)
            .prompt_from(None, &task.prompt, sender.clone());
        self.persist(&[message]);
        crate::remote::publish(
            self,
            id,
            &RunOutput::Event(AgentEvent::User {
                sender: Some(sender),
                during_work: false,
                text: task.prompt.clone(),
            }),
        );
        let permissions = Permissions {
            allowed: self.store.allowed_tools(id),
            trusted: request.trusted,
            ..Default::default()
        };
        let spawned = sc_adapters::spawn_turn(permissions, &spec, None, move |out| {
            post(move |app| app.on_output(id, out))
        });
        match spawned {
            Ok(handle) => {
                self.runs.insert(
                    id,
                    Running {
                        ctl: RunCtl::Local(handle),
                        yolo: spec.yolo,
                        mode: spec.mode,
                        learns: (false, false),
                        auto_resume: false,
                        quota_gen: None,
                        _bridge_lease: None,
                    },
                );
            }
            Err(message) => {
                let event = AgentEvent::Error {
                    quota: false,
                    message,
                };
                self.on_output(id, RunOutput::Event(event));
                self.on_output(id, RunOutput::Exit(RunStatus::Error));
            }
        }
        self.sync_task_counts();
        self.refresh_sidebar();
        if self.current == Some(id) || self.current == Some(parent.id) {
            self.show_chat();
        }
    }

    /// Uppgiftsraden följer turen. `false`: händelsen ska inte visas i chatten.
    pub(crate) fn record_helper(&mut self, id: Uuid, out: &RunOutput) -> bool {
        // Svaret på en fråga som redan avvisats.
        if let RunOutput::Event(AgentEvent::ApprovalResolved { by, .. }) = out
            && by == "Helper"
        {
            return false;
        }
        let Some(turn) = self.helper_turns.get_mut(&id) else {
            return true;
        };
        turn.apply(&self.store, out);
        let from_leader = turn.from_leader;
        if matches!(out, RunOutput::Exit(_)) {
            self.helper_turns.remove(&id);
            let _ = self.store.remove_task_request(id);
        } else if from_leader
            && let RunOutput::Event(AgentEvent::ApprovalRequested { request }) = out
            && let Some(run) = self.runs.get(&id)
            && let RunCtl::Local(handle) = &run.ctl
        {
            handle.answer(host::refusal(request.id.clone()), "Helper");
            return false;
        }
        true
    }

    /// Stoppar en lokal ledarchats hjälpagenter (t.ex. när användaren stoppar chatten).
    /// Turer som användaren startat får gå klart. Returnerar `true` om något stoppades.
    pub(crate) fn end_helpers(&mut self, leader: Uuid) -> bool {
        if self
            .session(leader)
            .is_some_and(|s| s.target != Target::Local)
        {
            return false;
        }
        let mut stopped = false;
        let mut keep = Vec::new();
        for id in self.helpers_of(leader) {
            match self.helper_turns.get_mut(&id) {
                Some(turn) if turn.from_leader => {
                    turn.stopping(AGENT_EXITED);
                    stopped = true;
                    if let Some(run) = self.runs.get(&id) {
                        run.ctl.cancel();
                    }
                }
                _ if self.runs.contains_key(&id) => keep.push(id),
                _ => {}
            }
        }
        if self.store.has_running_tasks(leader).unwrap_or(false)
            || self.store.active_task_requests(leader).unwrap_or(0) > 0
        {
            stopped = true;
        }
        let _ = self
            .store
            .fail_running_tasks_except(leader, AGENT_EXITED, &keep);
        let _ = self.store.remove_task_requests(Some(leader));
        let _ = self.store.clear_task_reports(leader);
        self.report_attempts.remove(&leader);
        stopped
    }

    /// Glömmer hjälpagenterna till en chat som tas bort.
    pub(crate) fn forget_helpers(&mut self, parent: Uuid) {
        let _ = self.store.remove_task_requests(Some(parent));
        let _ = self.store.clear_task_reports(parent);
        self.report_attempts.remove(&parent);
        for id in self.helpers_of(parent) {
            if let Some(run) = self.runs.remove(&id) {
                run.ctl.cancel();
            }
            self.helper_turns.remove(&id);
            self.user_turns.remove(&id);
            self.restart.remove(&id);
            let _ = crate::remote::outbox::clear(&self.store, id);
            self.queued.remove(&id);
            self.paused_queues.remove(&id);
            self.save_queue(id);
            self.flows.remove(&id);
            self.transcripts.remove(&id);
            self.helper_sessions.remove(&id);
            if self.current == Some(id) {
                self.current = None;
            }
        }
    }

    /// En äldre agenttjänst har ingen historik: visa det uppgiftsraden vet.
    /// En hjälpagent som inte går att följa: ingen körning, och uppgiftens status.
    pub(crate) fn end_helper_run(&mut self, id: Uuid) {
        self.runs.remove(&id);
        if let Ok(Some(task)) = self.store.task(id) {
            self.update_session(id, |s| s.status = task.status);
        }
        if self.current == Some(id) {
            self.show_chat();
        }
        self.refresh_sidebar();
    }

    pub(crate) fn show_task_rows(&mut self, id: Uuid) {
        if !self.store.messages(id).is_ok_and(|m| m.is_empty()) {
            return;
        }
        let Ok(Some(task)) = self.store.task(id) else {
            return;
        };
        let parent = self.store.session(task.session_id).ok().flatten();
        let leader = parent.as_ref().map(|p| (p.leader, p.title.as_str()));
        for event in summary::replay(&task, leader) {
            let messages = self.transcript(id).apply(&event);
            self.persist(&messages);
        }
        if task.status != RunStatus::Running {
            let messages = self.transcript(id).finish_at(None, task.status);
            self.persist(&messages);
        }
        if self.current == Some(id) {
            self.show_chat();
        }
    }

    /// Kan användaren få en notis om en körning i `id`? Inte om ledaren startade den.
    pub(crate) fn may_notify(&self, id: Uuid) -> bool {
        self.parent_of(id).is_none() || self.user_turns.contains(&id)
    }

    // ---- Projektanteckningar (ROADMAP.md / FIXES.md) ----

    pub fn open_home(&mut self) {
        self.current = None;
        self.home_project = None;
        self.window.set_home_project_id("".into());
        self.show_chat();
        self.refresh_sidebar();
        self.refresh_project_overview();
    }

    pub fn open_home_project(&mut self, project_id: Uuid) {
        let Some(project) = self.projects.iter().find(|p| p.id == project_id).cloned() else {
            return;
        };
        self.current = None;
        self.home_project = Some(project_id);
        self.notes.project_id = Some(project.id);
        self.notes.target = project.target.clone();
        self.notes.workdir = project.path.clone();
        self.notes.project = project.name.clone();
        self.notes.tab = 0;
        if let Some(cached) = self.project_notes.get(&project_id) {
            self.notes.roadmap.clone_from(&cached.roadmap);
            self.notes.fixes.clone_from(&cached.fixes);
            self.notes.status.clone_from(&cached.status);
            self.notes.loading = cached.loading;
        } else {
            self.notes.roadmap = None;
            self.notes.fixes = None;
            self.notes.status.clear();
            self.notes.loading = false;
        }
        self.window
            .set_home_project_id(project.id.to_string().into());
        self.window
            .set_home_project_location(project.target.label().into());
        self.show_chat();
        self.refresh_sidebar();
        self.show_notes();
        self.refresh_notes_for_target(project.id, project.target, project.path, project.name);
    }

    pub fn close_home_project(&mut self) {
        self.home_project = None;
        self.window.set_home_project_id("".into());
        self.show_project_overview();
    }

    pub fn refresh_project_overview(&mut self) {
        let projects = self.projects.clone();
        for p in &projects {
            if sc_core::is_standalone_project(p.id, &p.target) {
                continue;
            }
            match &p.target {
                Target::Local => {
                    let dir = std::path::Path::new(&p.path);
                    if dir.is_dir() {
                        sc_core::notes::ensure_project_files(dir);
                        let (roadmap, fixes, status) = read_local_notes(dir);
                        self.project_notes.insert(
                            p.id,
                            ProjectNoteCache {
                                roadmap,
                                fixes,
                                loading: false,
                                status,
                            },
                        );
                    } else {
                        self.project_notes.insert(
                            p.id,
                            ProjectNoteCache {
                                roadmap: None,
                                fixes: None,
                                loading: false,
                                status: "Folder not found".into(),
                            },
                        );
                    }
                }
                Target::Remote { name } => {
                    let sent = crate::remote::read_vm_notes(self, name, &p.path);
                    let entry = self.project_notes.entry(p.id).or_default();
                    if sent {
                        entry.loading = true;
                        entry.status.clear();
                    } else if entry.roadmap.is_none() && entry.fixes.is_none() {
                        entry.loading = false;
                        entry.status = "VM offline".into();
                    }
                }
            }
        }
        self.show_project_overview();
    }

    pub(crate) fn show_project_overview(&self) {
        let mut projects: Vec<&Project> = self
            .projects
            .iter()
            .filter(|p| !sc_core::is_standalone_project(p.id, &p.target))
            .collect();
        projects.sort_by_key(|p| match &p.target {
            Target::Local => (0, String::new(), p.name.to_lowercase()),
            Target::Remote { name } => (1, name.to_lowercase(), p.name.to_lowercase()),
        });
        let mut total_r_open = 0i32;
        let mut total_f_open = 0i32;
        let rows: Vec<crate::ProjectOverviewRow> = projects
            .into_iter()
            .map(|p| {
                let cache = self.project_notes.get(&p.id);
                let (r_open, r_done) = cache
                    .and_then(|c| c.roadmap.as_deref())
                    .map_or((0, 0), sc_core::notes::counts);
                let (f_open, f_done) = cache
                    .and_then(|c| c.fixes.as_deref())
                    .map_or((0, 0), sc_core::notes::counts);
                total_r_open += r_open as i32;
                total_f_open += f_open as i32;
                let chat_count = self
                    .sessions
                    .iter()
                    .filter(|s| s.project_id == p.id && !s.archived)
                    .count() as i32;
                crate::ProjectOverviewRow {
                    id: p.id.to_string().into(),
                    name: p.name.as_str().into(),
                    path: p.path.as_str().into(),
                    location: match &p.target {
                        Target::Local => "Local".into(),
                        Target::Remote { name } => name.as_str().into(),
                    },
                    is_remote: p.target != Target::Local,
                    roadmap_open: r_open as i32,
                    roadmap_done: r_done as i32,
                    fixes_open: f_open as i32,
                    fixes_done: f_done as i32,
                    loading: cache.is_some_and(|c| c.loading),
                    status: cache.map_or("", |c| c.status.as_str()).into(),
                    chat_count,
                }
            })
            .collect();
        self.window
            .set_overview_projects(ModelRc::new(VecModel::from(rows)));
        self.window.set_overview_total_open_roadmap(total_r_open);
        self.window.set_overview_total_open_fixes(total_f_open);
        crate::overview::show(self);
    }

    pub fn open_notes(&mut self) {
        self.window.set_notes_open(true);
        self.refresh_notes();
    }

    pub fn open_notes_tab(&mut self, tab: i32) {
        self.notes.tab = if tab == 1 { 1 } else { 0 };
        self.window.set_notes_open(true);
        self.refresh_notes();
    }

    pub fn select_notes_tab(&mut self, tab: i32) {
        self.notes.tab = if tab == 1 { 1 } else { 0 };
        self.show_notes();
    }

    pub fn set_notes_show_all(&mut self, all: bool) {
        self.notes.show_all = all;
        self.show_notes();
    }

    pub fn refresh_note_counts(&mut self) {
        let Some(session) = self.current_session().cloned() else {
            self.window.set_show_notes_buttons(false);
            self.window.set_roadmap_open_count(0);
            self.window.set_fixes_open_count(0);
            return;
        };
        if session.parent.is_some()
            || sc_core::is_standalone_project(session.project_id, &session.target)
        {
            self.window.set_show_notes_buttons(false);
            self.window.set_roadmap_open_count(0);
            self.window.set_fixes_open_count(0);
            return;
        }
        self.window.set_show_notes_buttons(true);
        let workdir = session.workdir.clone();
        self.notes.project_id = Some(session.project_id);
        self.notes.target = session.target.clone();
        self.notes.workdir = workdir.clone();
        match session.target {
            Target::Local => {
                sc_core::notes::ensure_project_files(std::path::Path::new(&workdir));
                let (roadmap, fixes, status) = read_local_notes(std::path::Path::new(&workdir));
                self.notes.roadmap = roadmap;
                self.notes.fixes = fixes;
                self.notes.status = status;
                self.notes.loading = false;
                self.update_note_counts();
            }
            Target::Remote { name } => {
                let _ = crate::remote::read_vm_notes(self, &name, &workdir);
            }
        }
    }

    fn update_note_counts(&self) {
        let (r_open, r_done) = self
            .notes
            .roadmap
            .as_deref()
            .map_or((0, 0), sc_core::notes::counts);
        let (f_open, f_done) = self
            .notes
            .fixes
            .as_deref()
            .map_or((0, 0), sc_core::notes::counts);
        self.window.set_roadmap_open_count(r_open as i32);
        self.window.set_roadmap_done_count(r_done as i32);
        self.window.set_fixes_open_count(f_open as i32);
        self.window.set_fixes_done_count(f_done as i32);
    }

    pub(crate) fn on_notes_synced(
        &mut self,
        remote_workdir: &str,
        local_path: &str,
        roadmap: String,
        fixes: String,
    ) {
        let mut overview_changed = false;
        for p in &self.projects {
            if p.path == remote_workdir || (!local_path.is_empty() && p.path == local_path) {
                self.project_notes.insert(
                    p.id,
                    ProjectNoteCache {
                        roadmap: Some(roadmap.clone()),
                        fixes: Some(fixes.clone()),
                        loading: false,
                        status: String::new(),
                    },
                );
                overview_changed = true;
            }
        }
        if overview_changed {
            self.show_project_overview();
        }
        let cur = self.current_session().map(|s| s.workdir.clone());
        let matches = cur
            .as_deref()
            .is_some_and(|w| w == remote_workdir || (!local_path.is_empty() && w == local_path))
            || self.notes.workdir == remote_workdir
            || (!local_path.is_empty() && self.notes.workdir == local_path);
        if matches {
            self.notes.roadmap = Some(roadmap);
            self.notes.fixes = Some(fixes);
            self.notes.status.clear();
            self.notes.loading = false;
            self.update_note_counts();
            if self.window.get_notes_open() || self.home_project.is_some() {
                self.show_notes();
            }
        }
    }

    pub(crate) fn on_notes_error(&mut self, workdir: &str, error: String) {
        let mut overview_changed = false;
        for p in &self.projects {
            if p.path == workdir {
                let entry = self.project_notes.entry(p.id).or_default();
                entry.loading = false;
                entry.status = error.clone();
                overview_changed = true;
            }
        }
        if overview_changed {
            self.show_project_overview();
        }
        if self.notes.workdir == workdir {
            self.notes.loading = false;
            self.notes.status = error;
            if self.window.get_notes_open() || self.home_project.is_some() {
                self.show_notes();
            }
        }
    }

    pub fn refresh_notes(&mut self) {
        if let Some(pid) = self.home_project
            && self.current.is_none()
            && let Some(project) = self.projects.iter().find(|p| p.id == pid).cloned()
        {
            self.refresh_notes_for_target(project.id, project.target, project.path, project.name);
            return;
        }
        let Some(session) = self.current_session().cloned() else {
            self.window.set_notes_open(false);
            return;
        };
        let workdir = session.workdir.clone();
        let name = self
            .projects
            .iter()
            .find(|p| p.id == session.project_id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| Project::new(&workdir, Target::Local).name);
        self.refresh_notes_for_target(session.project_id, session.target, workdir, name);
    }

    fn refresh_notes_for_target(
        &mut self,
        project_id: Uuid,
        target: Target,
        workdir: String,
        project_name: String,
    ) {
        self.notes.project_id = Some(project_id);
        self.notes.target = target.clone();
        self.notes.workdir = workdir.clone();
        self.notes.project = project_name;
        self.notes.request_id = self.notes.request_id.wrapping_add(1);
        let request_id = self.notes.request_id;

        match target {
            Target::Local => {
                sc_core::notes::ensure_project_files(std::path::Path::new(&workdir));
                let (roadmap, fixes, status) = read_local_notes(std::path::Path::new(&workdir));
                self.project_notes.insert(
                    project_id,
                    ProjectNoteCache {
                        roadmap: roadmap.clone(),
                        fixes: fixes.clone(),
                        loading: false,
                        status: status.clone(),
                    },
                );
                self.notes.roadmap = roadmap;
                self.notes.fixes = fixes;
                self.notes.status = status;
                self.notes.loading = false;
                self.update_note_counts();
                self.show_project_overview();
                self.show_notes();
                crate::remote::sync_project_notes(self, None);
            }
            Target::Remote { name } => {
                if crate::remote::read_vm_notes(self, &name, &workdir) {
                    self.notes.loading = true;
                    self.notes.status.clear();
                    self.show_notes();
                    crate::remote::sync_project_notes(self, Some(&name));
                    return;
                }
                let Some(target) = self.config.targets.iter().find(|t| t.name == name).cloned()
                else {
                    self.notes.roadmap = None;
                    self.notes.fixes = None;
                    self.notes.status = format!("VM target not found: {name}");
                    self.notes.loading = false;
                    self.show_notes();
                    return;
                };
                self.notes.loading = true;
                self.notes.status.clear();
                self.show_notes();
                let marker = format!("__SC_NOTES_{}__", Uuid::new_v4().simple());
                let cmd = format!(
                    "cd -- {} && {{ [ -f ROADMAP.md ] && cat ROADMAP.md; printf '\\n{marker}\\n'; [ -f FIXES.md ] && cat FIXES.md; }}",
                    shell_quote(&workdir)
                );
                std::thread::spawn(move || {
                    let result = crate::vm_setup::ssh(&target, &cmd)
                        .map(|out| parse_remote_notes(&out, &marker));
                    post(move |a| {
                        if a.notes.request_id != request_id {
                            return;
                        }
                        a.notes.loading = false;
                        match result {
                            Ok((roadmap, fixes)) => {
                                a.project_notes.insert(
                                    project_id,
                                    ProjectNoteCache {
                                        roadmap: roadmap.clone(),
                                        fixes: fixes.clone(),
                                        loading: false,
                                        status: String::new(),
                                    },
                                );
                                a.notes.roadmap = roadmap;
                                a.notes.fixes = fixes;
                                a.notes.status.clear();
                            }
                            Err(e) => {
                                a.notes.roadmap = None;
                                a.notes.fixes = None;
                                a.notes.status = format!("Could not read project notes: {e}");
                            }
                        }
                        a.update_note_counts();
                        a.show_project_overview();
                        a.show_notes();
                    });
                });
            }
        }
    }

    pub fn toggle_note_item(&mut self, line_index: i32) {
        if line_index < 0 || self.notes.workdir.is_empty() {
            return;
        }
        let target = self.notes.target.clone();
        let workdir = self.notes.workdir.clone();
        let tab = self.notes.tab;
        let current = if tab == 0 {
            self.notes.roadmap.as_deref()
        } else {
            self.notes.fixes.as_deref()
        }
        .unwrap_or_default();
        let Some(updated) = sc_core::notes::toggle_line(current, line_index as usize) else {
            return;
        };
        let (roadmap_opt, fixes_opt) = if tab == 0 {
            self.notes.roadmap = Some(updated.clone());
            (Some(updated.clone()), None)
        } else {
            self.notes.fixes = Some(updated.clone());
            (None, Some(updated.clone()))
        };
        if let Some(pid) = self.notes.project_id {
            let entry = self.project_notes.entry(pid).or_default();
            if tab == 0 {
                entry.roadmap = Some(updated.clone());
            } else {
                entry.fixes = Some(updated.clone());
            }
        }
        self.update_note_counts();
        self.show_project_overview();
        self.show_notes();

        match target {
            Target::Local => {
                let file_name = if tab == 0 {
                    sc_core::notes::ROADMAP_FILE
                } else {
                    sc_core::notes::FIXES_FILE
                };
                if let Err(e) =
                    std::fs::write(std::path::Path::new(&workdir).join(file_name), &updated)
                {
                    self.notes.status = format!("Could not save {file_name}: {e}");
                    self.show_notes();
                } else {
                    crate::remote::sync_project_notes(self, None);
                }
            }
            Target::Remote { name } => {
                if !crate::remote::write_vm_notes(self, &name, &workdir, roadmap_opt, fixes_opt) {
                    self.notes.status = "Could not save to VM (reconnect or update daemon).".into();
                    self.show_notes();
                }
            }
        }
    }

    pub(crate) fn show_notes(&self) {
        let w = &self.window;
        w.set_notes_tab(self.notes.tab);
        w.set_notes_show_all(self.notes.show_all);
        w.set_notes_project(self.notes.project.as_str().into());
        w.set_notes_busy(self.notes.loading);
        w.set_notes_status(self.notes.status.as_str().into());
        let raw = if self.notes.tab == 0 {
            self.notes.roadmap.as_deref()
        } else {
            self.notes.fixes.as_deref()
        }
        .unwrap_or_default();
        let shown = if self.notes.show_all {
            raw.to_string()
        } else {
            sc_core::notes::open_markdown(raw)
        };
        let entries: Vec<crate::NoteItem> = sc_core::notes::entries(raw, self.notes.show_all)
            .into_iter()
            .map(|e| crate::NoteItem {
                line_index: e.line_index as i32,
                checkable: e.checkable,
                checked: e.checked,
                text: e.text.into(),
            })
            .collect();
        w.set_notes_items(entries.as_slice().into());
        w.set_notes_copy_text(shown.as_str().into());
        w.set_notes_blocks(ui::message_blocks(&shown).as_slice().into());
    }

    // ---- Sammanfattning ----

    pub fn summarize(&mut self) {
        let Some(id) = self.current else { return };
        let w = &self.window;
        w.set_summary_open(true);
        self.show_summary();
        if self.summary_runs.contains_key(&id) {
            return;
        }
        let Some(session) = self.session(id).cloned() else {
            return;
        };
        let running = self.runs.contains_key(&id);
        let tasks = self.store.tasks(id).unwrap_or_default();
        let spec = match summary::run(
            id,
            &session.title,
            session.leader,
            &session.workdir,
            self.transcript(id).items.iter().map(activity),
            &tasks,
            running,
        ) {
            Ok(spec) => spec,
            Err(message) => {
                self.summaries.insert(id, (message.into(), now_label()));
                self.show_summary();
                return;
            }
        };
        match self.start_spec(&session.target, spec, false) {
            Ok(ctl) => {
                self.summary_runs.insert(
                    id,
                    SideRun {
                        ctl,
                        text: String::new(),
                        denied: false,
                        command: false,
                    },
                );
            }
            Err(e) => {
                self.summaries
                    .insert(id, (format!("Could not summarize: {e}"), now_label()));
            }
        }
        self.show_summary();
    }

    pub(crate) fn show_summary(&self) {
        let w = &self.window;
        let Some(id) = self.current else {
            w.set_summary_open(false);
            return;
        };
        w.set_summary_busy(self.summary_runs.contains_key(&id));
        let (text, at) = self.summaries.get(&id).cloned().unwrap_or_default();
        w.set_summary_blocks(ui::message_blocks(&text).as_slice().into());
        w.set_summary_time(age(&at).into());
    }

    pub(crate) fn on_summary_output(&mut self, main: Uuid, out: RunOutput) {
        match out {
            RunOutput::Event(AgentEvent::Usage {
                input_tokens,
                output_tokens,
                cost_usd,
            }) => {
                if let Some(s) = self.session(main) {
                    let _ = self.store.add_usage(
                        main,
                        s.leader,
                        "summary",
                        input_tokens,
                        output_tokens,
                        cost_usd,
                    );
                }
            }
            RunOutput::Event(event) => {
                if let Some(r) = self.summary_runs.get_mut(&main) {
                    summary::apply(&mut r.text, &event);
                }
            }
            RunOutput::Delivered(_) => {}
            RunOutput::Exit(status) => {
                let text = self
                    .summary_runs
                    .remove(&main)
                    .map(|r| r.text)
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| format!("No summary ({}).", status.label()));
                self.summaries.insert(main, (text, now_label()));
                if self.current == Some(main) {
                    self.show_summary();
                }
            }
        }
    }
}

/// "Updated 14:05" i lokal tid är svårt utan tidszonsbibliotek; visa hur länge sedan i stället.
fn now_label() -> String {
    format!("@{}", sc_core::now())
}

/// Text för när sammanfattningen gjordes.
pub fn age(label: &str) -> String {
    let Some(at) = label.strip_prefix('@').and_then(|s| s.parse::<i64>().ok()) else {
        return String::new();
    };
    summary::age(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_log_becomes_entries() {
        let mut log = String::new();
        sc_mcp::push_log(&mut log, "Text", "I will read the file.\nThen fix it.");
        sc_mcp::push_log(&mut log, "Tool", "Read {\"file_path\":\"a.rs\"}");
        sc_mcp::push_log(&mut log, "Error", "boom");
        log.push_str("Tool: Shell cargo test\n");
        let e = summary::log_entries(&log);
        assert_eq!(
            e,
            [
                ("Text".into(), "I will read the file.\nThen fix it.".into()),
                ("Tool".into(), "Read {\"file_path\":\"a.rs\"}".into()),
                ("Error".into(), "boom".into()),
                ("Tool".into(), "Shell cargo test".into()),
            ]
        );
    }

    #[test]
    fn digest_mentions_helpers_and_ids_differ() {
        let project = sc_core::Project::new("/p", sc_core::Target::Local);
        let session = Session::new(&project, Provider::Claude);
        let mut t = chat::Transcript::new(session.id);
        t.add(Role::User, "", "Fix the login bug");
        let task = sc_core::Task {
            id: Uuid::new_v4(),
            session_id: session.id,
            provider: Provider::Codex,
            model: None,
            prompt: "Write tests".into(),
            workdir: "/p".into(),
            worktree: None,
            status: RunStatus::Running,
            result: String::new(),
            log: "Tool: Shell cargo test\n".into(),
            created_at: 0,
            updated_at: 0,
        };
        let d = summary::run(
            session.id,
            &session.title,
            session.leader,
            &session.workdir,
            t.items.iter().map(activity),
            &[task],
            true,
        )
        .unwrap()
        .prompt;
        assert!(d.contains("User: Fix the login bug"));
        assert!(
            d.contains("Codex (running): task \"Write tests\"; latest: Tool: Shell cargo test")
        );
        assert_ne!(summary_id(session.id), sc_core::side::side_id(session.id));
        assert_eq!(age("x"), "");
        assert_eq!(age(&now_label()), "Updated just now");
    }

    fn make_task(session_id: Uuid, prompt: &str, status: RunStatus) -> sc_core::Task {
        sc_core::Task {
            id: Uuid::new_v4(),
            session_id,
            provider: Provider::Claude,
            model: None,
            prompt: prompt.into(),
            workdir: "/p".into(),
            worktree: None,
            status,
            result: String::new(),
            log: String::new(),
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn split_tasks_separates_running_from_all_finished_statuses() {
        let chat = Uuid::new_v4();
        let tasks = vec![
            make_task(chat, "done-1", RunStatus::Done),
            make_task(chat, "run-1", RunStatus::Running),
            make_task(chat, "err-1", RunStatus::Error),
            make_task(chat, "run-2", RunStatus::Running),
            make_task(chat, "cancel-1", RunStatus::Cancelled),
        ];
        let (in_progress, done) = split_tasks(&tasks);
        let run_prompts: Vec<_> = in_progress.iter().map(|t| t.prompt.as_str()).collect();
        let done_prompts: Vec<_> = done.iter().map(|t| t.prompt.as_str()).collect();
        assert_eq!(run_prompts, ["run-1", "run-2"]);
        assert_eq!(done_prompts, ["done-1", "err-1", "cancel-1"]);
    }

    #[test]
    fn group_defaults_titles_and_isolated_toggles() {
        let chat_a = Uuid::new_v4();
        let chat_b = Uuid::new_v4();
        let mut state = GroupOpenState::default();

        assert_eq!(HelperGroup::InProgress.title(2), "In progress (2)");
        assert_eq!(HelperGroup::Done.title(3), "Done (3)");
        assert_eq!(
            HelperGroup::from_id("running"),
            Some(HelperGroup::InProgress)
        );
        assert_eq!(HelperGroup::from_id("done"), Some(HelperGroup::Done));
        assert_eq!(HelperGroup::from_id("other"), None);

        // Defaults: In progress open, Done collapsed.
        assert!(state.is_open(chat_a, HelperGroup::InProgress));
        assert!(!state.is_open(chat_a, HelperGroup::Done));

        // Toggling Done on chat_a does not affect chat_a In progress or chat_b Done.
        assert!(state.toggle(chat_a, HelperGroup::Done));
        assert!(state.is_open(chat_a, HelperGroup::Done));
        assert!(state.is_open(chat_a, HelperGroup::InProgress));
        assert!(!state.is_open(chat_b, HelperGroup::Done));

        // Toggling In progress on chat_a collapses only that group.
        assert!(!state.toggle(chat_a, HelperGroup::InProgress));
        assert!(!state.is_open(chat_a, HelperGroup::InProgress));
        assert!(state.is_open(chat_b, HelperGroup::InProgress));

        state.toggle(chat_b, HelperGroup::Done);
        assert!(state.is_open(chat_b, HelperGroup::Done));
        state.remove_chat(chat_b);
        assert!(!state.is_open(chat_b, HelperGroup::Done));
    }

    #[test]
    fn auto_open_and_user_collapse_rules() {
        let chat = Uuid::new_v4();
        let mut exp = ChatHelperExpansion::default();

        // No helpers or only finished helpers -> collapsed by default.
        assert!(!exp.is_open(chat, 0, 0));
        assert!(!exp.is_open(chat, 2, 0));

        // Starting a running helper auto-opens without a click.
        let c0 = HashMap::from([(chat, (2, 0))]);
        let c1 = HashMap::from([(chat, (3, 1))]);
        exp.reconcile_counts(&c0, &c1);
        assert!(exp.is_open(chat, 3, 1));

        // When the last running helper finishes, an auto-opened chat collapses back to default.
        let c_done = HashMap::from([(chat, (3, 0))]);
        exp.reconcile_counts(&c1, &c_done);
        assert!(!exp.is_open(chat, 3, 0));

        // New helper starts (0 -> 1) -> auto-opens again.
        let c_run1 = HashMap::from([(chat, (4, 1))]);
        exp.reconcile_counts(&c_done, &c_run1);
        assert!(exp.is_open(chat, 4, 1));

        // User collapses it with the chat chevron -> stays collapsed.
        assert!(!exp.toggle(chat, 4, 1));
        assert!(!exp.is_open(chat, 4, 1));

        // Another helper starts while one is already running (1 -> 2) -> stays collapsed!
        let c_run2 = HashMap::from([(chat, (5, 2))]);
        exp.reconcile_counts(&c_run1, &c_run2);
        assert!(!exp.is_open(chat, 5, 2));

        // All running helpers finish (2 -> 0) -> still collapsed.
        let c_all_done = HashMap::from([(chat, (5, 0))]);
        exp.reconcile_counts(&c_run2, &c_all_done);
        assert!(!exp.is_open(chat, 5, 0));

        // A NEW helper starts from having none running (0 -> 1) -> auto-opens again!
        let c_new_run = HashMap::from([(chat, (6, 1))]);
        exp.reconcile_counts(&c_all_done, &c_new_run);
        assert!(exp.is_open(chat, 6, 1));

        // User explicitly opens a collapsed chat -> stays open even after helpers finish.
        assert!(!exp.toggle(chat, 6, 1));
        assert!(exp.toggle(chat, 6, 1));
        let c_finished = HashMap::from([(chat, (6, 0))]);
        exp.reconcile_counts(&c_new_run, &c_finished);
        assert!(exp.is_open(chat, 6, 0));
    }

    #[test]
    fn reads_local_roadmap_and_fixes_files() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_local_notes(dir.path()), (None, None, String::new()));
        std::fs::write(dir.path().join("ROADMAP.md"), "# Roadmap\n- [x] Done\n").unwrap();
        std::fs::write(dir.path().join("FIXES.md"), "# Fixes\n- [ ] Bug\n").unwrap();
        let (roadmap, fixes, err) = read_local_notes(dir.path());
        assert_eq!(roadmap.as_deref(), Some("# Roadmap\n- [x] Done\n"));
        assert_eq!(fixes.as_deref(), Some("# Fixes\n- [ ] Bug\n"));
        assert!(err.is_empty());

        let (r, f) = parse_remote_notes("# R\n__MARK__\n# F\n", "__MARK__");
        assert_eq!(r.as_deref(), Some("# R"));
        assert_eq!(f.as_deref(), Some("# F"));
    }

    #[test]
    fn start_page_overview_counts_and_toggles_project_notes() {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        struct Hidden;
        impl slint::platform::Platform for Hidden {
            fn create_window_adapter(
                &self,
            ) -> Result<std::rc::Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError>
            {
                Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
            }
        }
        if std::env::var_os("SC_TEST_HOME_CHILD").is_none() {
            let dir = tempfile::tempdir().unwrap();
            let none = dir.path().join("no-cli");
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app::helpers::tests::start_page_overview_counts_and_toggles_project_notes",
                ])
                .env("SC_TEST_HOME_CHILD", "1")
                .env("SIMPLECODING_CLAUDE_PATH", &none)
                .env("SIMPLECODING_CODEX_PATH", &none)
                .env("SIMPLECODING_AGY_PATH", &none)
                .env("SIMPLECODING_NO_SHELL_PATH", "1")
                .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
                .env("SIMPLECODING_DATA_DIR", dir.path().join("data"))
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        slint::platform::set_platform(Box::new(Hidden)).unwrap();

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("ROADMAP.md"),
            "# Roadmap\n- [ ] Build start page\n- [x] Ship images\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("FIXES.md"),
            "# Fixes\n- [ ] Fix toggle\n- [ ] Second bug\n",
        )
        .unwrap();
        let project = Project::new(&dir.path().display().to_string(), Target::Local);
        let store = sc_store::Store::in_memory().unwrap();
        store.upsert_project(&project).unwrap();
        let mut app = App::new(crate::MainWindow::new().unwrap(), store, Default::default());

        assert!(app.current.is_none());
        let rows = app.window.get_overview_projects();
        assert_eq!(rows.row_count(), 1);
        let row = rows.row_data(0).unwrap();
        assert_eq!((row.roadmap_open, row.roadmap_done), (1, 1));
        assert_eq!((row.fixes_open, row.fixes_done), (2, 0));

        app.open_home_project(project.id);
        assert_eq!(
            app.window.get_home_project_id().as_str(),
            project.id.to_string()
        );
        app.toggle_note_item(1);

        let updated_disk = std::fs::read_to_string(dir.path().join("ROADMAP.md")).unwrap();
        assert!(updated_disk.contains("- [x] Build start page"));
        let row_after = app.window.get_overview_projects().row_data(0).unwrap();
        assert_eq!((row_after.roadmap_open, row_after.roadmap_done), (0, 2));
        assert_eq!(app.window.get_overview_total_open_roadmap(), 0);
        assert_eq!(app.window.get_overview_total_open_fixes(), 2);
    }
}

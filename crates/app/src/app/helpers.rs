//! Hjälpagenter i sidopanelen (fäll ut en chat och se agenterna den startat) och
//! "Summarize": en kort AI-sammanfattning av vad chatten gör och har gjort.

use super::*;
use crate::AgentEntry;
pub use sc_core::summary::summary_id;
use sc_core::summary::{self, log_entries};

/// Collapsible helper-agent group under a chat (sidebar and conversation cards).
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

/// Per-(chat, group) open/collapsed overrides. Sidebar defaults to "In progress" open and
/// "Done" collapsed (`Default`); chat cards default to both collapsed (`collapsed`).
#[derive(Default, Debug, Clone)]
pub(crate) struct GroupOpenState {
    all_collapsed: bool,
    overrides: HashMap<(Uuid, HelperGroup), bool>,
}

impl GroupOpenState {
    pub(crate) fn collapsed() -> Self {
        Self {
            all_collapsed: true,
            overrides: HashMap::new(),
        }
    }

    pub(crate) fn is_open(&self, chat: Uuid, group: HelperGroup) -> bool {
        self.overrides
            .get(&(chat, group))
            .copied()
            .unwrap_or_else(|| !self.all_collapsed && group.default_open())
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

/// Cached state for the open agent view so polling skips unchanged renders and updates in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentViewCache {
    task_id: Uuid,
    provider: Provider,
    model: Option<String>,
    worktree: Option<String>,
    status: RunStatus,
    prompt: String,
    log: String,
    result: String,
    entries: Vec<(String, String)>,
}

fn agent_entry(kind: &str, text: &str) -> AgentEntry {
    AgentEntry {
        kind: kind.to_lowercase().into(),
        blocks: if kind == "Text" {
            ui::blocks(text).as_slice().into()
        } else {
            Default::default()
        },
        text: text.into(),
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
        let counts = self.store.task_counts().unwrap_or_default();
        if counts != self.task_counts {
            self.chat_helpers
                .reconcile_counts(&self.task_counts, &counts);
            self.task_counts = counts;
            true
        } else {
            false
        }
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

    pub fn toggle_task_group(&mut self, group: &str) {
        let Some(id) = self.current else { return };
        let Some(group) = HelperGroup::from_id(group) else {
            return;
        };
        self.window.invoke_suppress_next_scroll();
        self.task_card_groups.toggle(id, group);
        self.show_tasks();
    }

    /// Läser om antalet uppgifter och uppdaterar sidopanel och agentvy om något ändrats.
    pub(crate) fn poll_helpers(&mut self) {
        if self.sync_task_counts() {
            self.refresh_sidebar();
        }
        if self.window.get_agent_open() {
            self.show_agent();
        }
    }

    pub fn select_task(&mut self, id: Uuid) {
        let newly_opened = !self.window.get_agent_open() || self.agent_view != Some(id);
        self.agent_view = Some(id);
        if newly_opened {
            self.agent_cache = None;
        }
        self.window.set_agent_open(true);
        if let Ok(Some(t)) = self.store.task(id) {
            if self.current != Some(t.session_id) {
                self.select_chat(t.session_id);
            } else {
                self.refresh_sidebar();
            }
        }
        self.show_agent();
    }

    pub(crate) fn show_agent(&mut self) {
        let Some(t) = self
            .agent_view
            .and_then(|id| self.store.task(id).ok().flatten())
        else {
            self.window.set_agent_open(false);
            self.agent_cache = None;
            return;
        };
        if let Some(prev) = &self.agent_cache
            && prev.task_id == t.id
            && prev.provider == t.provider
            && prev.model == t.model
            && prev.worktree == t.worktree
            && prev.status == t.status
            && prev.prompt == t.prompt
            && prev.log == t.log
            && prev.result == t.result
        {
            return;
        }

        let w = &self.window;
        let same_task = self
            .agent_cache
            .as_ref()
            .is_some_and(|prev| prev.task_id == t.id);

        if !same_task
            || self
                .agent_cache
                .as_ref()
                .is_some_and(|p| p.provider != t.provider)
        {
            w.set_agent_title(format!("{} helper", t.provider.label()).into());
        }
        if !same_task
            || self
                .agent_cache
                .as_ref()
                .is_some_and(|p| p.status != t.status)
        {
            w.set_agent_status(t.status.id().into());
        }
        if !same_task
            || self.agent_cache.as_ref().is_some_and(|p| {
                p.status != t.status || p.model != t.model || p.worktree != t.worktree
            })
        {
            let model = t.model.clone().unwrap_or_else(|| "default model".into());
            w.set_agent_subtitle(
                format!(
                    "{} · {model}{}",
                    t.status.label(),
                    t.worktree
                        .as_deref()
                        .map(|wt| format!(" · worktree {wt}"))
                        .unwrap_or_default()
                )
                .into(),
            );
        }
        if !same_task
            || self
                .agent_cache
                .as_ref()
                .is_some_and(|p| p.prompt != t.prompt)
        {
            w.set_agent_prompt(ui::blocks(&t.prompt).as_slice().into());
        }

        let raw_entries = if same_task && self.agent_cache.as_ref().is_some_and(|p| p.log == t.log)
        {
            self.agent_cache.as_ref().unwrap().entries.clone()
        } else {
            let next = log_entries(&t.log);
            let model = &self.agent_entries_model;
            if !same_task {
                let entries: Vec<AgentEntry> = next
                    .iter()
                    .map(|(kind, text)| agent_entry(kind, text))
                    .collect();
                model.set_vec(entries);
            } else {
                let prev_entries = &self.agent_cache.as_ref().unwrap().entries;
                for (i, (kind, text)) in next.iter().enumerate() {
                    if prev_entries
                        .get(i)
                        .map(|(pk, pt)| (pk.as_str(), pt.as_str()))
                        != Some((kind.as_str(), text.as_str()))
                    {
                        let row = agent_entry(kind, text);
                        if i < model.row_count() {
                            model.set_row_data(i, row);
                        } else {
                            model.push(row);
                        }
                    }
                }
                while model.row_count() > next.len() {
                    model.remove(model.row_count() - 1);
                }
            }
            next
        };

        let result_changed = !same_task
            || self.agent_cache.as_ref().is_some_and(|p| {
                (p.status == RunStatus::Running) != (t.status == RunStatus::Running)
                    || (t.status != RunStatus::Running && p.result != t.result)
            });
        if result_changed {
            w.set_agent_result(
                if t.status == RunStatus::Running {
                    Vec::new()
                } else {
                    ui::blocks(&t.result)
                }
                .as_slice()
                .into(),
            );
        }

        if !same_task {
            w.invoke_agent_scroll_to_top();
        }

        self.agent_cache = Some(AgentViewCache {
            task_id: t.id,
            provider: t.provider,
            model: t.model,
            worktree: t.worktree,
            status: t.status,
            prompt: t.prompt,
            log: t.log,
            result: t.result,
            entries: raw_entries,
        });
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
        w.set_summary_blocks(ui::blocks(&text).as_slice().into());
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
        let e = log_entries(&log);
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

        // Chat card groups default to both collapsed and keep user toggles.
        let mut chat_state = GroupOpenState::collapsed();
        assert!(!chat_state.is_open(chat_a, HelperGroup::InProgress));
        assert!(!chat_state.is_open(chat_a, HelperGroup::Done));
        assert!(chat_state.toggle(chat_a, HelperGroup::InProgress));
        assert!(chat_state.is_open(chat_a, HelperGroup::InProgress));
        assert!(!chat_state.is_open(chat_a, HelperGroup::Done));
        assert!(!chat_state.is_open(chat_b, HelperGroup::InProgress));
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
}

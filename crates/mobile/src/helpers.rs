use super::*;
use sc_core::{RunStatus, Task};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Group {
    InProgress,
    Done,
}

impl Group {
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::InProgress => "running",
            Self::Done => "done",
        }
    }

    pub(super) fn from_id(id: &str) -> Option<Self> {
        match id {
            "running" => Some(Self::InProgress),
            "done" => Some(Self::Done),
            _ => None,
        }
    }

    pub(super) fn default_open(self) -> bool {
        match self {
            Self::InProgress => true,
            Self::Done => false,
        }
    }

    pub(super) fn title(self, count: usize) -> String {
        match self {
            Self::InProgress => format!("In progress ({count})"),
            Self::Done => format!("Done ({count})"),
        }
    }
}

/// Expansion state for helper rows inside the chat list (collapsed by default).
#[derive(Default, Debug, Clone)]
pub(super) struct ListHelpers {
    expanded_chats: HashSet<Uuid>,
    group_open: HashMap<(Uuid, Group), bool>,
    /// Chats whose helpers the VM or computer is sending us.
    pub followed: HashSet<Uuid>,
}

impl ListHelpers {
    pub(super) fn is_chat_open(&self, id: Uuid) -> bool {
        self.expanded_chats.contains(&id)
    }

    pub(super) fn toggle_chat(&mut self, id: Uuid) -> bool {
        if self.expanded_chats.remove(&id) {
            false
        } else {
            self.expanded_chats.insert(id);
            true
        }
    }

    pub(super) fn is_group_open(&self, chat: Uuid, group: Group) -> bool {
        self.group_open
            .get(&(chat, group))
            .copied()
            .unwrap_or_else(|| group.default_open())
    }

    pub(super) fn toggle_group(&mut self, chat: Uuid, group: Group) -> bool {
        let next = !self.is_group_open(chat, group);
        self.group_open.insert((chat, group), next);
        next
    }

    pub(super) fn expanded_chat_ids(&self) -> Vec<Uuid> {
        self.expanded_chats.iter().copied().collect()
    }

    pub(super) fn clear(&mut self) {
        self.expanded_chats.clear();
        self.group_open.clear();
        self.followed.clear();
    }
}

pub(super) struct GroupedTasks<'a> {
    pub in_progress: Vec<&'a Task>,
    pub done: Vec<&'a Task>,
}

pub(super) fn group_tasks<'a>(tasks: impl IntoIterator<Item = &'a Task>) -> GroupedTasks<'a> {
    let mut in_progress = Vec::new();
    let mut done = Vec::new();
    for task in tasks {
        if task.status == RunStatus::Running {
            in_progress.push(task);
        } else {
            done.push(task);
        }
    }
    GroupedTasks { in_progress, done }
}

pub(super) fn running(tasks: &[Task]) -> usize {
    group_tasks(tasks).in_progress.len()
}

/// A chat's helpers, each from whichever of the live and synced copies is newest.
pub(super) fn merge<'a>(live: &'a [Task], synced: &'a [Task]) -> Vec<&'a Task> {
    let mut all: HashMap<Uuid, &Task> = synced.iter().map(|t| (t.id, t)).collect();
    for task in live {
        if all
            .get(&task.id)
            .is_none_or(|old| old.updated_at <= task.updated_at)
        {
            all.insert(task.id, task);
        }
    }
    let mut all: Vec<_> = all.into_values().collect();
    all.sort_by_key(|t| (t.created_at, t.id));
    all
}

/// (all, running), counted the way `merge` picks copies.
pub(super) fn counts(live: &[Task], synced: Option<&sync::Marks>) -> (usize, usize) {
    let mut all = synced.cloned().unwrap_or_default();
    for task in live {
        if all.get(&task.id).is_none_or(|old| old.0 <= task.updated_at) {
            let mark = (task.updated_at, task.status == RunStatus::Running);
            all.insert(task.id, mark);
        }
    }
    (all.len(), all.values().filter(|t| t.1).count())
}

/// The counts to show on a chat: what its VM or computer says while we don't follow
/// the chat, else what we have loaded. Older ones send no counts.
pub(super) fn shown_counts(s: &SessionInfo, stale: bool, loaded: (usize, usize)) -> (usize, usize) {
    if loaded.0 == 0 || (stale && s.helper_total > 0) {
        (s.helper_total as usize, s.helper_running as usize)
    } else {
        loaded
    }
}

fn newest(live: Option<&Task>, synced: Option<Task>) -> Option<Task> {
    match (live, synced) {
        (Some(live), Some(mut synced)) if synced.updated_at > live.updated_at => {
            // The synced copy of a finished helper has no log.
            if synced.log.is_empty() {
                synced.log.clone_from(&live.log);
            }
            Some(synced)
        }
        (Some(live), _) => Some(live.clone()),
        (None, synced) => synced,
    }
}

pub(super) fn summary(total: usize, running_count: usize) -> String {
    let done = total.saturating_sub(running_count);
    match (running_count, done) {
        (0, 0) => String::new(),
        (r, 0) => format!("{r} running"),
        (0, d) => format!("{d} done"),
        (r, d) => format!("{r} running · {d} done"),
    }
}

pub(super) fn status_label(status: RunStatus) -> String {
    match status {
        RunStatus::Error => "Failed".to_owned(),
        status => {
            let mut s = status.label().to_owned();
            s[..1].make_ascii_uppercase();
            s
        }
    }
}

pub(super) fn row_detail(task: &Task) -> String {
    let status = status_label(task.status);
    match &task.model {
        Some(model) if !model.is_empty() => format!("{status} · {model}"),
        _ => status,
    }
}

fn duration(task: &Task, now: i64) -> SharedString {
    let end = if task.status == RunStatus::Running {
        now
    } else {
        task.updated_at
    };
    let seconds = end.saturating_sub(task.created_at).max(0) / 1000;
    match seconds {
        ..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
    }
    .into()
}

fn card(task: &Task, now: i64) -> Helper {
    Helper {
        id: task.id.to_string().into(),
        agent: task.provider.label().into(),
        model: task.model.as_deref().unwrap_or("default model").into(),
        status: status_label(task.status).into(),
        summary: task.short_prompt().into(),
        started: sc_core::message_time::label(task.created_at / 1000).into(),
        duration: duration(task, now),
    }
}

fn blocks_equal(existing: &ModelRc<MdBlock>, next: &[MdBlock]) -> bool {
    existing.row_count() == next.len()
        && next.iter().enumerate().all(|(i, b)| {
            existing.row_data(i).is_some_and(|a| {
                a.kind == b.kind && a.marker == b.marker && a.text == b.text && a.nowrap == b.nowrap
            })
        })
}

fn log_entry_equal(a: &Bubble, b: &Bubble) -> bool {
    a.label == b.label && a.body == b.body && a.error == b.error && a.tool == b.tool
}

pub(super) fn detail(w: &Phone, task: &Task) {
    let task_id = task.id.to_string();
    let same_task = w.get_detail_open() && w.get_helper().id.as_str() == task_id;

    let next_card = card(task, sc_core::now_millis());
    if !same_task || w.get_helper() != next_card {
        w.set_helper(next_card);
    }

    let next_prompt = render::blocks(&task.prompt);
    if !same_task || !blocks_equal(&w.get_helper_prompt(), &next_prompt) {
        w.set_helper_prompt(ModelRc::new(VecModel::from(next_prompt)));
    }

    let next_worktree: SharedString = task.worktree.as_deref().unwrap_or_default().into();
    if !same_task || w.get_worktree() != next_worktree {
        w.set_worktree(next_worktree);
    }

    let entries: Vec<_> = sc_core::summary::log_entries(&task.log)
        .into_iter()
        .map(|(kind, text)| {
            let tool = kind == "Tool";
            let error = matches!(kind.as_str(), "Error" | "Failed");
            render::bubble(&kind, &text, error, tool, 0)
        })
        .collect();
    let entries_len = entries.len();
    let log_rc = w.get_helper_log();
    if let Some(model) = log_rc.as_any().downcast_ref::<VecModel<Bubble>>() {
        if !same_task {
            model.set_vec(entries);
        } else {
            for (i, entry) in entries.into_iter().enumerate() {
                if i < model.row_count() {
                    if !log_entry_equal(&model.row_data(i).unwrap(), &entry) {
                        model.set_row_data(i, entry);
                    }
                } else {
                    model.push(entry);
                }
            }
            while model.row_count() > entries_len {
                model.remove(model.row_count() - 1);
            }
        }
    } else {
        w.set_helper_log(ModelRc::new(VecModel::from(entries)));
    }

    let next_result = if task.status == RunStatus::Running {
        Vec::new()
    } else {
        render::blocks(&task.result)
    };
    if !same_task || !blocks_equal(&w.get_helper_result(), &next_result) {
        w.set_helper_result(ModelRc::new(VecModel::from(next_result)));
    }

    if !same_task {
        w.set_detail_open(true);
        w.invoke_detail_scroll_to_top();
    }
    #[cfg(debug_assertions)]
    println!("e2e: helper detail log {}", w.get_helper_log().row_count());
}

pub(super) fn tick_detail(w: &Phone, task: &Task) {
    let mut row = w.get_helper();
    let next = duration(task, sc_core::now_millis());
    if row.duration != next {
        row.duration = next;
        w.set_helper(row);
    }
}

impl App {
    pub(super) fn task_by_id(&self, id: &str) -> Option<Task> {
        let live = self
            .tasks
            .values()
            .flatten()
            .find(|t| id == t.id.to_string());
        newest(live, self.cache.task_by_id(id))
    }

    pub(super) fn is_session_live(&self, session_id: Uuid) -> bool {
        self.daemon.iter().any(|s| s.session_id == session_id)
            || self.computers.owner(session_id).is_some_and(|h| h.online)
    }

    pub(super) fn open_helper(&self, w: &Phone, id: &str) {
        if let Some(task) = self.task_by_id(id) {
            w.set_helper_live(self.is_session_live(task.session_id));
            detail(w, &task);
        }
    }

    pub(super) fn tick_open_detail(&self, w: &Phone) {
        if !w.get_detail_open() {
            return;
        }
        let id = w.get_helper().id;
        if let Some(task) = self.task_by_id(id.as_str()) {
            tick_detail(w, &task);
        }
    }

    /// Returns true if the list must be drawn again, once for a whole batch of helpers.
    #[must_use]
    pub(super) fn update_task(&mut self, w: &Phone, task: Task) -> bool {
        let session = task.session_id;
        let id = task.id;
        let tasks = self.tasks.entry(session).or_default();
        let before_counts = (tasks.len(), running(tasks));
        let mut changed = false;
        if let Some(old) = tasks.iter_mut().find(|t| t.id == id) {
            if *old != task {
                *old = task;
                changed = true;
            }
        } else {
            tasks.push(task);
            tasks.sort_by_key(|t| t.created_at);
            changed = true;
        }
        let after_counts = (tasks.len(), running(tasks));
        let updated = tasks.iter().find(|t| t.id == id).unwrap().clone();
        #[cfg(debug_assertions)]
        if changed {
            println!("e2e: helper card {}", updated.status.id());
        }
        if w.get_detail_open() && w.get_helper().id == id.to_string() {
            self.open_helper(w, &id.to_string());
        }
        changed && (before_counts != after_counts || self.list_helpers.is_chat_open(session))
    }
}

#[cfg(test)]
fn sample_task(status: RunStatus, created_at: i64, updated_at: i64) -> Task {
    Task {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        provider: Provider::Codex,
        model: Some("GPT-5".into()),
        prompt: "\n  Test search  \nMore instructions".into(),
        workdir: ".".into(),
        worktree: None,
        status,
        result: String::new(),
        log: String::new(),
        created_at,
        updated_at,
    }
}

#[test]
fn helper_cards_follow_live_time_then_freeze_at_completion() {
    let mut task = sample_task(RunStatus::Running, 1000, 3000);
    let row = card(&task, 62000);
    assert_eq!(row.summary, "Test search");
    assert_eq!(row.duration, "1m 1s");
    assert_eq!(row.status, "Running");
    assert_eq!(row_detail(&task), "Running · GPT-5");
    task.status = RunStatus::Error;
    let row = card(&task, 90000);
    assert_eq!(row.duration, "2s");
    assert_eq!(row.status, "Failed");
    assert_eq!(row_detail(&task), "Failed · GPT-5");
    assert_eq!(running(&[task]), 0);
}

#[test]
fn summary_and_list_expansion_defaults() {
    assert_eq!(summary(0, 0), "");
    assert_eq!(summary(1, 1), "1 running");
    assert_eq!(summary(2, 0), "2 done");
    assert_eq!(summary(3, 1), "1 running · 2 done");

    let chat_a = Uuid::new_v4();
    let chat_b = Uuid::new_v4();
    let mut state = ListHelpers::default();
    assert!(!state.is_chat_open(chat_a));
    assert!(state.is_group_open(chat_a, Group::InProgress));
    assert!(!state.is_group_open(chat_a, Group::Done));

    assert!(state.toggle_chat(chat_a));
    assert!(state.is_chat_open(chat_a));
    assert!(!state.is_chat_open(chat_b));

    assert!(state.toggle_group(chat_a, Group::Done));
    assert!(state.is_group_open(chat_a, Group::Done));
    assert!(!state.is_group_open(chat_b, Group::Done));

    assert!(!state.toggle_chat(chat_a));
    assert!(!state.is_chat_open(chat_a));
}

#[test]
fn group_tasks_splits_running_from_finished_preserving_order() {
    let done = sample_task(RunStatus::Done, 1000, 2000);
    let run1 = sample_task(RunStatus::Running, 2000, 2000);
    let failed = sample_task(RunStatus::Error, 3000, 4000);
    let cancelled = sample_task(RunStatus::Cancelled, 4000, 5000);
    let run2 = sample_task(RunStatus::Running, 5000, 5000);
    let tasks = [done, run1, failed, cancelled, run2];

    let grouped = group_tasks(&tasks);
    let in_progress_ids: Vec<_> = grouped.in_progress.iter().map(|t| t.id).collect();
    let done_ids: Vec<_> = grouped.done.iter().map(|t| t.id).collect();

    assert_eq!(in_progress_ids, vec![tasks[1].id, tasks[4].id]);
    assert_eq!(done_ids, vec![tasks[0].id, tasks[2].id, tasks[3].id]);
    assert_eq!(running(&tasks), 2);
}

#[test]
fn group_tasks_handles_empty_and_single_group() {
    let empty = group_tasks(&[]);
    assert!(empty.in_progress.is_empty());
    assert!(empty.done.is_empty());

    let only_running = [sample_task(RunStatus::Running, 1000, 1000)];
    let g = group_tasks(&only_running);
    assert_eq!(g.in_progress.len(), 1);
    assert!(g.done.is_empty());

    let only_done = [
        sample_task(RunStatus::Done, 1000, 2000),
        sample_task(RunStatus::Cancelled, 2000, 3000),
    ];
    let g = group_tasks(&only_done);
    assert!(g.in_progress.is_empty());
    assert_eq!(g.done.len(), 2);
}

#[test]
fn newest_copy_of_a_helper_wins() {
    let mut synced = sample_task(RunStatus::Running, 1000, 2000);
    synced.log = "old".into();
    let mut live = synced.clone();
    live.status = RunStatus::Done;
    live.updated_at = 3000;
    let marks = sync::Marks::from([(synced.id, (synced.updated_at, true))]);
    let (l, s) = (std::slice::from_ref(&live), std::slice::from_ref(&synced));
    assert_eq!(merge(l, s), [&live]);
    assert_eq!(counts(l, Some(&marks)), (1, 0));
    assert_eq!(counts(&[], Some(&marks)), (1, 1));
    assert_eq!(
        newest(Some(&live), Some(synced.clone())),
        Some(live.clone())
    );
    // A newer synced copy beats a stale live one.
    live.updated_at = 1500;
    live.status = RunStatus::Done;
    synced.status = RunStatus::Cancelled;
    synced.log.clear();
    live.log = "kept".into();
    let l = std::slice::from_ref(&live);
    assert_eq!(merge(l, std::slice::from_ref(&synced)), [&synced]);
    let got = newest(Some(&live), Some(synced.clone())).unwrap();
    assert_eq!(
        (got.status, got.log.as_str()),
        (RunStatus::Cancelled, "kept")
    );
}

#[test]
fn unfollowed_chats_show_the_counts_they_were_sent() {
    let mut s = session("Project", 0, "", false);
    // An older VM sends nothing.
    assert_eq!(shown_counts(&s, true, (1, 1)), (1, 1));
    s.helper_total = 3;
    assert_eq!(shown_counts(&s, true, (1, 1)), (3, 0));
    assert_eq!(shown_counts(&s, false, (1, 1)), (1, 1));
    assert_eq!(shown_counts(&s, false, (0, 0)), (3, 0));
}

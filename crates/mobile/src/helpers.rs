use super::*;
use sc_core::{RunStatus, Task};

pub(super) struct GroupedTasks<'a> {
    pub in_progress: Vec<&'a Task>,
    pub done: Vec<&'a Task>,
}

pub(super) fn group_tasks(tasks: &[Task]) -> GroupedTasks<'_> {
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

pub(super) fn running(tasks: &[Task]) -> i32 {
    group_tasks(tasks).in_progress.len() as i32
}

pub(super) fn tick_updates(tasks: &[Task], now: i64) -> Vec<(usize, String, SharedString)> {
    group_tasks(tasks)
        .in_progress
        .into_iter()
        .enumerate()
        .map(|(index, task)| (index, task.id.to_string(), duration(task, now)))
        .collect()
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
    let summary = task.short_prompt();
    let status = match task.status {
        RunStatus::Error => "Failed".to_owned(),
        status => {
            let mut s = status.label().to_owned();
            s[..1].make_ascii_uppercase();
            s
        }
    };
    Helper {
        id: task.id.to_string().into(),
        agent: task.provider.label().into(),
        model: task.model.as_deref().unwrap_or("default model").into(),
        status: status.into(),
        preview: slint::StyledText::from_markdown(&summary)
            .unwrap_or_else(|_| slint::StyledText::from_plain_text(&summary)),
        summary: summary.into(),
        started: sc_core::message_time::label(task.created_at / 1000).into(),
        duration: duration(task, now),
    }
}

pub(super) fn reset_groups(w: &Phone) {
    w.set_helpers_in_progress_open(false);
    w.set_helpers_done_open(false);
    w.set_sheet_in_progress_open(true);
    w.set_sheet_done_open(false);
}

fn sync_helpers_model(current: ModelRc<Helper>, next: Vec<Helper>) -> Option<ModelRc<Helper>> {
    let Some(model) = current.as_any().downcast_ref::<VecModel<Helper>>() else {
        return Some(ModelRc::new(VecModel::from(next)));
    };
    for i in (0..model.row_count()).rev() {
        let id = model.row_data(i).unwrap().id;
        if !next.iter().any(|h| h.id == id) {
            model.remove(i);
        }
    }
    for (i, row) in next.into_iter().enumerate() {
        if i < model.row_count() {
            let cur = model.row_data(i).unwrap();
            if cur.id == row.id {
                if cur != row {
                    model.set_row_data(i, row);
                }
            } else if let Some(pos) = ((i + 1)..model.row_count())
                .find(|&j| model.row_data(j).is_some_and(|h| h.id == row.id))
            {
                model.remove(pos);
                model.insert(i, row);
            } else {
                model.insert(i, row);
            }
        } else {
            model.push(row);
        }
    }
    None
}

pub(super) fn cards(w: &Phone, tasks: &[Task]) {
    let now = sc_core::now_millis();
    let grouped = group_tasks(tasks);
    let in_progress: Vec<_> = grouped.in_progress.iter().map(|t| card(t, now)).collect();
    let done: Vec<_> = grouped.done.iter().map(|t| card(t, now)).collect();
    let running_count = in_progress.len() as i32;
    if w.get_running_helpers() != running_count {
        w.set_running_helpers(running_count);
    }
    if let Some(model) = sync_helpers_model(w.get_helpers_in_progress(), in_progress) {
        w.set_helpers_in_progress(model);
    }
    if let Some(model) = sync_helpers_model(w.get_helpers_done(), done) {
        w.set_helpers_done(model);
    }
}

pub(super) fn tick(w: &Phone, tasks: &[Task]) {
    let rows = w.get_helpers_in_progress();
    let now = sc_core::now_millis();
    for (index, id, next_duration) in tick_updates(tasks, now) {
        if let Some(mut row) = rows.row_data(index)
            && row.id == id.as_str()
            && row.duration != next_duration
        {
            row.duration = next_duration;
            if w.get_detail_open() && row.id == w.get_helper().id {
                w.set_helper(row.clone());
            }
            rows.set_row_data(index, row);
        }
    }
}

fn blocks_equal(existing: &ModelRc<MdBlock>, next: &[MdBlock]) -> bool {
    existing.row_count() == next.len()
        && next.iter().enumerate().all(|(i, b)| {
            existing.row_data(i).is_some_and(|a| {
                a.kind == b.kind
                    && a.marker == b.marker
                    && a.text == b.text
                    && a.nowrap == b.nowrap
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

impl App {
    pub(super) fn show_helpers(&self, w: &Phone, id: Uuid) {
        reset_groups(w);
        cards(w, self.tasks.get(&id).map_or(&[], Vec::as_slice));
    }

    pub(super) fn update_task(&mut self, w: &Phone, task: Task) {
        let session = task.session_id;
        let id = task.id;
        let tasks = self.tasks.entry(session).or_default();
        let before = running(tasks);
        if let Some(old) = tasks.iter_mut().find(|t| t.id == id) {
            *old = task;
        } else {
            tasks.push(task);
            tasks.sort_by_key(|t| t.created_at);
        }
        if self
            .chat
            .as_ref()
            .is_some_and(|c| c.info.session_id == session)
        {
            cards(w, tasks);
            let task = tasks.iter().find(|t| t.id == id).unwrap();
            #[cfg(debug_assertions)]
            println!("e2e: helper card {}", task.status.id());
            if w.get_detail_open() && w.get_helper().id == id.to_string() {
                detail(w, task);
            }
        }
        if before != running(tasks) {
            self.render(w);
        }
    }
}

#[cfg(test)]
fn sample_task(status: RunStatus, created_at: i64, updated_at: i64) -> Task {
    Task {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        provider: Provider::Codex,
        model: None,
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
    task.status = RunStatus::Error;
    let row = card(&task, 90000);
    assert_eq!(row.duration, "2s");
    assert_eq!(row.status, "Failed");
    assert_eq!(running(&[task]), 0);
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
fn tick_updates_indexes_into_in_progress_group_not_raw_tasks() {
    let done = sample_task(RunStatus::Done, 1000, 5000);
    let run1 = sample_task(RunStatus::Running, 10_000, 10_000);
    let failed = sample_task(RunStatus::Error, 15_000, 20_000);
    let run2 = sample_task(RunStatus::Running, 25_000, 25_000);
    let tasks = [done, run1, failed, run2];

    let updates = tick_updates(&tasks, 75_000);
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0], (0, tasks[1].id.to_string(), "1m 5s".into()));
    assert_eq!(updates[1], (1, tasks[3].id.to_string(), "50s".into()));
}

use super::*;
use sc_core::{RunStatus, Task};

pub(super) fn running(tasks: &[Task]) -> i32 {
    tasks
        .iter()
        .filter(|t| t.status == RunStatus::Running)
        .count() as i32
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

pub(super) fn cards(w: &Phone, tasks: &[Task]) {
    let now = sc_core::now_millis();
    let rows: Vec<_> = tasks.iter().map(|t| card(t, now)).collect();
    w.set_running_helpers(running(tasks));
    w.set_helpers(ModelRc::new(VecModel::from(rows)));
}

pub(super) fn tick(w: &Phone, tasks: &[Task]) {
    let rows = w.get_helpers();
    let now = sc_core::now_millis();
    for (index, task) in tasks.iter().enumerate() {
        if task.status == RunStatus::Running
            && let Some(mut row) = rows.row_data(index)
        {
            row.duration = duration(task, now);
            if w.get_detail_open() && row.id == w.get_helper().id {
                w.set_helper(row.clone());
            }
            rows.set_row_data(index, row);
        }
    }
}

pub(super) fn detail(w: &Phone, task: &Task) {
    w.set_helper(card(task, sc_core::now_millis()));
    w.set_helper_prompt(render::blocks(&task.prompt).as_slice().into());
    w.set_worktree(task.worktree.as_deref().unwrap_or_default().into());
    let entries: Vec<_> = sc_core::summary::log_entries(&task.log)
        .into_iter()
        .map(|(kind, text)| {
            let tool = kind == "Tool";
            let error = matches!(kind.as_str(), "Error" | "Failed");
            render::bubble(&kind, &text, error, tool, 0)
        })
        .collect();
    w.set_helper_log(entries.as_slice().into());
    w.set_helper_result(if task.status == RunStatus::Running {
        Default::default()
    } else {
        render::blocks(&task.result).as_slice().into()
    });
    w.set_detail_open(true);
    #[cfg(debug_assertions)]
    println!("e2e: helper detail log {}", w.get_helper_log().row_count());
}

impl App {
    pub(super) fn show_helpers(&self, w: &Phone, id: Uuid) {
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

#[test]
fn helper_cards_follow_live_time_then_freeze_at_completion() {
    let mut task = Task {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        provider: Provider::Codex,
        model: None,
        prompt: "\n  Test search  \nMore instructions".into(),
        workdir: ".".into(),
        worktree: None,
        status: RunStatus::Running,
        result: String::new(),
        log: String::new(),
        created_at: 1000,
        updated_at: 3000,
    };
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

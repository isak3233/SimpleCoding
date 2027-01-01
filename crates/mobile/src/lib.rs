#[cfg(target_os = "android")]
mod camera;
mod chat;
#[cfg(test)]
mod clicks;
mod compose;
mod computers;
use computers::Computers;
mod delete;
mod folders;
mod helpers;
#[cfg(target_os = "android")]
mod installer;
mod media;
mod network;
mod new_chat;
mod outbox;
mod push;
#[cfg(any(test, target_os = "android"))]
mod qr;
mod questions;
mod render;
mod rules;
mod side;
mod sync;
mod update;
mod usage;
mod workflows;
use anyhow::{Context, Result};
use chat::Chat;
use network::{Link, Update};
use sc_core::{
    Provider,
    pairing::Pairing,
    protocol::{ClientMsg, ServerMsg, SessionInfo, WorkflowOp, WorkflowSummary},
};
use slint::fontique_012::{fontique::GenericFamily, shared_collection};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;
slint::include_modules!();

/// The real name of the system's monospace font.
fn mono_family() -> SharedString {
    let mut fonts = shared_collection();
    // macOS answers Courier for the generic family.
    if fonts.family_by_name("Menlo").is_some() {
        return "Menlo".into();
    }
    let id = fonts.generic_families(GenericFamily::Monospace).next();
    id.and_then(|id| fonts.family_name(id).map(Into::into))
        .unwrap_or_else(|| "monospace".into())
}

fn set_mono_font(w: &Phone) {
    static FAMILY: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| mono_family().into());
    w.global::<Mono>().set_family(FAMILY.as_str().into());
    let weak_links = w.as_weak();
    w.global::<MobileLinks>().on_open(move |url| {
        let u = url.to_string();
        if !media::open_url(&u) {
            let _ = media::copy_text(&u);
            if let Some(ui) = weak_links.upgrade() {
                ui.set_toast_text("Copied link".into());
                ui.set_toast_action("".into());
                ui.set_toast_danger(false);
            }
        }
    });
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Settings {
    pairing: Option<Pairing>,
    #[serde(default)]
    cache_id: Uuid,
    #[serde(default)]
    sides: HashMap<Uuid, side::Side>,
    #[serde(default)]
    leaders: HashMap<Uuid, bool>,
    #[serde(default)]
    session_workflows: HashMap<Uuid, Option<String>>,
    #[serde(default)]
    vm_workflows: Vec<WorkflowSummary>,
    #[serde(default)]
    vm_workflow_texts: HashMap<String, String>,
    #[serde(default)]
    outbox: HashMap<Uuid, outbox::Outgoing>,
    /// Borttagna chattar, äldst först.
    #[serde(default)]
    deleted: Vec<Uuid>,
    /// Den nya chatten innan första meddelandet.
    #[serde(default)]
    draft: Option<compose::Draft>,
    /// Plats och val för den senast skapade chatten.
    #[serde(default)]
    last: Option<compose::Draft>,
    #[serde(default)]
    pending: HashMap<Uuid, compose::Pending>,
    /// Vad "Default" betydde senast på VM:en: (modell, nivå).
    #[serde(default)]
    vm_defaults: HashMap<Provider, (Option<String>, Option<String>)>,
    #[serde(default)]
    push: push::Prefs,
    #[serde(default)]
    voice_language: media::VoiceLanguage,
}
impl Settings {
    /// Migrates legacy `leaders[id]` entries into `session_workflows`.
    fn migrate_leaders(&mut self) -> bool {
        let mut changed = false;
        for (&id, &leader) in &self.leaders {
            if let std::collections::hash_map::Entry::Vacant(e) = self.session_workflows.entry(id) {
                e.insert(leader.then(|| "leader".to_string()));
                changed = true;
            }
        }
        changed
    }

    /// Forgets everything that belongs to the VM. The phone's own choices stay.
    fn forget_vm(&mut self) {
        *self = Settings {
            push: std::mem::take(&mut self.push),
            voice_language: self.voice_language,
            ..Default::default()
        };
    }

    fn workflow_for(&self, session_id: Uuid) -> Option<String> {
        if let Some(choice) = self.session_workflows.get(&session_id) {
            return choice.clone();
        }
        if let Some(&leader) = self.leaders.get(&session_id) {
            return leader.then(|| "leader".to_string());
        }
        Some("leader".to_string())
    }

    fn workflow_text(&self, id: Option<&str>) -> Option<String> {
        let id = id?;
        if let Some(text) = self.vm_workflow_texts.get(id) {
            return Some(text.clone());
        }
        if id == "leader" {
            return Some(sc_core::workflow_text::LEADER.to_string());
        }
        sc_core::workflows::default_content(id).map(str::to_string)
    }

    fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("tmp");
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        if tmp.exists() {
            fs::remove_file(&tmp)?;
        }
        let mut file = options.open(&tmp)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        fs::rename(tmp, path)?;
        Ok(())
    }
}
fn session(folder: &str, agent: i32, model: &str, yolo: bool) -> SessionInfo {
    SessionInfo {
        created_by: None,
        needs_approval: false,
        session_id: Uuid::new_v4(),
        provider: Provider::ALL
            .get(agent as usize)
            .copied()
            .unwrap_or(Provider::Claude),
        workdir: folder.trim().into(),
        model: (!model.trim().is_empty()).then(|| model.trim().into()),
        title: String::new(),
        updated_at: sc_core::now(),
        running: false,
        last_seq: 0,
        conversation_id: None,
        yolo,
        mode: Default::default(),
        archived: false,
        archived_at: None,
        helper_total: 0,
        helper_running: 0,
        helper_active: 0,
        effort: None,
        workflow: None,
        used_model: None,
        used_effort: None,
        continue_on_reset: None,
        wakeup_at: None,
        account: None,
    }
}
/// The last part of a path, from this computer or from a Windows one.
fn basename(folder: &str) -> &str {
    let trimmed = folder.trim_end_matches(['/', '\\']);
    if trimmed == "standalone" {
        return "General";
    }
    let last = trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|n| !n.is_empty())
        .unwrap_or(folder);
    if last == "standalone" {
        "General"
    } else {
        last
    }
}
fn can_archive(session_id: Uuid, daemon: &[SessionInfo], computers: &Computers) -> bool {
    daemon.iter().any(|d| d.session_id == session_id)
        || computers.owner(session_id).is_some_and(|h| h.online)
}
fn can_delete(session_id: Uuid, daemon: &[SessionInfo], computers: &Computers) -> bool {
    daemon.iter().any(|d| d.session_id == session_id)
        || computers
            .owner(session_id)
            .is_some_and(|h| h.online && h.capabilities.can_delete)
}
/// Splits chats into active (grouped by folder, or computer and project) and archived
/// (newest first).
fn partition_sessions(
    sessions: Vec<SessionInfo>,
    computers: &Computers,
) -> (Vec<SessionInfo>, Vec<SessionInfo>) {
    let (mut archived, mut active): (Vec<_>, Vec<_>) =
        sessions.into_iter().partition(|s| s.archived);
    let mut folders = Vec::new();
    for s in &active {
        let path = SharedString::from(&s.workdir);
        if !folders.contains(&path) {
            folders.push(path);
        }
    }
    active.sort_by_key(|s| folders.iter().position(|f| f.as_str() == s.workdir));
    let group = |s: &SessionInfo| {
        computers
            .owner(s.session_id)
            .map(|h| (h.computer_id, computers::project(h, &s.workdir).key))
    };
    // A computer's projects come in the order of their latest chat.
    let mut latest = HashMap::new();
    for s in &active {
        if let Some(key) = group(s) {
            let at = latest.entry(key).or_insert(s.updated_at);
            *at = s.updated_at.max(*at);
        }
    }
    active.sort_by_cached_key(|s| {
        group(s).map(|key| {
            let project_at = std::cmp::Reverse(latest[&key]);
            (key.0, project_at, key.1, std::cmp::Reverse(s.updated_at))
        })
    });
    archived.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
    (active, archived)
}
fn age_label(updated_at: i64) -> String {
    let age = sc_core::now().saturating_sub(updated_at);
    match age {
        ..60 => "now".into(),
        60..3600 => format!("{}m ago", age / 60),
        3600..86400 => format!("{}h ago", age / 3600),
        _ => format!("{}d ago", age / 86400),
    }
}
fn row_key(r: &Row) -> (&str, &str, &str, &str) {
    (
        r.kind.as_str(),
        r.id.as_str(),
        r.chat_id.as_str(),
        r.group_id.as_str(),
    )
}

fn sync_rows_model(current: ModelRc<Row>, next: Vec<Row>) -> Option<ModelRc<Row>> {
    let Some(model) = current.as_any().downcast_ref::<VecModel<Row>>() else {
        return Some(ModelRc::new(VecModel::from(next)));
    };
    for i in (0..model.row_count()).rev() {
        let cur = model.row_data(i).unwrap();
        if !next.iter().any(|n| row_key(n) == row_key(&cur)) {
            model.remove(i);
        }
    }
    for (i, row) in next.into_iter().enumerate() {
        if i < model.row_count() {
            let cur = model.row_data(i).unwrap();
            if row_key(&cur) == row_key(&row) {
                if cur != row {
                    model.set_row_data(i, row);
                }
            } else if let Some(pos) = ((i + 1)..model.row_count()).find(|&j| {
                model
                    .row_data(j)
                    .is_some_and(|r| row_key(&r) == row_key(&row))
            }) {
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

fn push_helper_rows(
    out: &mut Vec<Row>,
    session_id: Uuid,
    archived: bool,
    online: bool,
    tasks: &[&sc_core::Task],
    list_helpers: &helpers::ListHelpers,
) {
    if tasks.is_empty() {
        out.push(Row {
            kind: "loading".into(),
            id: session_id.to_string().into(),
            chat_id: session_id.to_string().into(),
            title: if online {
                "Loading helpers…".into()
            } else {
                "Offline: helpers not loaded".into()
            },
            archived,
            ..Default::default()
        });
        return;
    }
    let grouped = helpers::group_tasks(tasks.iter().copied());
    for (group, items) in [
        (helpers::Group::InProgress, grouped.in_progress),
        (helpers::Group::Done, grouped.done),
    ] {
        if items.is_empty() {
            continue;
        }
        let open = list_helpers.is_group_open(session_id, group);
        out.push(Row {
            kind: "group".into(),
            id: format!("{session_id}:{}", group.id()).into(),
            chat_id: session_id.to_string().into(),
            title: group.title(items.len()).into(),
            helpers_expanded: open,
            group_id: group.id().into(),
            archived,
            ..Default::default()
        });
        if open {
            for task in items {
                out.push(Row {
                    kind: "helper".into(),
                    id: task.id.to_string().into(),
                    chat_id: session_id.to_string().into(),
                    title: task.short_prompt().into(),
                    detail: helpers::row_detail(task).into(),
                    agent: task.provider.label().into(),
                    status: task.status.id().into(),
                    archived,
                    ..Default::default()
                });
            }
        }
    }
}

struct HelperSource<'a> {
    online: bool,
    tasks: &'a HashMap<Uuid, Vec<sc_core::Task>>,
    cache: &'a sync::Cache,
    marks: HashMap<Uuid, sync::Marks>,
    list: &'a helpers::ListHelpers,
}
impl HelperSource<'_> {
    /// Adds a chat's row with its helper summary and, when unfolded, its helpers.
    fn push(&self, out: &mut Vec<Row>, s: &SessionInfo, mut chat: Row) {
        let id = s.session_id;
        let live = self.tasks.get(&id).map_or(&[][..], Vec::as_slice);
        let stale = self.online && !self.list.followed.contains(&id);
        let loaded = helpers::counts(live, self.marks.get(&id));
        let (total, running) = helpers::shown_counts(s, stale, loaded);
        let expanded = total > 0 && self.list.is_chat_open(id);
        chat.helper_total = total as i32;
        chat.helper_running = running as i32;
        chat.helper_summary = helpers::summary(total, running).into();
        chat.helpers_expanded = expanded;
        let archived = chat.archived;
        out.push(chat);
        if expanded {
            let synced = self.cache.tasks_for(id);
            let tasks = helpers::merge(live, &synced);
            push_helper_rows(out, id, archived, self.online, &tasks, self.list);
        }
    }
}

fn show_sessions(
    w: &Phone,
    sessions: Vec<SessionInfo>,
    daemon: &[SessionInfo],
    computers: &Computers,
    tasks: &HashMap<Uuid, Vec<sc_core::Task>>,
    cache: &sync::Cache,
    list_helpers: &helpers::ListHelpers,
) -> Vec<SessionInfo> {
    let source = HelperSource {
        online: w.get_online(),
        tasks,
        cache,
        marks: cache.task_marks(),
        list: list_helpers,
    };
    let (active, archived) = partition_sessions(sessions, computers);
    let mut last = "";
    let mut previous = None;
    let mut last_project = String::new();
    let mut rows = vec![];
    for s in &active {
        let time = age_label(s.updated_at);
        let host = computers.owner(s.session_id);
        let owner = host.map(|h| h.computer_id);
        let new_computer = previous != owner;
        let project = host.map(|h| computers::project(h, &s.workdir));
        let new_project = project
            .as_ref()
            .filter(|p| new_computer || p.key != last_project);
        let chat = Row {
            kind: "chat".into(),
            id: s.session_id.to_string().into(),
            chat_id: s.session_id.to_string().into(),
            needs_approval: s.needs_approval,
            title: if s.title.is_empty() {
                "Untitled chat".into()
            } else {
                s.title.as_str().into()
            },
            detail: {
                let mut detail = format!("{}   ·   {time}", s.provider.label());
                if s.created_by.is_some() {
                    detail.push_str(" · Created by an agent");
                }
                detail.into()
            },
            computer: host
                .filter(|_| new_computer)
                .map(|h| computers::heading(h).into())
                .unwrap_or_default(),
            project: new_project.map(|p| p.name.into()).unwrap_or_default(),
            folder: if host.is_some() || s.workdir == last {
                "".into()
            } else {
                basename(&s.workdir).into()
            },
            path: match new_project {
                Some(p) => p.path.into(),
                None if host.is_some() => "".into(),
                None => s.workdir.as_str().into(),
            },
            active: s.running,
            waiting_label: match helpers::chat_state(s.needs_approval, s.running, s.helper_running)
            {
                helpers::ChatState::Waiting(n) => helpers::waiting_label(n).into(),
                _ => SharedString::new(),
            },
            archived: false,
            can_archive: can_archive(s.session_id, daemon, computers),
            can_delete: can_delete(s.session_id, daemon, computers),
            ..Default::default()
        };
        source.push(&mut rows, s, chat);
        last = &s.workdir;
        previous = owner;
        last_project = project.map(|p| p.key).unwrap_or_default();
    }
    let mut archived_rows = Vec::new();
    for s in &archived {
        let time = age_label(s.updated_at);
        let host = computers.owner(s.session_id);
        let chat = Row {
            kind: "chat".into(),
            id: s.session_id.to_string().into(),
            chat_id: s.session_id.to_string().into(),
            needs_approval: false,
            title: if s.title.is_empty() {
                "Untitled chat".into()
            } else {
                s.title.as_str().into()
            },
            detail: {
                let mut detail = if let Some(h) = host {
                    format!(
                        "{} · {} · {} · {time}",
                        h.name,
                        computers::project(h, &s.workdir).name,
                        s.provider.label()
                    )
                } else {
                    format!("{} · {} · {time}", basename(&s.workdir), s.provider.label())
                };
                if s.created_by.is_some() {
                    detail.push_str(" · Created by an agent");
                }
                detail.into()
            },
            archived: true,
            can_archive: can_archive(s.session_id, daemon, computers),
            can_delete: can_delete(s.session_id, daemon, computers),
            ..Default::default()
        };
        source.push(&mut archived_rows, s, chat);
    }
    let empty: Vec<SharedString> = computers
        .hosts
        .iter()
        .filter(|host| {
            !active
                .iter()
                .any(|s| computers.owner(s.session_id) == Some(*host))
        })
        .map(|host| computers::heading(host).into())
        .collect();
    w.set_empty_computers(ModelRc::from(empty.as_slice()));
    if let Some(model) = sync_rows_model(w.get_rows(), rows) {
        w.set_rows(model);
    }
    w.set_archived_count(archived.len() as i32);
    if let Some(model) = sync_rows_model(w.get_archived_rows(), archived_rows) {
        w.set_archived_rows(model);
    }
    if archived.is_empty() && w.get_show_archived() {
        w.set_show_archived(false);
    }

    let mut all = active;
    all.extend(archived);
    all
}
/// Which approval choices the card offers for the open chat.
fn show_rights(w: &Phone, computers: &Computers) {
    let (allow, always) = computers.approval_rights();
    w.set_approval_can_allow(allow);
    w.set_approval_can_always(always);
}
fn show_queue(w: &Phone, items: &[sc_core::queue::QueuedMessage]) {
    let rows: Vec<_> = items
        .iter()
        .map(|m| QueueRow {
            key: m.id.to_string().into(),
            badge: m.badge().into(),
            preview: m.preview().into(),
            time: m.time().into(),
            sent: m.sent,
        })
        .collect();
    w.set_queue_rows(ModelRc::from(rows.as_slice()));
}
fn show_earlier(w: &Phone, c: &mut Chat) {
    if c.window_start.unwrap_or(0) == 0 {
        return;
    }
    w.invoke_prepare_prepend();
    sync_chat(w, c, true);
}

fn show_chat(w: &Phone, c: &mut Chat) {
    sync_chat(w, c, false);
}

fn clear_waiting(w: &Phone) {
    w.set_waiting_helpers(0);
    w.set_waiting_label("".into());
}

fn sync_chat(w: &Phone, c: &mut Chat, reveal_earlier: bool) {
    w.set_approval(
        c.approvals
            .card()
            .map(|r| {
                let shown = r.shown();
                ApprovalView {
                    key: r.id.as_str().into(),
                    tool: shown.tool.into(),
                    summary: shown.summary.into(),
                    input: shown.input.into(),
                    cut: shown.cut,
                }
            })
            .unwrap_or_default(),
    );
    w.set_project(basename(&c.info.workdir).into());
    w.set_chat_id(c.info.session_id.to_string().into());
    w.set_chat_title(if c.info.title.is_empty() {
        "Untitled chat".into()
    } else {
        c.info.title.as_str().into()
    });
    let helper_title = c.helper.map(|_| c.info.title.as_str().into());
    w.set_helper_title(helper_title.unwrap_or_default());
    w.set_agent(c.info.provider.label().into());
    w.set_quota(c.quota.as_str().into());
    w.set_context_use(usage::context(c.context.0, c.context.1).into());
    let running = c.info.running || c.seq < c.info.last_seq;
    w.set_running(running);
    // Väntande hjälpagenter visas bara när själva chatten inte kör och inte är arkiverad.
    let waiting = if running || c.info.archived || c.helper.is_some() {
        0
    } else {
        c.info.helper_running
    };
    w.set_waiting_helpers(waiting as i32);
    w.set_waiting_label(if waiting > 0 {
        helpers::waiting_label(waiting).into()
    } else {
        SharedString::new()
    });
    w.set_plan_strip(!running && c.plan_ready());
    w.set_can_continue(c.can_continue());
    let model = w.get_bubbles();
    let rows = model
        .as_any()
        .downcast_ref::<VecModel<Bubble>>()
        .expect("mutable chat model");
    if rows.row_count() == 0 {
        c.rows.clear();
        c.window_start = None;
        c.rendered_items = 0;
    }
    let prev_items = c.rendered_items;
    let prev_window_start = c.window_start;
    let mut prev_rows = std::mem::take(&mut c.rows);
    let following = w.get_chat_follow();
    let user_sent = !reveal_earlier
        && c.items
            .iter()
            .skip(prev_items)
            .any(|i| i.role == sc_core::Role::User);
    let grouped = sc_core::tools::group(&c.tool_entries(), running);
    let window = sc_core::tools::visible_window(
        prev_window_start,
        grouped.len(),
        following || user_sent,
        reveal_earlier,
    );
    let new_start = window.start;
    let visible = &grouped[window];
    let prev_start = prev_window_start.unwrap_or(new_start);
    let build_bubble = |row: &sc_core::tools::Row| match row {
        sc_core::tools::Row::Single(i) => {
            let item = &c.items[*i];
            // An agent's question block is a card above the field, never text.
            let shown = if item.tool.is_none()
                && (item.role == sc_core::Role::Assistant || item.label == "Side agent")
            {
                questions::shown(&item.text, c.streaming(*i))
            } else {
                questions::Shown::plain(&item.text)
            };
            let mut b = render::bubble(
                &item.label,
                &shown.text,
                item.error,
                item.tool.is_some(),
                item.at,
            );
            if !shown.copyable {
                b.body = SharedString::new();
            }
            b.own = item.own;
            b.from_other = item.role == sc_core::Role::User && !item.own;
            if !item.images.is_empty() {
                b.images = ModelRc::from(item.images.as_slice());
            } else if item.tool.is_none()
                && item.own
                && let Some(imgs) = c.sent_thumbs.get(&item.text)
                && !imgs.is_empty()
            {
                b.images = ModelRc::from(imgs.as_slice());
            }
            #[cfg(debug_assertions)]
            if !b.tool && !b.sent.is_empty() {
                println!("e2e: daemon bubble time {}", b.sent);
            }
            #[cfg(debug_assertions)]
            if item.label == "Side agent" {
                println!("e2e: side reply");
            }
            b
        }
        sc_core::tools::Row::ToolRun(run) => {
            render::tool_run(run, &c.items, c.expanded_runs.contains(&run.range.start))
        }
    };
    let mut any_updated = false;
    let mut skip_fresh = 0usize;
    if rows.row_count() == prev_rows.len() && !prev_rows.is_empty() && prev_start != new_start {
        if new_start < prev_start && prev_start <= grouped.len() {
            let added = prev_start - new_start;
            for (i, row) in visible.iter().take(added).enumerate() {
                rows.insert(i, build_bubble(row));
            }
            let mut shifted = Vec::with_capacity(added + prev_rows.len());
            shifted.extend_from_slice(&visible[..added]);
            shifted.append(&mut prev_rows);
            prev_rows = shifted;
            skip_fresh = added;
            any_updated = true;
        } else if new_start > prev_start {
            let removed = (new_start - prev_start).min(rows.row_count());
            for _ in 0..removed {
                rows.remove(0);
            }
            prev_rows.drain(..removed);
            any_updated = true;
        }
    }
    for (row_idx, row) in visible.iter().enumerate().skip(skip_fresh) {
        let row_end = match row {
            sc_core::tools::Row::Single(i) => i + 1,
            sc_core::tools::Row::ToolRun(r) => r.range.end,
        };
        let changed = row_idx >= rows.row_count()
            || prev_rows.get(row_idx) != Some(row)
            || row_end > c.dirty_from;
        if !changed {
            continue;
        }
        any_updated = true;
        let bubble = build_bubble(row);
        if row_idx < rows.row_count() {
            if !render::update_bubble_in_place(rows, row_idx, &bubble) {
                rows.set_row_data(row_idx, bubble);
            }
        } else {
            rows.push(bubble);
        }
    }
    while rows.row_count() > visible.len() {
        rows.remove(rows.row_count() - 1);
        any_updated = true;
    }
    c.rows = visible.to_vec();
    c.window_start = (!grouped.is_empty()).then_some(new_start);
    c.rendered_items = c.items.len();
    c.dirty_from = c.items.len();
    w.set_hidden_messages(new_start as i32);
    if reveal_earlier {
        // Scroll position is anchored by prepare_prepend(); do not jump.
    } else if user_sent {
        w.invoke_stick_to_bottom();
    } else if any_updated {
        w.invoke_clear_scroll_suppress();
    }
}

fn toggle_tool_run(w: &Phone, c: &mut Chat, start: usize) {
    w.invoke_suppress_next_scroll();
    c.toggle_run(start);
    if let Some(row_idx) = c.rows.iter().position(|row| match row {
        sc_core::tools::Row::ToolRun(run) => run.range.start == start,
        sc_core::tools::Row::Single(_) => false,
    }) && let sc_core::tools::Row::ToolRun(run) = &c.rows[row_idx]
    {
        let model = w.get_bubbles();
        if let Some(rows) = model.as_any().downcast_ref::<VecModel<Bubble>>()
            && row_idx < rows.row_count()
        {
            let expanded = c.expanded_runs.contains(&start);
            rows.set_row_data(row_idx, render::tool_run(run, &c.items, expanded));
        }
        c.dirty_from = c.items.len();
    }
}

struct RefreshState {
    started: std::time::Instant,
    reconnecting: bool,
    got_sessions: bool,
    got_computers: bool,
}

struct SendingState {
    started: std::time::Instant,
    acked: bool,
}

struct ArchiveUndo {
    session_id: Uuid,
    archived: bool,
}

struct ToastState {
    expires: std::time::Instant,
    undo: Option<ArchiveUndo>,
}

struct PendingArchive {
    session_id: Uuid,
    computer_id: Option<Uuid>,
    previous: bool,
}

fn join_voice(prefix: &str, text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return prefix.to_string();
    }
    if prefix.trim().is_empty() {
        t.to_string()
    } else if prefix.ends_with(char::is_whitespace) {
        format!("{prefix}{t}")
    } else {
        format!("{prefix} {t}")
    }
}

struct App {
    settings: Settings,
    path: PathBuf,
    runtime: tokio::runtime::Runtime,
    link: Option<Link>,
    sessions: Vec<SessionInfo>,
    chat: Option<Chat>,
    readonly_chat: Option<Chat>,
    tasks: HashMap<Uuid, Vec<sc_core::Task>>,
    list_helpers: helpers::ListHelpers,
    daemon_task_subs: HashSet<Uuid>,
    computer_task_subs: HashMap<Uuid, Uuid>,
    computers: Computers,
    daemon: Vec<SessionInfo>,
    cache: sync::Cache,
    updater: update::Updater,
    creation_sent: Option<std::time::Instant>,
    usage_pending: Option<std::time::Instant>,
    vm_models: sc_core::models::Catalog,
    /// The VM's latest quota, per agent and extra account (`None` = usual login).
    quotas: HashMap<(Provider, Option<String>), String>,
    browsing: Option<std::time::Instant>,
    dir_path: String,
    dir_entries: Vec<sc_core::protocol::DirEntry>,
    refresh_state: Option<RefreshState>,
    sending_state: Option<SendingState>,
    toast: Option<ToastState>,
    archive_pending: Option<PendingArchive>,
    /// Obekräftade borttagningar, med datorn för en datorchatt.
    delete_pending: HashMap<Uuid, Option<Uuid>>,
    /// Meddelanden i utkorgen som skickas igen när chattens kö har kommit.
    resend: HashMap<Uuid, Vec<Uuid>>,
    wf: workflows::WorkflowState,
    rules: rules::RulesState,
    /// Utkastet är den öppna chatten (även medan platsen byts).
    drafting: bool,
    /// Datorn som håller på att skapa utkastets chat.
    creating: Option<Uuid>,
    /// "Custom model…" är valt men inte skrivet klart.
    custom_model: bool,
    /// Ett byte som datorn kan säga nej till.
    settings_pending: Option<Uuid>,
    /// Daemonen känner inte till `SetSettings`.
    lacks_settings: bool,
    /// Plan-turen som inte visat sig än: chatt, text och utkastet den kom från.
    plan_sent: Option<(Uuid, String, Option<compose::Draft>)>,
    delete_guard: sc_core::DeleteGuard,
    /// Chatten som dialogen frågar om.
    delete_asked: Option<Uuid>,
    draft_saved: std::time::Instant,
    push: push::State,
    pending_images: Vec<sc_core::protocol::ImageAttachment>,
    pending_thumbs: Vec<Option<slint::Image>>,
    voice_prefix: Option<String>,
    voice_committed: String,
    notes_roadmap: String,
    notes_fixes: String,
    notes_status: String,
    notes_tab: i32,
    notes_show_all: bool,
    notes_busy: bool,
    notes_pending: Option<std::time::Instant>,
    git_switching: bool,
    /// Question flows per chat, so choices survive a refresh and a switch of chats.
    questions: HashMap<Uuid, questions::Asked>,
    /// What the question card shows now.
    question_shown: Option<questions::Card>,
}
impl App {
    fn new(settings: Settings, path: PathBuf, runtime: tokio::runtime::Runtime) -> Self {
        Self {
            settings,
            path,
            runtime,
            link: None,
            sessions: vec![],
            chat: None,
            readonly_chat: None,
            tasks: Default::default(),
            list_helpers: Default::default(),
            daemon_task_subs: Default::default(),
            computer_task_subs: Default::default(),
            computers: Default::default(),
            daemon: vec![],
            cache: Default::default(),
            updater: update::Updater::new(),
            creation_sent: None,
            usage_pending: None,
            vm_models: Default::default(),
            quotas: Default::default(),
            browsing: None,
            dir_path: String::new(),
            dir_entries: vec![],
            refresh_state: None,
            sending_state: None,
            toast: None,
            archive_pending: None,
            delete_pending: Default::default(),
            resend: Default::default(),
            wf: Default::default(),
            rules: Default::default(),
            drafting: false,
            creating: None,
            custom_model: false,
            settings_pending: None,
            lacks_settings: false,
            plan_sent: None,
            delete_guard: Default::default(),
            delete_asked: None,
            draft_saved: std::time::Instant::now(),
            push: Default::default(),
            pending_images: Vec::new(),
            pending_thumbs: Vec::new(),
            voice_prefix: None,
            voice_committed: String::new(),
            notes_roadmap: String::new(),
            notes_fixes: String::new(),
            notes_status: String::new(),
            notes_tab: 0,
            notes_show_all: false,
            notes_busy: false,
            notes_pending: None,
            git_switching: false,
            questions: Default::default(),
            question_shown: None,
        }
    }
    fn cache_path(&self) -> PathBuf {
        self.path
            .with_file_name(format!("sync-{}.json", self.settings.cache_id))
    }
    fn connect(&mut self, w: &Phone, p: Pairing) {
        w.set_vm_update_supported(false);
        w.set_vm_update_label("Connecting…".into());
        self.disconnect_computers(w);
        self.usage_pending = None;
        self.quotas.clear();
        w.set_usage_cards(Default::default());
        w.set_usage_busy(false);
        w.set_usage_status("".into());
        w.set_vm(p.name.as_str().into());
        w.set_online(false);
        w.set_problem("".into());
        let path = self.cache_path();
        self.cache = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        self.render(w);
        self.push_reset();
        self.link = Some(Link::connect(&self.runtime, p, path));
    }
    fn render(&mut self, w: &Phone) {
        let mut merged = self
            .computers
            .merged(self.cache.merged(&self.daemon), &self.daemon);
        merged.retain(|s| !self.is_hidden(s.session_id));
        self.list_helpers.followed = self
            .daemon_task_subs
            .iter()
            .chain(self.computer_task_subs.keys())
            .copied()
            .collect();
        self.sessions = show_sessions(
            w,
            merged,
            &self.daemon,
            &self.computers,
            &self.tasks,
            &self.cache,
            &self.list_helpers,
        );
        let mut folders = vec![];
        for s in &self.daemon {
            let path = folders::folder(&s.workdir);
            if !folders.contains(&path) {
                folders.push(path)
            }
        }
        w.set_folders(ModelRc::from(folders.as_slice()));
        show_rights(w, &self.computers);
        self.show_delete_rights(w);
        self.show_creator(w);
    }

    pub(crate) fn show_creator(&self, w: &Phone) {
        let creator = self
            .chat
            .as_ref()
            .or(self.readonly_chat.as_ref())
            .and_then(|c| c.info.created_by);
        let source = creator.and_then(|id| self.sessions.iter().find(|s| s.session_id == id));
        let label = match (creator, source) {
            (_, Some(s)) => format!(
                "Created by {}",
                if s.title.is_empty() {
                    "Untitled chat"
                } else {
                    s.title.as_str()
                }
            ),
            (Some(_), None) => "Created by another chat".into(),
            _ => String::new(),
        };
        w.set_creator_label(label.into());
        w.set_creator_id(
            source
                .map(|s| s.session_id.to_string())
                .unwrap_or_default()
                .into(),
        );
    }
    fn subscribe_chat_tasks(&mut self, w: &Phone, id: Uuid) {
        if !w.get_online() {
            return;
        }
        if let Some(s) = self.daemon.iter().find(|s| s.session_id == id) {
            let after_seq = s.last_seq;
            if self.daemon_task_subs.insert(id) {
                self.send(ClientMsg::Attach {
                    session_id: id,
                    after_seq,
                });
            }
        } else if let Some(host) = self.computers.owner(id).filter(|h| h.online) {
            let computer_id = host.computer_id;
            if self.computer_task_subs.insert(id, computer_id) != Some(computer_id) {
                self.send(ClientMsg::ComputerOpen {
                    computer_id,
                    session_id: id,
                });
            }
        }
    }
    fn subscribe_expanded_daemon(&mut self, w: &Phone) {
        if !w.get_online() {
            return;
        }
        for id in self.list_helpers.expanded_chat_ids() {
            if self.daemon.iter().any(|s| s.session_id == id) {
                self.subscribe_chat_tasks(w, id);
            }
        }
        // Refresh any daemon chat where we still hold a stale running helper.
        let stale: Vec<(Uuid, u64)> = self
            .daemon
            .iter()
            .filter(|s| {
                !self.daemon_task_subs.contains(&s.session_id)
                    && self
                        .tasks
                        .get(&s.session_id)
                        .is_some_and(|v| helpers::running(v) > 0)
            })
            .map(|s| (s.session_id, s.last_seq))
            .collect();
        for (session_id, after_seq) in stale {
            if self.daemon_task_subs.insert(session_id) {
                self.send(ClientMsg::Attach {
                    session_id,
                    after_seq,
                });
            }
        }
    }
    fn subscribe_expanded_computers(&mut self, w: &Phone) {
        self.computer_task_subs.retain(|_, cid| {
            self.computers
                .hosts
                .iter()
                .any(|h| h.computer_id == *cid && h.online)
        });
        if !w.get_online() {
            return;
        }
        for id in self.list_helpers.expanded_chat_ids() {
            if self.computers.owner(id).is_some_and(|h| h.online) {
                self.subscribe_chat_tasks(w, id);
            }
        }
    }
    fn toggle_chat_helpers(&mut self, w: &Phone, id: Uuid) {
        if self.list_helpers.toggle_chat(id) {
            self.subscribe_chat_tasks(w, id);
        } else if let Some(computer_id) = self.computer_task_subs.remove(&id)
            && self.chat.as_ref().is_none_or(|c| c.info.session_id != id)
        {
            self.send(ClientMsg::ComputerClose {
                computer_id,
                session_id: id,
            });
        }
        self.render(w);
    }
    fn show_toast(
        &mut self,
        w: &Phone,
        message: &str,
        action: &str,
        danger: bool,
        duration: Duration,
        undo: Option<ArchiveUndo>,
    ) {
        w.set_toast_text(message.into());
        w.set_toast_action(action.into());
        w.set_toast_danger(danger);
        self.toast = Some(ToastState {
            expires: std::time::Instant::now() + duration,
            undo,
        });
    }
    fn clear_toast(&mut self, w: &Phone) {
        self.toast = None;
        w.set_toast_text("".into());
        w.set_toast_action("".into());
        w.set_toast_danger(false);
    }
    fn start_refresh(&mut self, w: &Phone) {
        if self.refresh_state.is_some() {
            return;
        }
        if w.get_online() {
            self.refresh_state = Some(RefreshState {
                started: std::time::Instant::now(),
                reconnecting: false,
                got_sessions: false,
                got_computers: false,
            });
            w.set_refresh_state(1);
            self.refresh();
        } else if let Some(p) = self.settings.pairing.clone() {
            self.refresh_state = Some(RefreshState {
                started: std::time::Instant::now(),
                reconnecting: true,
                got_sessions: false,
                got_computers: false,
            });
            w.set_refresh_state(2);
            self.connect(w, p);
        }
    }
    fn set_local_archived(&mut self, id: Uuid, computer_id: Option<Uuid>, archived: bool) {
        match computer_id {
            None => {
                if let Some(s) = self.daemon.iter_mut().find(|s| s.session_id == id) {
                    s.archived = archived;
                }
            }
            Some(cid) => {
                if let Some(list) = self.computers.sessions.get_mut(&cid)
                    && let Some(s) = list.iter_mut().find(|s| s.session_id == id)
                {
                    s.archived = archived;
                }
            }
        }
        if let Some(c) = &mut self.chat
            && c.info.session_id == id
        {
            c.info.archived = archived;
        }
    }
    fn archive_chat(
        &mut self,
        w: &Phone,
        id: Uuid,
        archived: bool,
        from_open_chat: bool,
        allow_undo: bool,
    ) {
        if !w.get_online() {
            self.show_toast(
                w,
                "Offline: cannot archive",
                "",
                true,
                Duration::from_secs(3),
                None,
            );
            return;
        }
        let (computer_id, previous) =
            if let Some(s) = self.daemon.iter().find(|s| s.session_id == id) {
                (None, s.archived)
            } else if let Some(host) = self.computers.owner(id).filter(|h| h.online) {
                let cid = host.computer_id;
                let prev = self
                    .computers
                    .sessions
                    .get(&cid)
                    .and_then(|v| v.iter().find(|s| s.session_id == id))
                    .is_some_and(|s| s.archived);
                (Some(cid), prev)
            } else {
                return;
            };
        self.archive_pending = Some(PendingArchive {
            session_id: id,
            computer_id,
            previous,
        });
        self.set_local_archived(id, computer_id, archived);
        self.send(match computer_id {
            None => ClientMsg::Archive {
                session_id: id,
                archived,
            },
            Some(computer_id) => ClientMsg::ComputerArchive {
                computer_id,
                session_id: id,
                archived,
            },
        });
        if self.chat.as_ref().is_some_and(|c| c.info.session_id == id) {
            w.set_chat_archived(archived);
        }
        self.render(w);
        if from_open_chat && archived {
            self.list(w);
        }
        if archived {
            let undo = allow_undo.then_some(ArchiveUndo {
                session_id: id,
                archived: false,
            });
            self.show_toast(
                w,
                "Chat archived",
                if allow_undo { "Undo" } else { "" },
                false,
                Duration::from_secs(4),
                undo,
            );
        } else {
            self.show_toast(
                w,
                "Chat restored",
                "",
                false,
                Duration::from_millis(2500),
                None,
            );
        }
    }
    fn revert_pending_archive(&mut self, w: &Phone, message: &str) {
        if let Some(pending) = self.archive_pending.take() {
            self.set_local_archived(pending.session_id, pending.computer_id, pending.previous);
            if self
                .chat
                .as_ref()
                .is_some_and(|c| c.info.session_id == pending.session_id)
            {
                w.set_chat_archived(pending.previous);
            }
            self.render(w);
        }
        let text = if message.contains("unknown variant") || message.contains("invalid message") {
            "Update the VM's agent service to archive chats"
        } else {
            message
        };
        self.show_toast(w, text, "", true, Duration::from_secs(4), None);
    }
    fn request_usage(&mut self, w: &Phone, force: bool) {
        if self.usage_pending.is_none() && w.get_online() {
            self.usage_pending = Some(std::time::Instant::now());
            w.set_usage_status("".into());
            w.set_usage_busy(true);
            self.send(ClientMsg::Usage {
                check_claude: false,
                stream: true,
                force,
            });
        }
    }
    fn refresh(&self) {
        self.send(ClientMsg::ListComputers);
        self.send(ClientMsg::Sessions);
        if let Some(link) = &self.link {
            let _ = link.refresh.try_send(());
        }
    }
    fn send(&self, msg: ClientMsg) {
        if let Some(l) = &self.link {
            let _ = l.send.send(msg);
        }
    }
    /// Stoppar den öppna chatten eller dess väntande hjälpagenter.
    fn stop_chat(&self, w: &Phone) {
        if let Some(c) = &self.chat
            && w.get_online()
        {
            let session_id = c.info.session_id;
            self.send(if let Some(computer_id) = self.computers.current {
                ClientMsg::ComputerCancel {
                    computer_id,
                    session_id,
                }
            } else {
                ClientMsg::Cancel {
                    session_id,
                    wakeup_only: false,
                }
            });
        }
    }
    fn list(&mut self, w: &Phone) {
        self.keep_draft(w);
        self.drafting = false;
        self.custom_model = false;
        w.set_draft_open(false);
        w.set_cfg_open(false);
        w.set_cfg_line("".into());
        w.set_plan_strip(false);
        w.set_chat_id("".into());
        w.set_helper_title("".into());
        clear_waiting(w);
        w.set_chat_can_delete(false);
        if let Some(computer_id) = self.computers.current.take()
            && let Some(chat) = &self.chat
            && !self.list_helpers.is_chat_open(chat.info.session_id)
        {
            self.send(ClientMsg::ComputerClose {
                computer_id,
                session_id: chat.info.session_id,
            });
        }
        self.chat = None;
        self.readonly_chat = None;
        self.show_creator(w);
        show_rights(w, &self.computers);
        w.set_computer("".into());
        w.set_chat_archived(false);
        w.set_chat_can_archive(false);
        w.set_sending(false);
        self.sending_state = None;
        w.set_notes_open(false);
        w.set_show_notes_buttons(false);
        w.set_git_is_repo(false);
        w.set_git_branch("".into());
        w.set_git_branches(ModelRc::new(VecModel::default()));
        w.set_branch_sheet_open(false);
        self.git_switching = false;
        self.pending_images.clear();
        self.pending_thumbs.clear();
        self.sync_pending_images(w);
        w.set_note("".into());
        w.set_show_note(false);
        w.set_side_working(false);
        w.set_readonly("".into());
        w.set_chat_follow(true);
        w.set_chat_suppress_scroll(false);
        w.set_chat_prepend_pending(false);
        w.set_hidden_messages(0);
        w.set_page(1);
        w.set_draft("".into());
        w.set_bubbles(Default::default());
        self.send(ClientMsg::Sessions);
    }
    fn open(&mut self, w: &Phone, mut c: Chat) {
        self.keep_draft(w);
        self.drafting = false;
        self.custom_model = false;
        w.set_draft_open(false);
        self.readonly_chat = None;
        if let Some(pending) = self.settings.pending.get(&c.info.session_id) {
            pending.apply(&mut c.info);
        }
        self.push.platform.clear(c.info.session_id);
        if w.get_online() {
            self.send(c.attach());
            // Attach also brings the helpers, so the list need not attach again.
            self.daemon_task_subs.insert(c.info.session_id);
        }
        w.set_bubbles(ModelRc::new(VecModel::default()));
        if let Some(side) = self.settings.sides.get(&c.info.session_id) {
            c.side_replies(side);
            w.set_side_working(side.working);
        }
        // The VM's readings say nothing about a computer's logins.
        if self.computers.current.is_none() {
            c.set_quota(self.quotas.get(&(c.info.provider, c.info.account.clone())));
        }
        w.set_chat_archived(c.info.archived);
        w.set_chat_can_archive(c.helper.is_none());
        w.set_sending(false);
        self.sending_state = None;
        if let Some(o) = self.settings.outbox.get(&c.info.session_id) {
            c.queue = o.queue.with_unsent(std::mem::take(&mut c.queue));
        }
        show_queue(w, &c.queue);
        show_rights(w, &self.computers);
        show_chat(w, &mut c);
        self.chat = Some(c);
        self.pending_images.clear();
        self.pending_thumbs.clear();
        self.sync_pending_images(w);
        self.notes_roadmap.clear();
        self.notes_fixes.clear();
        self.notes_status.clear();
        self.refresh_notes(w);
        self.refresh_git_branches(w);
        self.show_creator(w);
        self.show_delete_rights(w);
        self.show_config(w);
        w.invoke_stick_to_bottom();
        w.set_page(3);
    }
    /// Öppnar en chat ur listan.
    fn open_chat(&mut self, w: &Phone, id: Uuid) {
        if let Some(s) = self.sessions.iter().find(|s| s.session_id == id).cloned() {
            if !self.daemon.iter().any(|d| d.session_id == s.session_id) {
                if let Some(host) = self.computers.owner(s.session_id).cloned() {
                    self.open_computer(w, Chat::new(s, None, None), host);
                    return;
                }
                let (note, items) = self.cache.history_items(s.session_id);
                #[cfg(debug_assertions)]
                println!(
                    "e2e: opened synced chat {} with {} messages",
                    s.session_id,
                    items.len()
                );
                #[cfg(debug_assertions)]
                for item in &items {
                    if item.tool.is_none() {
                        let sent = sc_core::message_time::label(item.at);
                        if !sent.is_empty() {
                            println!("e2e: synced bubble time {sent}");
                        }
                    }
                }
                self.push.platform.clear(s.session_id);
                let archived = s.archived;
                let mut ro = Chat::new(s, None, None);
                ro.info.running = false;
                ro.info.helper_running = 0;
                ro.info.helper_active = 0;
                ro.items = items;
                ro.dirty_from = 0;
                w.set_chat_archived(archived);
                w.set_chat_can_archive(false);
                w.set_cfg_line("".into());
                w.set_chat_can_delete(false);
                w.set_plan_strip(false);
                w.set_readonly(note.into());
                w.set_bubbles(ModelRc::new(VecModel::default()));
                show_chat(w, &mut ro);
                self.readonly_chat = Some(ro);
                self.show_creator(w);
                w.invoke_stick_to_bottom();
                w.set_page(3);
                return;
            }
            let wf_id = self.settings.workflow_for(s.session_id);
            let wf_text = self.settings.workflow_text(wf_id.as_deref());
            if let Some(ref id) = wf_id
                && w.get_online()
            {
                self.send(ClientMsg::Workflow {
                    op: WorkflowOp::Read { id: id.clone() },
                });
            }
            self.open(w, Chat::new(s, wf_id, wf_text));
        }
    }
    fn browse(&mut self, w: &Phone, msg: ClientMsg) {
        self.browsing = Some(std::time::Instant::now());
        w.set_loading(true);
        w.set_folder_error("".into());
        self.send(msg);
    }
    fn fallback(&mut self, w: &Phone) {
        self.browsing = None;
        w.set_loading(false);
        w.set_manual(true);
    }
    fn event(&mut self, w: &Phone, msg: ServerMsg) -> Result<()> {
        let (id, seq) = match &msg {
            ServerMsg::Event {
                session_id, seq, ..
            }
            | ServerMsg::Done {
                session_id, seq, ..
            } => (*session_id, *seq),
            _ => return Ok(()),
        };
        if self.plan_sent.as_ref().is_some_and(|p| p.0 == id) {
            self.plan_sent = None;
        }
        self.confirm_sent(&msg)?;
        if self.wf.is_ai_run(id) {
            self.wf_ai_event(w, msg);
            return Ok(());
        }
        let main = sc_core::side::side_id(id);
        let mut save = false;
        if let Some(side) = self.settings.sides.get_mut(&main) {
            save = side.observe_side(seq, &msg);
        } else if let Some(side) = self.settings.sides.get_mut(&id) {
            save = side.observe_main(seq, &msg);
        }
        if self.computers.current.is_none()
            && let Some(c) = &mut self.chat
        {
            let live_limits = id == c.info.session_id
                && seq > c.seq.max(c.info.last_seq)
                && matches!(&msg, ServerMsg::Event {event: sc_core::AgentEvent::Limits { windows }, ..} if !windows.is_empty());
            if c.full_replay(id, seq) {
                w.set_bubbles(ModelRc::new(VecModel::default()));
            }
            if let ServerMsg::Event {
                event: sc_core::AgentEvent::Model { model, effort },
                ..
            } = &msg
                && id == c.info.session_id
                && seq > c.info.last_seq
                && c.info.model.is_none()
            {
                let effort = effort.clone().filter(|_| c.info.effort.is_none());
                self.settings
                    .vm_defaults
                    .insert(c.info.provider, (Some(model.clone()), effort));
                save = true;
            }
            c.apply(msg);
            if c.helper.is_some() && c.seq > 0 && w.get_readonly() == helpers::LOADING {
                w.set_readonly("".into());
            }
            if live_limits {
                let key = (c.info.provider, c.info.account.clone());
                self.quotas.insert(key, c.quota.clone());
            }
            if let Some(side) = self.settings.sides.get(&c.info.session_id) {
                c.side_replies(side);
                w.set_side_working(side.working);
            }
        }
        if save {
            self.settings.save(&self.path)?;
            self.send(ClientMsg::Sessions);
        }
        Ok(())
    }
    fn disconnect_computers(&mut self, w: &Phone) {
        let mut hosts = self.computers.hosts.clone();
        for h in &mut hosts {
            h.online = false;
        }
        self.presence(w, hosts);
    }
    pub(crate) fn sync_pending_images(&self, w: &Phone) {
        let items: Vec<PendingImage> = self
            .pending_images
            .iter()
            .enumerate()
            .map(|(i, a)| PendingImage {
                name: SharedString::from(a.name.as_str()),
                preview: self
                    .pending_thumbs
                    .get(i)
                    .and_then(Clone::clone)
                    .unwrap_or_default(),
            })
            .collect();
        w.set_pending_images(ModelRc::from(items.as_slice()));
    }

    pub(crate) fn show_notes(&self, w: &Phone) {
        let r = sc_core::notes::open_count(&self.notes_roadmap);
        let f = sc_core::notes::open_count(&self.notes_fixes);
        w.set_roadmap_open_count(r as i32);
        w.set_fixes_open_count(f as i32);
        w.set_notes_tab(self.notes_tab);
        w.set_notes_show_all(self.notes_show_all);
        w.set_notes_busy(self.notes_busy);
        w.set_notes_status(self.notes_status.as_str().into());
        let raw = if self.notes_tab == 0 {
            self.notes_roadmap.as_str()
        } else {
            self.notes_fixes.as_str()
        };
        let text = if self.notes_show_all {
            raw.to_string()
        } else {
            sc_core::notes::open_markdown(raw)
        };
        let entries: Vec<NoteItem> = sc_core::notes::entries(raw, self.notes_show_all)
            .into_iter()
            .map(|e| NoteItem {
                line_index: e.line_index as i32,
                checkable: e.checkable,
                checked: e.checked,
                text: e.text.into(),
            })
            .collect();
        w.set_notes_items(ModelRc::from(entries.as_slice()));
        w.set_notes_copy_text(text.as_str().into());
        let blocks: Vec<MdBlock> = render::blocks(&text);
        w.set_notes_blocks(ModelRc::from(blocks.as_slice()));
    }

    pub(crate) fn toggle_note_item(&mut self, w: &Phone, line_index: i32) {
        if line_index < 0 {
            return;
        }
        let Some(c) = &self.chat else { return };
        let tab = self.notes_tab;
        let current = if tab == 0 {
            &self.notes_roadmap
        } else {
            &self.notes_fixes
        };
        let Some(updated) = sc_core::notes::toggle_line(current, line_index as usize) else {
            return;
        };
        let (roadmap, fixes) = if tab == 0 {
            self.notes_roadmap = updated.clone();
            (Some(updated), None)
        } else {
            self.notes_fixes = updated.clone();
            (None, Some(updated))
        };
        self.notes_status.clear();
        self.show_notes(w);
        if !w.get_online() {
            self.notes_status = "Offline — could not save change.".into();
            self.show_notes(w);
            return;
        }
        let msg = if let Some(computer_id) = self.computers.current {
            ClientMsg::ComputerNotesWrite {
                computer_id,
                session_id: c.info.session_id,
                roadmap,
                fixes,
            }
        } else {
            ClientMsg::ProjectNotesWrite {
                workdir: c.info.workdir.clone(),
                roadmap,
                fixes,
            }
        };
        self.send(msg);
    }

    pub(crate) fn refresh_git_branches(&mut self, w: &Phone) {
        let Some(c) = &self.chat else {
            w.set_git_is_repo(false);
            return;
        };
        if c.helper.is_some()
            || c.info.workdir.trim().is_empty()
            || basename(&c.info.workdir) == "General"
        {
            w.set_git_is_repo(false);
            return;
        }
        if !w.get_online() {
            return;
        }
        let msg = if let Some(computer_id) = self.computers.current {
            if !self
                .computers
                .hosts
                .iter()
                .any(|h| h.computer_id == computer_id && h.online)
            {
                return;
            }
            ClientMsg::ComputerGitBranches {
                computer_id,
                session_id: c.info.session_id,
            }
        } else {
            ClientMsg::GitBranches {
                workdir: c.info.workdir.clone(),
            }
        };
        self.send(msg);
    }

    pub(crate) fn refresh_notes(&mut self, w: &Phone) {
        let Some(c) = &self.chat else {
            w.set_show_notes_buttons(false);
            return;
        };
        if c.helper.is_some()
            || c.info.workdir.trim().is_empty()
            || basename(&c.info.workdir) == "General"
        {
            w.set_show_notes_buttons(false);
            return;
        }
        w.set_show_notes_buttons(true);
        if !w.get_online() {
            self.notes_busy = false;
            self.notes_pending = None;
            self.notes_status = "Offline — reconnect to load notes.".into();
            self.show_notes(w);
            return;
        }
        if let Some(computer_id) = self.computers.current
            && !self
                .computers
                .hosts
                .iter()
                .any(|h| h.computer_id == computer_id && h.online)
        {
            self.notes_busy = false;
            self.notes_pending = None;
            self.notes_status = "Computer offline.".into();
            self.show_notes(w);
            return;
        }
        self.notes_busy = true;
        self.notes_pending = Some(std::time::Instant::now());
        self.notes_status.clear();
        self.show_notes(w);
        let msg = if let Some(computer_id) = self.computers.current {
            ClientMsg::ComputerNotesRead {
                computer_id,
                session_id: c.info.session_id,
            }
        } else {
            ClientMsg::ProjectNotesRead {
                workdir: c.info.workdir.clone(),
            }
        };
        self.send(msg);
    }

    fn poll(&mut self, w: &Phone) {
        let voice_active = media::is_voice_active();
        if let Some(chunk) = media::take_voice_committed() {
            if self.voice_committed.is_empty() {
                self.voice_committed = chunk;
            } else {
                self.voice_committed.push(' ');
                self.voice_committed.push_str(&chunk);
            }
            let prefix = self.voice_prefix.as_deref().unwrap_or_default();
            let next = join_voice(prefix, &self.voice_committed);
            w.set_draft(next.into());
        }
        if let Some(partial) = media::take_voice_partial() {
            let prefix = self
                .voice_prefix
                .clone()
                .unwrap_or_else(|| w.get_draft().to_string());
            let live = join_voice(&self.voice_committed, &partial);
            let next = join_voice(&prefix, &live);
            w.set_draft(next.into());
        }
        if let Some(text) = media::take_voice() {
            let prefix = self
                .voice_prefix
                .take()
                .unwrap_or_else(|| w.get_draft().to_string());
            self.voice_committed.clear();
            let next = join_voice(&prefix, &text);
            w.set_draft(next.into());
            w.set_voice_recording(false);
        } else if w.get_voice_recording() != voice_active {
            w.set_voice_recording(voice_active);
            if !voice_active {
                self.voice_prefix = None;
                self.voice_committed.clear();
            }
        }
        if let Some((path, name, mime)) = media::take_image() {
            let read = fs::read(&path);
            let _ = fs::remove_file(&path);
            match read {
                Ok(bytes) => {
                    if self.pending_images.len() < sc_core::attachments::MAX_IMAGES_PER_MESSAGE {
                        match sc_core::attachments::encode_image_bytes(name, mime, &bytes) {
                            Ok(att) => {
                                let thumb = render::decode_thumbnail(&bytes, 128);
                                self.pending_images.push(att);
                                self.pending_thumbs.push(thumb);
                                self.sync_pending_images(w);
                            }
                            Err(e) => w.set_problem(e.into()),
                        }
                    } else {
                        w.set_problem("Max 4 images per message.".into());
                    }
                }
                Err(e) => w.set_problem(format!("Could not read image: {e}").into()),
            }
        }
        if let Some(err) = media::take_error() {
            w.set_problem(err.into());
        }
        if self
            .notes_pending
            .is_some_and(|at| at.elapsed() >= std::time::Duration::from_secs(10))
        {
            self.notes_pending = None;
            self.notes_busy = false;
            self.notes_status = "No reply — try Refresh.".into();
            self.show_notes(w);
        }
        if self
            .toast
            .as_ref()
            .is_some_and(|t| std::time::Instant::now() >= t.expires)
        {
            self.clear_toast(w);
        }
        if let Some(r) = &self.refresh_state {
            if r.got_sessions
                && r.got_computers
                && r.started.elapsed() >= Duration::from_millis(400)
            {
                self.refresh_state = None;
                w.set_refresh_state(0);
                self.show_toast(w, "Updated", "", false, Duration::from_secs(2), None);
            } else if r.started.elapsed() >= Duration::from_secs(10) {
                self.refresh_state = None;
                w.set_refresh_state(0);
                self.show_toast(
                    w,
                    "Refresh failed: no reply",
                    "",
                    true,
                    Duration::from_secs(4),
                    None,
                );
            }
        }
        if let Some(s) = &self.sending_state {
            if s.acked && s.started.elapsed() >= Duration::from_millis(250) {
                self.sending_state = None;
                w.set_sending(false);
            } else if s.started.elapsed() >= Duration::from_secs(10) {
                self.sending_state = None;
                w.set_sending(false);
                self.question_send_failed();
                self.show_toast(
                    w,
                    "Send failed: no reply",
                    "",
                    true,
                    Duration::from_secs(4),
                    None,
                );
            }
        }
        if self
            .browsing
            .is_some_and(|t| t.elapsed() > Duration::from_secs(8))
        {
            self.fallback(w);
        }
        if w.get_starting()
            && self
                .creation_sent
                .is_some_and(|t| t.elapsed() > Duration::from_secs(30))
        {
            w.set_starting(false);
            self.creating = None;
            w.set_problem(
                "No response from the computer. Check the chat list before retrying.".into(),
            );
        }
        if let Some(start) = self.usage_pending {
            if start.elapsed() >= Duration::from_secs(27) {
                self.usage_pending = None;
                usage::stop(w);
            }
            if start.elapsed() >= Duration::from_secs(5) && w.get_usage_cards().row_count() == 0 {
                w.set_usage_status(usage::UPDATE.into());
            }
        }
        self.wf_poll(w);
        self.rules_poll(w);
        if let Err(e) = self.push_poll(w) {
            w.set_problem(e.to_string().into());
        }
        self.updater.poll(w);
        if self.draft_saved.elapsed() >= Duration::from_secs(1) {
            self.draft_saved = std::time::Instant::now();
            self.keep_draft(w);
        }
        let mut changed = false;
        let mut redraw = false;
        while let Some(update) = self.link.as_ref().and_then(|l| l.updates.try_recv().ok()) {
            match update {
                Update::Synced(cache) => {
                    self.cache = cache;
                    w.set_sync_issue("".into());
                    if self.shown_chat().is_some_and(|c| {
                        self.cache.is_deleted(c.info.session_id)
                            || c.helper.is_some_and(|h| self.cache.is_deleted(h.parent))
                    }) {
                        self.list(w);
                    }
                    self.render(w);
                    self.helper_changed(w);
                }
                Update::SyncIssue(reason) => {
                    w.set_sync_issue(reason.into());
                    self.cache = Default::default();
                    self.render(w);
                }
                Update::Online => {
                    if w.get_page() == 4 {
                        self.send(ClientMsg::vm_update(
                            sc_core::protocol::UpdateAction::Status,
                        ));
                    }
                    w.set_online(true);
                    w.set_problem("".into());
                    if let Some(r) = &mut self.refresh_state
                        && r.reconnecting
                    {
                        r.reconnecting = false;
                        w.set_refresh_state(1);
                    }
                    let requests: Vec<_> = self
                        .settings
                        .sides
                        .iter_mut()
                        .flat_map(|(id, s)| s.reconnect(*id))
                        .collect();
                    for msg in requests {
                        self.send(msg);
                    }
                    // Före omsändningen av köade meddelanden.
                    self.resend_settings();
                    self.prepare_resend();
                    self.send(ClientMsg::List);
                    self.send(ClientMsg::ModelCatalog);
                    self.refresh();
                    self.send(ClientMsg::Workflow {
                        op: WorkflowOp::List,
                    });
                    if w.get_page() == 7 {
                        self.request_usage(w, false);
                    }
                    if w.get_page() == 10 {
                        self.wf_request_list(w, self.wf.source, true);
                    }
                    self.rules_online(w);
                    if self.computers.current.is_none()
                        && let Some(c) = &self.chat
                    {
                        self.send(c.attach());
                        self.daemon_task_subs.insert(c.info.session_id);
                    }
                    if w.get_notes_open() {
                        self.refresh_notes(w);
                    }
                    self.subscribe_expanded_daemon(w);
                    self.push_online(w);
                }
                Update::Offline(reason) => {
                    self.notes_busy = false;
                    self.notes_pending = None;
                    w.set_notes_busy(false);
                    self.daemon_task_subs.clear();
                    self.computer_task_subs.clear();
                    self.disconnect_computers(w);
                    self.usage_pending = None;
                    usage::stop(w);
                    if self.sending_state.take().is_some() {
                        self.question_send_failed();
                    }
                    w.set_sending(false);
                    self.archive_pending = None;
                    // Nästa lista visar om de togs bort.
                    self.delete_pending.clear();
                    self.resend.clear();
                    self.wf_offline(w);
                    w.set_online(false);
                    if w.get_vm_update_button() == "Restarting…" {
                        w.set_problem(Default::default());
                    } else {
                        w.set_problem(reason.into());
                    }
                    self.rules_offline(w);
                }
                Update::Data(ServerMsg::Rules { id, reply, .. }) => {
                    self.rules_on_reply(w, id, reply);
                }
                Update::Data(ServerMsg::Task { task }) => redraw |= self.update_task(w, task),
                Update::Data(ServerMsg::ComputerTask { computer_id, task })
                    if self.computers.current == Some(computer_id)
                        || self
                            .computers
                            .owner(task.session_id)
                            .is_some_and(|h| h.computer_id == computer_id)
                        || self.computer_task_subs.get(&task.session_id) == Some(&computer_id) =>
                {
                    redraw |= self.update_task(w, task);
                }
                Update::Data(ServerMsg::ComputerChatCreated {
                    computer_id,
                    session,
                    ..
                }) if w.get_starting() && self.creating == Some(computer_id) => {
                    w.set_starting(false);
                    self.creating = None;
                    if let Some(host) = self
                        .computers
                        .hosts
                        .iter()
                        .find(|h| h.computer_id == computer_id)
                        .cloned()
                    {
                        #[cfg(debug_assertions)]
                        println!("e2e: computer chat created");
                        w.set_problem("".into());
                        if let Err(e) = self.draft_sent(w) {
                            w.set_problem(e.to_string().into());
                        }
                        self.open_computer(w, Chat::new(session, None, None), host);
                    }
                }
                Update::Data(ServerMsg::Queue {
                    session_id,
                    items,
                    received,
                }) => {
                    self.helper_unanswered(w, session_id, received.is_none());
                    if let Err(e) = self.vm_queue(w, session_id, items, received) {
                        w.set_problem(e.to_string().into());
                    }
                }
                Update::Data(ServerMsg::ComputerQueue {
                    computer_id,
                    session_id,
                    items,
                }) if self.computers.current == Some(computer_id) => {
                    if let Some(c) = &mut self.chat
                        && c.info.session_id == session_id
                    {
                        if let Some(s) = &mut self.sending_state {
                            s.acked = true;
                        }
                        c.queue = items;
                        show_queue(w, &c.queue);
                    }
                }
                Update::Data(ServerMsg::Computers { computers }) => {
                    if let Some(r) = &mut self.refresh_state {
                        r.got_computers = true;
                    }
                    self.presence(w, computers);
                }
                Update::Data(ServerMsg::ComputerSessions {
                    computer_id,
                    sessions,
                }) => {
                    if self
                        .archive_pending
                        .as_ref()
                        .is_some_and(|p| p.computer_id == Some(computer_id))
                    {
                        self.archive_pending = None;
                    }
                    self.computer_listed(computer_id, &sessions);
                    if self.computers.current == Some(computer_id)
                        && let Some(c) = &mut self.chat
                    {
                        if let Some(s) = sessions.iter().find(|s| s.session_id == c.info.session_id)
                        {
                            if c.info.account != s.account {
                                c.quota.clear();
                            }
                            c.info = s.clone();
                            w.set_chat_archived(c.info.archived);
                            changed = true;
                        } else if c.helper.is_none() {
                            c.info.running = false;
                            c.info.helper_running = 0;
                            c.info.helper_active = 0;
                            changed = true;
                        }
                    }
                    self.computers.sessions.insert(computer_id, sessions);
                    self.subscribe_expanded_computers(w);
                    self.render(w);
                    if self.computers.current == Some(computer_id) {
                        self.settings_pending = None;
                        self.show_config(w);
                    }
                    self.push_computer_sessions(w, computer_id);
                }
                Update::Data(
                    msg @ (ServerMsg::ComputerHistory { .. }
                    | ServerMsg::ComputerEvent { .. }
                    | ServerMsg::ComputerDone { .. }),
                ) => {
                    // Även den öppna hjälpagentens ledare skickar händelser.
                    if let ServerMsg::ComputerEvent { session_id, .. }
                    | ServerMsg::ComputerDone { session_id, .. } = &msg
                        && self
                            .chat
                            .as_ref()
                            .is_some_and(|c| c.info.session_id == *session_id)
                        && let Some(s) = &mut self.sending_state
                    {
                        s.acked = true;
                    }
                    self.computer_message(w, msg);
                }
                Update::Data(ServerMsg::Workflows {
                    computer_id,
                    workflows,
                }) => {
                    self.wf_on_list(w, computer_id, workflows);
                }
                Update::Data(ServerMsg::WorkflowText {
                    computer_id,
                    id,
                    content,
                }) => {
                    self.wf_on_text(w, computer_id, id, content);
                }
                Update::Data(ServerMsg::VmUpdate { status }) => {
                    w.set_vm_update_label(status.label().into());
                    w.set_vm_update_enabled(status.actionable());
                    w.set_vm_update_waiting(
                        status.state == sc_core::protocol::UpdateState::Waiting,
                    );
                    w.set_vm_update_button(status.button().into());
                    w.set_vm_automatic(status.automatic);
                    w.set_vm_update_supported(status.supported);
                }
                // Före de andra felen: listan över kända meddelanden kan matcha dem.
                Update::Data(ServerMsg::Error { ref message })
                    if self.rules_on_error(w, message) => {}
                Update::Data(ServerMsg::Error { message })
                    if message.contains("unknown variant `vm_update`") =>
                {
                    w.set_vm_update_label(sc_core::protocol::OLD_VM_UPDATE.into());
                    w.set_vm_update_supported(false);
                }
                Update::Data(ServerMsg::ModelCatalog { mut catalog }) => {
                    catalog.normalize_antigravity();
                    self.vm_models = catalog;
                    self.show_config(w);
                }
                Update::Data(ServerMsg::ProjectNotes {
                    roadmap,
                    fixes,
                    error,
                    ..
                }) => {
                    self.notes_busy = false;
                    self.notes_pending = None;
                    self.notes_roadmap = roadmap;
                    self.notes_fixes = fixes;
                    self.notes_status = error.unwrap_or_default();
                    self.show_notes(w);
                }
                Update::Data(ServerMsg::ProjectNotesSaved { error, .. }) => {
                    if let Some(err) = error {
                        self.notes_status = err;
                        self.show_notes(w);
                    }
                }
                Update::Data(ServerMsg::GitBranches {
                    is_repo,
                    current,
                    branches,
                    error,
                    ..
                }) => {
                    w.set_git_is_repo(is_repo);
                    w.set_git_branch(current.as_str().into());
                    let list: Vec<SharedString> =
                        branches.into_iter().map(SharedString::from).collect();
                    w.set_git_branches(ModelRc::new(VecModel::from(list)));
                    let was_switching = self.git_switching;
                    self.git_switching = false;
                    if let Some(err) = error {
                        self.show_toast(w, &err, "", true, Duration::from_secs(3), None);
                    } else if was_switching && !current.is_empty() {
                        self.show_toast(
                            w,
                            &format!("Switched to {current}"),
                            "",
                            false,
                            Duration::from_secs(2),
                            None,
                        );
                    }
                }
                Update::Data(ServerMsg::Error { message })
                    if message.contains("unknown variant `git_branches`")
                        || message.contains("unknown variant `git_switch_branch`")
                        || message.contains("unknown variant `computer_git_branches`")
                        || message.contains("unknown variant `computer_git_switch_branch`") =>
                {
                    self.git_switching = false;
                    w.set_git_is_repo(false);
                }
                Update::Data(ServerMsg::Error { message })
                    if message.contains("unknown variant `project_notes_read`")
                        || message.contains("unknown variant `project_notes_write`")
                        || message.contains("unknown variant `computer_notes_read`")
                        || message.contains("unknown variant `computer_notes_write`") =>
                {
                    self.notes_busy = false;
                    self.notes_pending = None;
                    self.notes_status =
                        "Update the VM daemon to view ROADMAP.md and FIXES.md.".into();
                    self.show_notes(w);
                }
                Update::Data(ServerMsg::SettingsSaved { session_id }) => {
                    if let Err(e) = self.settings_saved(session_id) {
                        w.set_problem(e.to_string().into());
                    }
                }
                Update::Data(ServerMsg::PushConfig { config, .. }) => self.push_config(w, config),
                Update::Data(ServerMsg::PushTested { error }) => self.push_tested(w, error),
                // En äldre daemon; inget fel att visa.
                Update::Data(ServerMsg::Error { message })
                    if message.contains("unknown variant `push_") =>
                {
                    self.push_unknown(w);
                }
                // Före övriga fel: daemonens svar räknar upp alla meddelanden.
                Update::Data(ServerMsg::Error { message })
                    if message.contains("unknown variant `set_settings`") =>
                {
                    self.lacks_settings = true;
                    // Utan körning går bytet med nästa meddelande ändå.
                    let id = self.chat.as_ref().map(|c| c.info.session_id);
                    if w.get_running() && id.is_some_and(|id| self.unsaved_settings(id)) {
                        w.set_problem(compose::NO_SETTINGS.into());
                    }
                }
                Update::Data(ServerMsg::Error { message })
                    if message.contains("unknown variant `computer_settings`")
                        || message.contains("unknown variant `start_plan`")
                        || message.contains("unknown variant `set_mode`") =>
                {
                    self.settings_pending = None;
                    self.send(ClientMsg::Sessions);
                    self.sending_state = None;
                    w.set_sending(false);
                    w.set_running(false);
                    if message.contains("unknown variant `start_plan`")
                        && let Err(e) = self.restore_plan(w)
                    {
                        eprintln!("Cannot restore the draft: {e}");
                    }
                    w.set_problem("Update the VM's agent service to use these settings".into());
                }
                // Först: felet för ett okänt meddelande räknar upp alla andra.
                Update::Data(ServerMsg::Error { ref message })
                    if self.delete_failed(w, message) => {}
                Update::Data(ServerMsg::Error { message })
                    if message.contains("list_computers") || message.contains("model_catalog") =>
                {
                    if message.contains("list_computers") {
                        if let Some(r) = &mut self.refresh_state {
                            r.got_computers = true;
                        }
                        self.push_computers(w, &[]);
                    }
                }
                Update::Data(ServerMsg::Error { message })
                    if message.contains("archive")
                        || message.contains("computer_archive")
                        || (self.archive_pending.is_some()
                            && (message.contains("unknown variant")
                                || message.contains("Unknown local chat")
                                || message.contains("synced from another computer"))) =>
                {
                    self.revert_pending_archive(w, &message);
                }
                Update::Data(ServerMsg::Error { message })
                    if self.computers.current.is_some() && message == "Computer offline" =>
                {
                    if self.notes_busy {
                        self.notes_busy = false;
                        self.notes_pending = None;
                        self.notes_status = "Computer offline.".into();
                        self.show_notes(w);
                    }
                    w.set_readonly("Computer offline – reconnects automatically".into());
                    w.set_running(false);
                    clear_waiting(w);
                }
                Update::Data(ServerMsg::Sessions {
                    sessions, deleted, ..
                }) => {
                    if let Some(r) = &mut self.refresh_state {
                        r.got_sessions = true;
                    }
                    self.sessions_deleted(w, &deleted);
                    if self
                        .archive_pending
                        .as_ref()
                        .is_some_and(|p| p.computer_id.is_none())
                    {
                        self.archive_pending = None;
                    }
                    if self.computers.current.is_none()
                        && let Some(c) = &mut self.chat
                    {
                        if let Some(s) = sessions.iter().find(|s| s.session_id == c.info.session_id)
                        {
                            // The other account's quota no longer applies.
                            if c.info.account != s.account {
                                c.quota.clear();
                                c.set_quota(self.quotas.get(&(s.provider, s.account.clone())));
                            }
                            c.info = s.clone();
                            if let Some(pending) = self.settings.pending.get(&s.session_id) {
                                pending.apply(&mut c.info);
                            }
                            w.set_chat_archived(c.info.archived);
                        } else if c.helper.is_none() {
                            c.info.running = false;
                            c.info.helper_running = 0;
                            c.info.helper_active = 0;
                        }
                        changed = true;
                    }
                    for s in &sessions {
                        let wf_id = self.settings.workflow_for(s.session_id);
                        let wf_text = self.settings.workflow_text(wf_id.as_deref());
                        if let Some(side) = self.settings.sides.get_mut(&s.session_id)
                            && let Some(msg) = side.next(s, wf_id, wf_text)
                        {
                            self.send(msg);
                            if let Some(c) = &mut self.chat
                                && c.info.session_id == s.session_id
                            {
                                c.info.running = true;
                            }
                        }
                    }
                    self.daemon = sessions;
                    self.subscribe_expanded_daemon(w);
                    self.render(w);
                    if self.computers.current.is_none() && self.chat.is_some() {
                        self.show_config(w);
                    }
                    self.push_listed(w);
                }
                Update::Data(ServerMsg::Running { sessions }) => {
                    for (id, side) in &mut self.settings.sides {
                        if side.working && !sessions.contains(&sc_core::side::side_id(*id)) {
                            side.working = false;
                            if self.chat.as_ref().is_some_and(|c| c.info.session_id == *id) {
                                w.set_side_working(false);
                            }
                        }
                    }
                }
                Update::Data(ServerMsg::Dir {
                    path,
                    parent,
                    entries,
                    error,
                }) => {
                    if self.browsing.take().is_some() {
                        w.set_loading(false);
                        if let Some(error) = error {
                            w.set_folder_error(error.into());
                        } else {
                            self.dir_path = path.clone();
                            self.dir_entries = entries;
                            w.set_creating_folder(false);
                            w.set_new_folder_name("".into());
                            folders::show(w, &path, parent, &self.dir_entries, w.get_show_hidden());
                        }
                    }
                }
                Update::Data(ServerMsg::Usage {
                    providers,
                    mut pending,
                }) => {
                    if pending.is_empty() {
                        self.usage_pending = None;
                    }
                    // Ett sent delsvar får inte visa "Checking…" när vi har slutat vänta.
                    if self.usage_pending.is_none() {
                        pending.clear();
                    }
                    w.set_usage_busy(!pending.is_empty());
                    w.set_usage_status("".into());
                    for p in &providers {
                        #[cfg(debug_assertions)]
                        if pending.is_empty() {
                            println!(
                                "e2e: usage {} windows {} input {}",
                                p.provider.id(),
                                p.windows.len(),
                                p.tokens_7d.input
                            );
                        }
                        let key = (p.provider, p.account.clone());
                        self.quotas.insert(key, usage::short(&p.windows));
                    }
                    usage::show(w, &providers, &pending);
                    if self.computers.current.is_none()
                        && let Some(c) = &mut self.chat
                    {
                        c.set_quota(self.quotas.get(&(c.info.provider, c.info.account.clone())));
                        changed = true;
                    }
                }
                Update::Data(ServerMsg::Error { message })
                    if self.usage_pending.is_some() && message.contains("usage") =>
                {
                    self.usage_pending = None;
                    usage::stop(w);
                    w.set_usage_status(
                        if message.contains("unknown") || message.contains("invalid message") {
                            usage::UPDATE.into()
                        } else {
                            message.into()
                        },
                    );
                }
                Update::Data(ServerMsg::Error { .. }) if self.browsing.is_some() => {
                    self.fallback(w)
                }
                Update::Data(ServerMsg::Error { ref message })
                    if self.helper_refused(w, message) => {}
                Update::Data(ServerMsg::Error { message })
                    if self.computers.current.is_some()
                        && matches!(message.as_str(), "Unknown local chat" | "Chat changed") =>
                {
                    w.set_readonly(message.into());
                    w.set_running(false);
                    clear_waiting(w);
                }
                Update::Data(ServerMsg::Error { message }) => {
                    if self.wf_on_error(w, &message) {
                        continue;
                    }
                    w.set_starting(false);
                    self.creating = None;
                    if self.sending_state.take().is_some() {
                        self.question_send_failed();
                    }
                    w.set_sending(false);
                    // Datorn sa kanske nej till ett byte: hämta vad chatten har.
                    if let Some(computer_id) = self.settings_pending.take() {
                        self.send(ClientMsg::ComputerSessionsRequest { computer_id });
                    }
                    if self.notes_busy {
                        self.notes_busy = false;
                        self.notes_pending = None;
                        self.notes_status = message.clone();
                        self.show_notes(w);
                    }
                    w.set_problem(message.into());
                }
                Update::Data(msg) => {
                    if let Some(c) = &self.chat
                        && matches!(
                            &msg,
                            ServerMsg::Event { session_id, .. } | ServerMsg::Done { session_id, .. }
                            if *session_id == c.info.session_id
                        )
                        && let Some(s) = &mut self.sending_state
                    {
                        s.acked = true;
                    }
                    if let Err(e) = self.event(w, msg) {
                        w.set_problem(e.to_string().into());
                    }
                    changed = true;
                }
            }
        }
        if redraw {
            self.render(w);
        }
        if changed && let Some(c) = &mut self.chat {
            show_chat(w, c);
            self.show_config(w);
        }
        self.show_questions(w);
    }
}

#[cfg(target_os = "android")]
static RESUMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    use slint::android::android_activity::{MainEvent, PollEvent};
    let dir = app
        .internal_data_path()
        .expect("Private storage unavailable");
    camera::init(app.clone());
    push::init(app.clone());
    media::init(app.clone());
    slint::android::init_with_event_listener(app, |event| {
        if matches!(event, PollEvent::Main(MainEvent::Resume { .. })) {
            RESUMED.store(true, std::sync::atomic::Ordering::Relaxed);
            camera::active(true);
        } else if matches!(event, PollEvent::Main(MainEvent::Pause { .. })) {
            camera::active(false);
        }
    })
    .unwrap();
    run(dir).unwrap();
}

/// Nyckeln, token och chattarna får inte följa med i Androids säkerhetskopia.
/// `no_backup` bredvid `files` är Androids egen mapp för det (`getNoBackupFilesDir`).
fn private_dir(files: &Path) -> Result<PathBuf> {
    if !cfg!(target_os = "android") {
        return Ok(files.into());
    }
    let private = files
        .parent()
        .context("Private storage unavailable")?
        .join("no_backup");
    move_private(files, &private)?;
    Ok(private)
}

/// Flyttar filer från äldre versioner. `settings.json` sist, så att ett avbrott görs om.
fn move_private(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    let all: Vec<_> = fs::read_dir(from)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    // Kan finnas kvar efter en avbruten sparning.
    for name in &all {
        if name == "settings.tmp" || (name.starts_with("sync-") && name.ends_with(".partial")) {
            let _ = fs::remove_file(from.join(name));
        }
    }
    let mut names: Vec<_> = all
        .into_iter()
        .filter(|n| n == "settings.json" || (n.starts_with("sync-") && n.ends_with(".json")))
        .collect();
    names.sort_by_key(|n| n == "settings.json");
    for name in names {
        let (old, new) = (from.join(&name), to.join(&name));
        if new.exists() {
            fs::remove_file(old)?;
        } else {
            fs::rename(old, new)?;
        }
    }
    Ok(())
}

pub fn run(dir: PathBuf) -> Result<()> {
    use std::{cell::RefCell, rc::Rc};
    fs::create_dir_all(&dir)?;
    let private = private_dir(&dir)?;
    let path = private.join("settings.json");
    let mut settings: Settings = if path.exists() {
        serde_json::from_slice(&fs::read(&path)?)
            .ok()
            .context("Invalid settings")?
    } else {
        Settings::default()
    };
    if settings.migrate_leaders() {
        let _ = settings.save(&path);
    }
    let w = Phone::new()?;
    set_mono_font(&w);
    #[cfg(target_os = "android")]
    let _scanner = camera::bind(&w);
    w.set_version(env!("CARGO_PKG_VERSION").into());
    #[cfg(not(target_os = "android"))]
    w.window().set_size(slint::LogicalSize::new(412., 915.));
    let mut app = App::new(settings, path, tokio::runtime::Runtime::new()?);
    app.show_push(&w);
    w.set_voice_language(app.settings.voice_language.index());
    if let Some(p) = app.settings.pairing.clone() {
        app.connect(&w, p);
        w.set_page(1);
    }
    #[cfg(all(target_os = "android", debug_assertions))]
    let pairing_file = dir.join("e2e-pairing.txt");
    let state = Rc::new(RefCell::new(app));
    let access = {
        let weak = w.as_weak();
        move |f: &mut dyn FnMut(&mut App, &Phone) -> Result<()>| {
            if let Some(w) = weak.upgrade()
                && let Err(e) = f(&mut state.borrow_mut(), &w)
            {
                w.set_problem(e.to_string().into());
            }
        }
    };
    rules::bind(&w, access.clone());
    macro_rules! callback {
        ($name:ident, |$a:ident, $ui:ident $(, $arg:ident)*| $body:block) => {{
            let access = access.clone();
            w.$name(move |$($arg),*| access(&mut |$a, $ui| {
                $body
                Ok(())
            }));
        }};
    }
    callback!(on_vm_check, |a, _ui| {
        a.send(ClientMsg::vm_update(
            sc_core::protocol::UpdateAction::Status,
        ));
    });
    callback!(on_vm_install, |a, ui| {
        use sc_core::protocol::UpdateAction;
        a.send(ClientMsg::vm_update(if ui.get_vm_update_waiting() {
            UpdateAction::Cancel
        } else {
            UpdateAction::Install
        }));
    });
    callback!(on_vm_set_automatic, |a, _ui, on| {
        a.send(ClientMsg::vm_update(
            sc_core::protocol::UpdateAction::Automatic(on),
        ));
    });
    callback!(on_check_update, |a, ui| {
        a.updater.start(ui, false);
    });
    callback!(on_install, |a, ui| {
        a.updater.start(ui, true);
    });
    callback!(on_connect, |a, ui, code| {
        let p = Pairing::decode(&code)?;
        if a.settings.pairing.as_ref().is_some_and(|old| *old != p) {
            a.push_leave();
        }
        a.settings.cache_id = Uuid::new_v4();
        a.settings.pairing = Some(p.clone());
        a.settings.save(&a.path)?;
        a.connect(ui, p);
        ui.set_page(1);
    });
    #[cfg(all(target_os = "android", debug_assertions))]
    if w.get_page() == 0
        && let Ok(code) = fs::read_to_string(&pairing_file)
    {
        fs::remove_file(pairing_file)?;
        w.invoke_connect(code.into());
    }
    callback!(on_forget, |a, ui| {
        let cache = a.cache_path();
        a.push_leave();
        a.settings.forget_vm();
        a.tasks.clear();
        a.list_helpers.clear();
        a.daemon_task_subs.clear();
        a.computer_task_subs.clear();
        a.settings.save(&a.path)?;
        a.link = None;
        a.cache = Default::default();
        a.daemon.clear();
        ui.set_sync_issue("".into());
        for path in [cache.with_extension("partial"), cache] {
            if path.exists() {
                fs::remove_file(path)?;
            }
        }
        a.computers = Default::default();
        a.refresh_state = None;
        a.sending_state = None;
        a.archive_pending = None;
        a.delete_pending.clear();
        a.resend.clear();
        a.questions.clear();
        a.wf = Default::default();
        a.drafting = false;
        a.creating = None;
        a.delete_asked = None;
        ui.set_draft_open(false);
        ui.set_cfg_open(false);
        ui.set_confirm_delete(false);
        a.clear_toast(ui);
        ui.set_refresh_state(0);
        ui.set_sending(false);
        ui.set_sheet_open(false);
        ui.set_show_archived(false);
        a.sessions = show_sessions(
            ui,
            vec![],
            &a.daemon,
            &a.computers,
            &a.tasks,
            &a.cache,
            &a.list_helpers,
        );
        ui.set_online(false);
        ui.set_problem("".into());
        ui.set_vm("".into());
        ui.set_page(0);
    });
    callback!(on_push_toggle, |a, ui, on| {
        a.push_toggle(ui, on)?;
    });
    callback!(on_push_kind, |a, ui, kind, on| {
        a.push_kind(ui, kind, on)?;
    });
    callback!(on_push_test, |a, ui| {
        a.push_test(ui);
    });
    callback!(on_toggle_chat_helpers, |a, ui, id| {
        if let Ok(id) = Uuid::parse_str(&id) {
            a.toggle_chat_helpers(ui, id);
        }
    });
    callback!(on_toggle_helper_group, |a, ui, chat_id, group_id| {
        if let (Ok(chat_id), Some(group)) = (
            Uuid::parse_str(&chat_id),
            helpers::Group::from_id(&group_id),
        ) {
            a.list_helpers.toggle_group(chat_id, group);
            a.render(ui);
        }
    });
    callback!(on_open_helper, |a, ui, id| {
        a.open_helper(ui, &id);
    });
    callback!(on_usage, |a, ui| {
        ui.set_page(7);
        a.request_usage(ui, false);
    });
    callback!(on_refresh_usage, |a, ui| {
        a.request_usage(ui, true);
    });
    callback!(on_open_workflows, |a, ui| {
        let return_page = ui.get_page();
        a.wf_open_page(ui, return_page);
    });
    callback!(on_wf_select_source, |a, ui, source_id| {
        a.wf_select_source(ui, &source_id);
    });
    callback!(on_wf_refresh, |a, ui| {
        a.wf_request_list(ui, a.wf.source, true);
    });
    callback!(on_wf_open, |a, ui, id| {
        a.wf_open_item(ui, &id);
    });
    callback!(on_wf_new, |a, ui| {
        a.wf_start_new(ui);
    });
    callback!(on_wf_edit, |a, ui| {
        a.wf_start_edit(ui);
    });
    callback!(on_wf_cancel_edit, |a, ui| {
        a.wf_cancel_edit(ui);
    });
    callback!(on_wf_save, |a, ui| {
        a.wf_save(ui);
    });
    callback!(on_wf_delete_confirm, |a, ui| {
        a.wf_delete_confirm(ui);
    });
    callback!(on_wf_draft_changed, |a, ui, _text| {
        a.wf_sync_size(ui);
    });
    callback!(on_wf_ai_generate, |a, ui| {
        a.wf_ai_generate(ui);
    });
    callback!(on_wf_ai_stop, |a, ui| {
        a.wf_ai_stop(ui);
    });
    callback!(on_refresh, |a, ui| {
        a.start_refresh(ui);
    });
    callback!(on_toggle_archived, |_a, ui| {
        ui.set_show_archived(!ui.get_show_archived());
    });
    callback!(on_archive_chat, |a, ui, id, archived| {
        if let Ok(id) = Uuid::parse_str(&id) {
            a.archive_chat(ui, id, archived, false, true);
        }
    });
    callback!(on_archive_current, |a, ui| {
        if let Some(c) = &a.chat {
            let id = c.info.session_id;
            let next = !c.info.archived;
            a.archive_chat(ui, id, next, true, true);
        }
    });
    callback!(on_toast_act, |a, ui| {
        if let Some(undo) = a.toast.as_mut().and_then(|t| t.undo.take()) {
            a.clear_toast(ui);
            a.archive_chat(ui, undo.session_id, undo.archived, false, false);
        }
    });
    callback!(on_toast_dismiss, |a, ui| {
        a.clear_toast(ui);
    });
    callback!(on_open_chat, |a, ui, id| {
        if let Ok(id) = Uuid::parse_str(&id) {
            a.open_chat(ui, id);
        }
    });
    callback!(on_browse, |a, ui, path| {
        if path.is_empty() {
            a.dir_path.clear();
            a.dir_entries.clear();
            ui.set_manual(false);
            ui.set_creating_folder(false);
            ui.set_new_folder_name("".into());
            ui.set_directory("".into());
            ui.set_crumbs(Default::default());
            ui.set_entries(Default::default());
            ui.set_parent_path("".into());
            ui.set_page(5);
        }
        a.browse(
            ui,
            ClientMsg::ListDir {
                path: (!path.is_empty()).then(|| path.to_string()),
            },
        );
    });
    callback!(on_new_chat, |a, ui| {
        a.new_chat(ui)?;
    });
    callback!(on_change_place, |a, ui| {
        a.keep_draft(ui);
        if a.computers.hosts.is_empty() {
            a.choose_host(ui, "")?;
        } else {
            ui.set_page(8);
        }
    });
    callback!(on_choose_host, |a, ui, id| {
        a.choose_host(ui, &id)?;
    });
    callback!(on_filter_projects, |a, ui, q| {
        new_chat::projects(ui, &a.computers.hosts, &q)?;
    });
    callback!(on_choose_project, |a, ui, id| {
        a.choose_project(ui, &id)?;
    });
    callback!(on_select_folder, |a, ui, path| {
        let path = path.trim();
        if !path.is_empty() {
            a.browsing = None;
            let place = compose::Place {
                path: path.into(),
                name: basename(path).into(),
                ..Default::default()
            };
            a.place_chosen(ui, place)?;
        }
    });
    callback!(on_open_config, |a, ui| {
        a.show_config(ui);
        ui.set_cfg_open(true);
    });
    callback!(on_pick, |a, ui, field, index| {
        a.pick(ui, &field, index)?;
    });
    callback!(on_set_continue, |a, ui, on| {
        a.set_continue(ui, on)?;
    });
    callback!(on_custom_model, |a, ui| {
        a.custom_done(ui)?;
    });
    callback!(on_set_full, |a, ui, on| {
        a.change(ui, compose::Change::Full(on))?;
    });
    callback!(on_carry_out_plan, |a, ui| {
        a.carry_out_plan(ui)?;
    });
    callback!(on_request_delete, |a, ui, id| {
        a.request_delete(ui, Uuid::parse_str(&id)?);
    });
    callback!(on_delete_confirmed, |a, ui| {
        a.confirm_delete(ui);
    });
    callback!(on_delete_cancelled, |a, ui| {
        a.delete_asked = None;
        ui.set_confirm_delete(false);
    });
    callback!(on_toggle_hidden, |a, ui| {
        let next = !ui.get_show_hidden();
        ui.set_show_hidden(next);
        if !a.dir_path.is_empty() {
            folders::apply_filter(ui, &a.dir_path, &a.dir_entries, next);
        }
    });
    callback!(on_make_folder, |a, ui, name| {
        match folders::child(&ui.get_directory(), &name) {
            Ok(path) => a.browse(ui, ClientMsg::MakeDir { path }),
            Err(e) => ui.set_folder_error(e.to_string().into()),
        }
    });
    callback!(on_open_notes_tab, |a, ui, tab| {
        a.notes_tab = if tab == 1 { 1 } else { 0 };
        ui.set_notes_open(true);
        a.refresh_notes(ui);
    });
    callback!(on_select_notes_tab, |a, ui, tab| {
        a.notes_tab = if tab == 1 { 1 } else { 0 };
        a.show_notes(ui);
    });
    callback!(on_toggle_notes_show_all, |a, ui, all| {
        a.notes_show_all = all;
        a.show_notes(ui);
    });
    callback!(on_toggle_note_item, |a, ui, line| {
        a.toggle_note_item(ui, line);
    });
    callback!(on_refresh_notes, |a, ui| {
        a.refresh_notes(ui);
    });
    callback!(on_open_branch_sheet, |a, ui| {
        ui.set_branch_sheet_open(true);
        a.refresh_git_branches(ui);
    });
    callback!(on_switch_git_branch, |a, ui, branch| {
        let Some(c) = &a.chat else {
            return Ok(());
        };
        let b = branch.trim().to_string();
        if b.is_empty() || b == ui.get_git_branch().as_str() {
            return Ok(());
        }
        a.git_switching = true;
        let msg = if let Some(computer_id) = a.computers.current {
            ClientMsg::ComputerGitSwitchBranch {
                computer_id,
                session_id: c.info.session_id,
                branch: b,
            }
        } else {
            ClientMsg::GitSwitchBranch {
                workdir: c.info.workdir.clone(),
                branch: b,
            }
        };
        a.send(msg);
    });
    callback!(on_copy_text, |a, ui, text| {
        if media::copy_text(&text) {
            a.show_toast(ui, "Copied", "", false, Duration::from_secs(2), None);
        } else {
            a.show_toast(ui, "Could not copy", "", true, Duration::from_secs(2), None);
        }
    });
    callback!(on_pick_image, |_a, ui| {
        if let Err(e) = media::start_image_pick() {
            ui.set_problem(e.into());
        }
    });
    callback!(on_remove_image, |a, ui, idx| {
        let i = idx.max(0) as usize;
        if i < a.pending_images.len() {
            a.pending_images.remove(i);
            if i < a.pending_thumbs.len() {
                a.pending_thumbs.remove(i);
            }
            a.sync_pending_images(ui);
        }
    });
    callback!(on_start_voice, |a, ui| {
        if media::is_voice_active() || ui.get_voice_recording() {
            media::stop_voice();
            ui.set_voice_recording(false);
            return Ok(());
        }
        a.voice_prefix = Some(ui.get_draft().to_string());
        a.voice_committed.clear();
        if let Err(e) = media::start_voice(a.settings.voice_language) {
            a.voice_prefix = None;
            a.voice_committed.clear();
            ui.set_problem(e.into());
        } else {
            ui.set_voice_recording(true);
        }
    });
    callback!(on_pick_voice_language, |a, ui, index| {
        a.settings.voice_language = media::VoiceLanguage::from_index(index);
        ui.set_voice_language(a.settings.voice_language.index());
        a.settings.save(&a.path)?;
    });
    callback!(on_new_standalone_vm_chat, |a, ui| {
        let place = compose::Place {
            computer: None,
            project: None,
            path: "standalone".into(),
            name: "General".into(),
        };
        a.place_chosen(ui, place)?;
    });
    callback!(on_side_note, |a, ui| {
        let note = ui.get_note();
        if a.computers.current.is_none()
            && ui.get_online()
            && !note.trim().is_empty()
            && let Some(c) = &a.chat
        {
            let side = a.settings.sides.entry(c.info.session_id).or_default();
            if !side.working {
                let msg = side.start(c, &note);
                a.settings.save(&a.path)?;
                a.send(msg);
                ui.set_side_working(true);
                ui.set_note("".into());
                ui.set_show_note(false);
            }
        }
    });
    callback!(on_answer_approval, |a, ui, key, allow, always| {
        if ui.get_online()
            && ui.get_readonly().is_empty()
            && let Some(c) = &a.chat
        {
            let session_id = c.info.session_id;
            let Some(mut answer) = a.computers.approval_answer(key.to_string(), allow, always)
            else {
                return Ok(());
            };
            // "Keep planning": det skrivna följer med. Datorer tar inte emot text här.
            let typed = ui.get_draft().trim().to_string();
            if !allow
                && a.computers.current.is_none()
                && !typed.is_empty()
                && c.approvals
                    .card()
                    .is_some_and(|r| r.id == key.as_str() && r.is_plan())
            {
                answer.message = Some(typed);
                ui.set_draft("".into());
            }
            a.send(if let Some(computer_id) = a.computers.current {
                ClientMsg::ComputerApprovalAnswer {
                    computer_id,
                    session_id,
                    answer,
                }
            } else {
                ClientMsg::ApprovalAnswer { session_id, answer }
            });
        }
    });
    callback!(on_queue_action, |a, ui, key, now| {
        if ui.get_online()
            && ui.get_readonly().is_empty()
            && let Some(c) = &a.chat
        {
            let id = Uuid::parse_str(&key)?;
            let session_id = c.info.session_id;
            if !now && !a.recall_queued(ui, id)? {
                return Ok(());
            }
            a.send(match (a.computers.current, now) {
                (None, true) => ClientMsg::QueueSendNow { session_id, id },
                (None, false) => ClientMsg::QueueRemove { session_id, id },
                (Some(computer_id), true) => ClientMsg::ComputerQueueSendNow {
                    computer_id,
                    session_id,
                    id,
                },
                (Some(computer_id), false) => ClientMsg::ComputerQueueRemove {
                    computer_id,
                    session_id,
                    id,
                },
            });
        }
    });
    callback!(on_toggle_tool_run, |a, ui, start| {
        if let Some(c) = a.chat.as_mut().or(a.readonly_chat.as_mut()) {
            toggle_tool_run(ui, c, start.max(0) as usize);
        }
    });
    callback!(on_show_earlier, |a, ui| {
        if let Some(c) = a.chat.as_mut().or(a.readonly_chat.as_mut()) {
            show_earlier(ui, c);
        }
    });
    callback!(on_send, |a, ui| {
        let prompt = ui.get_draft();
        let has_images = !a.pending_images.is_empty();
        if a.drafting {
            a.send_draft(ui)?;
        } else if (!prompt.trim().is_empty() || has_images)
            && ui.get_online()
            && a.sending_state.is_none()
        {
            a.send_text(ui, prompt.to_string())?;
            if a.sending_state.is_some() {
                ui.set_draft("".into());
            }
        }
    });
    callback!(on_question_pick, |a, ui, option| {
        a.question_pick(ui, option.max(0) as usize)?;
    });
    callback!(on_question_next, |a, ui| {
        a.question_next(ui)?;
    });
    callback!(on_question_back, |a, ui| {
        a.question_back(ui);
    });
    callback!(on_question_recommended, |a, ui| {
        a.question_recommended(ui)?;
    });
    callback!(on_question_own_edited, |a, _ui, text| {
        a.question_own(&text);
    });
    callback!(on_continue_chat, |a, ui| {
        a.continue_chat(ui)?;
    });
    callback!(on_stop, |a, ui| {
        a.stop_chat(ui);
    });
    callback!(on_back, |a, ui| {
        if ui.get_starting() {
            return Ok(());
        }
        if ui.get_page() == 10 {
            a.wf_back(ui);
        } else if ui.get_page() == rules::PAGE {
            a.rules_back(ui);
        } else if a.drafting && ui.get_page() == 8 {
            ui.set_problem("".into());
            ui.set_page(3);
        } else if matches!(ui.get_page(), 2 | 9) {
            ui.set_problem("".into());
            a.browsing = None;
            // Utan datorer finns ingen platssida att gå tillbaka till.
            if !a.computers.hosts.is_empty() {
                ui.set_page(8);
            } else if a.drafting {
                ui.set_page(3);
            } else {
                a.list(ui)
            }
        } else if ui.get_page() == 5 {
            a.browsing = None;
            ui.set_page(2);
        } else if a.leave_helper(ui) {
        } else if ui.get_page() > 1 {
            a.list(ui)
        } else {
            slint::quit_event_loop()?
        }
    });
    let mut last_list_refresh = std::time::Instant::now();
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(50),
        move || {
            access(&mut |a, w| {
                #[cfg(target_os = "android")]
                if RESUMED.swap(false, std::sync::atomic::Ordering::Relaxed)
                    && let Some(p) = a.settings.pairing.clone()
                {
                    a.push_resumed();
                    a.connect(w, p)
                }
                a.poll(w);
                if w.get_page() == 1
                    && w.get_online()
                    && last_list_refresh.elapsed() >= Duration::from_secs(5)
                {
                    last_list_refresh = std::time::Instant::now();
                    a.send(ClientMsg::Sessions);
                }
                Ok(())
            })
        },
    );
    w.run()?;
    Ok(())
}

#[cfg(not(target_os = "android"))]
mod screenshot;
#[cfg(not(target_os = "android"))]
pub use screenshot::screenshots;

#[cfg(test)]
mod private_files {
    use super::*;

    #[test]
    fn older_files_leave_the_backed_up_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let (files, private) = (tmp.path().join("files"), tmp.path().join("no_backup"));
        fs::create_dir(&files).unwrap();
        move_private(&files, &private).unwrap();
        for name in [
            "settings.json",
            "settings.tmp",
            "sync-1.json",
            "sync-2.partial",
            "e2e-pairing.txt",
        ] {
            fs::write(files.join(name), "old").unwrap();
        }
        fs::write(private.join("sync-1.json"), "new").unwrap();
        move_private(&files, &private).unwrap();
        let read = |name| fs::read_to_string(private.join(name)).unwrap();
        assert_eq!([read("settings.json"), read("sync-1.json")], ["old", "new"]);
        let left: Vec<_> = fs::read_dir(&files)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["e2e-pairing.txt"]);
    }
}

#[cfg(test)]
mod archive_list_tests {
    use super::*;

    #[test]
    fn partitions_active_and_archived_chats_and_checks_permissions() {
        let computer_id = Uuid::new_v4();
        let offline_id = Uuid::new_v4();
        let mut vm_active = session("/repo/a", 0, "", false);
        vm_active.title = "VM active".into();
        vm_active.updated_at = 300;
        let mut vm_archived = session("/repo/a", 1, "", false);
        vm_archived.title = "VM archived".into();
        vm_archived.archived = true;
        vm_archived.updated_at = 100;
        let mut pc_active = session("/pc/proj", 0, "", false);
        pc_active.title = "PC active".into();
        pc_active.updated_at = 250;
        let mut pc_archived = session("/pc/proj", 2, "", false);
        pc_archived.title = "PC archived".into();
        pc_archived.archived = true;
        pc_archived.updated_at = 400;
        let mut offline_chat = session("/off/proj", 0, "", false);
        offline_chat.title = "Offline chat".into();
        offline_chat.updated_at = 50;

        let daemon = vec![vm_active.clone(), vm_archived.clone()];
        let computers = Computers {
            hosts: vec![
                sc_core::protocol::ComputerInfo {
                    computer_id,
                    name: "Studio".into(),
                    capabilities: Default::default(),
                    online: true,
                    last_seen: 0,
                },
                sc_core::protocol::ComputerInfo {
                    computer_id: offline_id,
                    name: "Laptop".into(),
                    capabilities: Default::default(),
                    online: false,
                    last_seen: 0,
                },
            ],
            sessions: HashMap::from([
                (computer_id, vec![pc_active.clone(), pc_archived.clone()]),
                (offline_id, vec![offline_chat.clone()]),
            ]),
            current: None,
        };
        let all = vec![
            vm_active.clone(),
            vm_archived.clone(),
            pc_active.clone(),
            pc_archived.clone(),
            offline_chat.clone(),
        ];
        let (active, archived) = partition_sessions(all, &computers);
        assert_eq!(active.len(), 3);
        assert!(active.iter().all(|s| !s.archived));
        assert_eq!(archived.len(), 2);
        // Archived chats are ordered newest first.
        assert_eq!(archived[0].session_id, pc_archived.session_id);
        assert_eq!(archived[1].session_id, vm_archived.session_id);

        // VM chats and online computer chats can be archived; offline/read-only chats cannot.
        assert!(can_archive(vm_active.session_id, &daemon, &computers));
        assert!(can_archive(vm_archived.session_id, &daemon, &computers));
        assert!(can_archive(pc_active.session_id, &daemon, &computers));
        assert!(can_archive(pc_archived.session_id, &daemon, &computers));
        assert!(!can_archive(offline_chat.session_id, &daemon, &computers));
        assert!(!can_archive(Uuid::new_v4(), &daemon, &computers));
    }

    #[test]
    fn settings_migrate_leaders_to_workflows_and_fallback_leader_text() {
        let on_id = Uuid::new_v4();
        let off_id = Uuid::new_v4();
        let unknown_id = Uuid::new_v4();
        let raw = serde_json::json!({
            "pairing": null,
            "leaders": {
                on_id.to_string(): true,
                off_id.to_string(): false,
            }
        });
        let mut settings: Settings = serde_json::from_value(raw).unwrap();
        assert!(settings.session_workflows.is_empty());
        assert!(settings.migrate_leaders());
        assert_eq!(settings.workflow_for(on_id).as_deref(), Some("leader"));
        assert_eq!(settings.workflow_for(off_id), None);
        assert_eq!(settings.workflow_for(unknown_id).as_deref(), Some("leader"));
        // Second migration is a no-op.
        assert!(!settings.migrate_leaders());

        // Fallback to built-in LEADER text when VM hasn't sent workflow text yet.
        assert_eq!(
            settings.workflow_text(Some("leader")).as_deref(),
            Some(sc_core::workflow_text::LEADER)
        );
        assert_eq!(settings.workflow_text(None), None);

        // Cached VM text overrides fallback.
        settings
            .vm_workflow_texts
            .insert("leader".into(), "# Custom Leader\nPlan carefully.".into());
        assert_eq!(
            settings.workflow_text(Some("leader")).as_deref(),
            Some("# Custom Leader\nPlan carefully.")
        );
    }

    #[test]
    fn creator_label_and_row_detail_for_existing_and_deleted_creator() {
        let _ = slint::platform::set_platform(Box::new(crate::screenshot::Headless));
        let w = Phone::new().unwrap();
        w.set_online(true);
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut a = App::new(
            Settings::default(),
            dir.path().join("settings.json"),
            runtime,
        );

        let mut creator = session("/repo/a", 0, "", false);
        creator.title = "Lead chat".into();
        let mut child = session("/repo/b", 0, "", false);
        child.title = "Follow-up".into();
        child.created_by = Some(creator.session_id);

        a.daemon = vec![creator.clone(), child.clone()];
        a.render(&w);

        // Row detail for agent-created chat includes " · Created by an agent".
        let rows = w.get_rows();
        let child_row = (0..rows.row_count())
            .map(|i| rows.row_data(i).unwrap())
            .find(|r| r.id == child.session_id.to_string())
            .expect("child row");
        assert!(
            child_row.detail.contains(" · Created by an agent"),
            "{}",
            child_row.detail
        );
        let creator_row = (0..rows.row_count())
            .map(|i| rows.row_data(i).unwrap())
            .find(|r| r.id == creator.session_id.to_string())
            .expect("creator row");
        assert!(!creator_row.detail.contains("Created by an agent"));

        // Opening the created chat shows "Created by Lead chat" and clickable creator_id.
        a.open_chat(&w, child.session_id);
        assert_eq!(w.get_creator_label(), "Created by Lead chat");
        assert_eq!(w.get_creator_id(), creator.session_id.to_string());

        // Deleting the creator updates the open chat to "Created by another chat", non-clickable.
        a.daemon = vec![child.clone()];
        a.render(&w);
        assert_eq!(w.get_creator_label(), "Created by another chat");
        assert_eq!(w.get_creator_id(), "");
    }
}

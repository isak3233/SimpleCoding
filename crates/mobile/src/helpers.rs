use super::*;
use chat::HelperChat;
use sc_core::{RunMode, RunStatus, Task};
use std::collections::HashSet;

/// Visas i stället för textfältet tills VM:en har svarat.
pub(super) const LOADING: &str = "Loading…";

/// Härledd status för en chatt i listan och i chattvyn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChatState {
    NeedsApproval,
    Running,
    Waiting(u32),
    Idle,
}

/// Prioritetsordning: godkännande, kör, väntar på hjälpagenter, annars vilande.
pub(super) fn chat_state(needs_approval: bool, running: bool, helper_running: u32) -> ChatState {
    if needs_approval {
        ChatState::NeedsApproval
    } else if running {
        ChatState::Running
    } else if helper_running > 0 {
        ChatState::Waiting(helper_running)
    } else {
        ChatState::Idle
    }
}

/// Etikett för en chatt som väntar på sina hjälpagenter.
pub(super) fn waiting_label(count: u32) -> String {
    if count == 1 {
        "Waiting for 1 helper".into()
    } else {
        format!("Waiting for {count} helpers")
    }
}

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
        (s.helper_total as usize, s.active_helpers() as usize)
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

/// En hjälpagent finns inte i någon chattlista, så telefonen bygger chatten ur uppgiften.
/// `leader`: chatten på VM:en som startade den.
fn helper_info(task: &Task, leader: Option<&SessionInfo>) -> SessionInfo {
    let model = task.model.as_deref().unwrap_or_default();
    let agent = task.provider.index() as i32;
    let mut s = session(&task.workdir, agent, model, false);
    s.session_id = task.id;
    s.title = task.short_prompt();
    if s.title.is_empty() {
        s.title = "Helper".into();
    }
    s.updated_at = task.updated_at / 1000;
    s.running = task.status == RunStatus::Running;
    // Det ledaren hade, hade också hjälpagenten.
    if let Some(leader) = leader {
        s.yolo = leader.yolo;
        if leader.mode == RunMode::Auto {
            s.mode = RunMode::Auto;
        }
    }
    s
}

/// Uppdrag, logg och resultat som rader, för en hjälpagent utan chat att skriva i.
fn fill(c: &mut Chat, task: &Task, leader: Option<&SessionInfo>) {
    let session_id = c.info.session_id;
    let mut seq = 0;
    let leader = leader.map(|l| (l.provider, l.title.as_str()));
    for event in sc_core::summary::replay(task, leader) {
        seq += 1;
        c.apply(ServerMsg::Event {
            session_id,
            seq,
            at: task.created_at / 1000,
            event,
        });
    }
    if task.status != RunStatus::Running {
        c.apply(ServerMsg::Done {
            session_id,
            seq: seq + 1,
            at: task.updated_at / 1000,
            status: task.status,
        });
    }
    // Loggens anrop är redan klara.
    c.items.iter_mut().for_each(|i| i.open = false);
    c.info.running = task.status == RunStatus::Running;
    #[cfg(debug_assertions)]
    println!(
        "e2e: helper rows {}",
        sc_core::summary::log_entries(&task.log).len()
    );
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

    /// Chatten på skärmen, skrivbar eller inte.
    pub(super) fn shown_chat(&self) -> Option<&Chat> {
        self.chat.as_ref().or(self.readonly_chat.as_ref())
    }

    /// Öppnar hjälpagentens chat, där det går att skriva som i andra.
    pub(super) fn open_helper(&mut self, w: &Phone, id: &str) {
        let Some(task) = self.task_by_id(id) else {
            return;
        };
        let from = self
            .shown_chat()
            .filter(|c| c.helper.is_none())
            .map(|c| c.info.session_id);
        if self.shown_chat().is_some() {
            self.list(w);
        }
        let parent = task.session_id;
        let vm = self.daemon.iter().find(|s| s.session_id == parent);
        let host = self.computers.owner(parent).filter(|_| vm.is_none());
        let host = host.cloned();
        let online = w.get_online();
        let on_vm = vm.is_some();
        let mut chat = Chat::new(helper_info(&task, vm), None, None);
        chat.helper = Some(HelperChat {
            parent,
            status: task.status,
            from,
        });
        match host {
            _ if online && on_vm => {
                self.open(w, chat);
                w.set_readonly(LOADING.into());
            }
            Some(host) if online && host.online => {
                self.open_computer(w, chat, host);
                // Uppgiftens status kommer med chatten som startade den.
                self.computer_task_subs.remove(&parent);
                self.subscribe_chat_tasks(w, parent);
            }
            host => {
                let note = match &host {
                    _ if !online => "Offline · read-only",
                    Some(_) => "Computer offline · read-only",
                    None => "Read-only",
                };
                if let Some(host) = host {
                    w.set_computer(host.name.into());
                }
                self.show_task_chat(w, chat, &task, note);
            }
        }
    }

    /// Hjälpagenten när den inte går att skriva till: offline, synkad eller en äldre värd.
    fn show_task_chat(&mut self, w: &Phone, mut c: Chat, task: &Task, note: &str) {
        self.chat = None;
        if let Some(computer_id) = self.computers.current.take() {
            self.send(ClientMsg::ComputerClose {
                computer_id,
                session_id: task.id,
            });
        }
        let leader = self.daemon.iter().find(|s| s.session_id == task.session_id);
        fill(&mut c, task, leader);
        self.sending_state = None;
        w.set_sending(false);
        w.set_readonly(note.into());
        w.set_cfg_line("".into());
        w.set_cfg_open(false);
        w.set_chat_can_archive(false);
        w.set_chat_can_delete(false);
        w.set_bubbles(ModelRc::new(VecModel::default()));
        show_queue(w, &[]);
        show_rights(w, &self.computers);
        show_chat(w, &mut c);
        self.readonly_chat = Some(c);
        w.invoke_stick_to_bottom();
        w.set_page(3);
    }

    /// VM:ens kö kom utan någon historia: den kan inte öppna hjälpagenten.
    pub(super) fn helper_unanswered(&mut self, w: &Phone, id: Uuid, old: bool) {
        let empty = |c: &Chat| c.info.session_id == id && c.helper.is_some() && c.seq == 0;
        if self.computers.current.is_none()
            && self.chat.as_ref().is_some_and(empty)
            && let Some(task) = self.task_by_id(&id.to_string())
            && let Some(c) = self.chat.take()
        {
            let note = if old {
                "Update the VM's agent service to write here"
            } else {
                "Read-only"
            };
            self.show_task_chat(w, c, &task, note);
        }
    }

    /// Datorn sa nej till att öppna hjälpagenten. `false` om felet gäller något annat.
    pub(super) fn helper_refused(&mut self, w: &Phone, message: &str) -> bool {
        let refused = matches!(message, "Unknown local chat" | "Chat changed")
            || message.contains("synced from another computer");
        let loading = |c: &Chat| c.helper.is_some() && c.items.is_empty();
        if !refused || self.computers.current.is_none() || !self.chat.as_ref().is_some_and(loading)
        {
            return false;
        }
        let Some(id) = self.chat.as_ref().map(|c| c.info.session_id) else {
            return false;
        };
        let Some(task) = self.task_by_id(&id.to_string()) else {
            return false;
        };
        let note = if message == "Unknown local chat" {
            "Update SimpleCoding on the computer to write here"
        } else {
            message
        };
        if let Some(c) = self.chat.take() {
            self.show_task_chat(w, c, &task, note);
        }
        true
    }

    /// Uppgiften har nytt innehåll: den öppna hjälpagentens chat följer med.
    pub(super) fn helper_changed(&mut self, w: &Phone) {
        let Some(id) = self
            .shown_chat()
            .filter(|c| c.helper.is_some())
            .map(|c| c.info.session_id)
        else {
            return;
        };
        let Some(task) = self.task_by_id(&id.to_string()) else {
            return;
        };
        if let Some(c) = &mut self.chat {
            if let Some(h) = &mut c.helper
                && h.status != task.status
            {
                h.status = task.status;
                c.info.running = task.status == RunStatus::Running;
                show_chat(w, c);
            }
        } else if let Some(c) = &mut self.readonly_chat {
            c.items.clear();
            c.seq = 0;
            c.dirty_from = 0;
            let leader = self.daemon.iter().find(|s| s.session_id == task.session_id);
            fill(c, &task, leader);
            show_chat(w, c);
        }
    }

    /// Tillbaka till chatten man kom från. `false`: till listan som vanligt.
    pub(super) fn leave_helper(&mut self, w: &Phone) -> bool {
        let from = self.shown_chat().and_then(|c| c.helper?.from);
        let Some(from) = from.filter(|_| w.get_page() == 3) else {
            return false;
        };
        self.list(w);
        self.open_chat(w, from);
        true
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
        #[cfg(debug_assertions)]
        if changed && let Some(updated) = tasks.iter().find(|t| t.id == id) {
            println!("e2e: helper card {}", updated.status.id());
        }
        if changed && self.shown_chat().is_some_and(|c| c.info.session_id == id) {
            self.helper_changed(w);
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
fn helper_rows_name_the_status_and_model() {
    let mut task = sample_task(RunStatus::Running, 1000, 3000);
    assert_eq!(row_detail(&task), "Running · GPT-5");
    task.status = RunStatus::Error;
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

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::{AgentEvent as E, protocol::ComputerInfo};
    use std::sync::mpsc::Sender;
    use tokio::sync::mpsc::UnboundedReceiver;

    struct Test {
        w: Phone,
        a: App,
        sent: UnboundedReceiver<ClientMsg>,
        updates: Sender<Update>,
        parent: SessionInfo,
        task: Task,
        _dir: tempfile::TempDir,
    }

    impl Test {
        /// En chat med en hjälpagent, ännu varken på VM:en eller en dator.
        fn new(status: RunStatus) -> Self {
            // Samma tråd kan göra flera.
            let _ = slint::platform::set_platform(Box::new(crate::screenshot::Headless));
            let w = Phone::new().unwrap();
            w.set_online(true);
            let dir = tempfile::tempdir().unwrap();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let (mut link, sent) = network::Link::test(&runtime);
            let (updates, inbox) = std::sync::mpsc::channel();
            link.updates = inbox;
            let path = dir.path().join("settings.json");
            let mut a = App::new(Settings::default(), path, runtime);
            a.link = Some(link);
            a.updater.postpone();
            let parent = session("/repo", 0, "", false);
            let mut task = sample_task(status, 1000, 2000);
            task.session_id = parent.session_id;
            task.log = "Text: Looking.\n".into();
            a.tasks.insert(parent.session_id, vec![task.clone()]);
            Self {
                w,
                a,
                sent,
                updates,
                parent,
                task,
                _dir: dir,
            }
        }

        fn on_vm(status: RunStatus) -> Self {
            let mut t = Self::new(status);
            t.a.daemon = vec![t.parent.clone()];
            t.a.render(&t.w);
            t
        }

        fn open(&mut self) {
            let id = self.task.id.to_string();
            self.a.open_helper(&self.w, &id);
        }

        fn get(&mut self, msg: ServerMsg) {
            self.updates.send(Update::Data(msg)).unwrap();
            self.a.poll(&self.w);
        }

        fn event(&mut self, seq: u64, event: E) {
            self.get(ServerMsg::Event {
                session_id: self.task.id,
                seq,
                at: 1,
                event,
            });
        }

        fn update_task(&mut self, status: RunStatus) {
            self.task.status = status;
            self.task.updated_at += 1;
            self.get(ServerMsg::Task {
                task: self.task.clone(),
            });
        }

        fn sent(&mut self) -> Vec<ClientMsg> {
            std::iter::from_fn(|| self.sent.try_recv().ok()).collect()
        }

        fn send(&mut self, text: &str) -> Vec<ClientMsg> {
            self.sent();
            self.a.sending_state = None;
            self.a.send_text(&self.w, text.into()).unwrap();
            self.sent()
        }

        fn open_id(&self) -> Option<Uuid> {
            self.a.shown_chat().map(|c| c.info.session_id)
        }
    }

    fn said(text: &str) -> E {
        E::User {
            sender: None,
            during_work: false,
            text: text.into(),
        }
    }

    #[test]
    fn a_vm_helper_is_a_chat_to_write_in_that_list_updates_keep_open() {
        let mut t = Test::on_vm(RunStatus::Done);
        t.open();
        assert_eq!(t.w.get_page(), 3);
        assert_eq!(t.w.get_helper_title(), "Test search");
        assert_eq!(t.w.get_readonly(), LOADING);
        assert!(!t.w.get_chat_can_archive() && !t.w.get_chat_can_delete());
        let id = t.task.id;
        assert_eq!(
            t.sent(),
            [ClientMsg::Attach {
                session_id: id,
                after_seq: 0
            }]
        );
        t.event(1, said("Test search"));
        t.event(
            2,
            E::Started {
                conversation_id: "abc".into(),
            },
        );
        t.get(ServerMsg::Done {
            session_id: id,
            seq: 3,
            status: RunStatus::Done,
            at: 1,
        });
        assert_eq!(t.w.get_readonly(), "");

        // Listan har bara ledaren, och säger inget om hjälpagenten.
        let list = ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![t.parent.clone()],
            deleted: vec![],
        };
        t.get(list.clone());
        assert_eq!((t.w.get_page(), t.open_id()), (3, Some(id)));
        assert_eq!(t.w.get_rows().row_count(), 1);

        let messages = t.send("go on");
        let [ClientMsg::Start { run }] = messages.as_slice() else {
            panic!("{messages:?}")
        };
        assert_eq!((run.session_id, run.prompt.as_str()), (id, "go on"));
        assert_eq!(run.resume.as_deref(), Some("abc"));

        t.event(4, said("go on"));
        t.get(list);
        assert!(t.w.get_running());
        assert!(matches!(
            &t.send("and this")[..],
            [ClientMsg::QueueAdd { session_id, text, .. }] if *session_id == id && text == "and this"
        ));
        t.sent();
        t.a.chat.as_mut().unwrap().seq = 4;
        t.update_task(RunStatus::Running);
        t.update_task(RunStatus::Cancelled);
        assert!(!t.w.get_running());
    }

    #[test]
    fn back_goes_where_the_helper_was_opened_from() {
        let mut t = Test::on_vm(RunStatus::Done);
        let parent = t.parent.session_id;
        t.open();
        // Från listan: vanlig tillbaka.
        assert!(!t.a.leave_helper(&t.w));
        t.a.list(&t.w);
        assert_eq!((t.w.get_page(), t.w.get_helper_title().as_str()), (1, ""));

        t.a.open_chat(&t.w, parent);
        t.open();
        assert_eq!(t.open_id(), Some(t.task.id));
        assert!(t.a.leave_helper(&t.w));
        assert_eq!((t.w.get_page(), t.open_id()), (3, Some(parent)));
        assert_eq!(t.w.get_helper_title(), "");
        assert!(!t.a.leave_helper(&t.w));

        // En borttagen ledare tar hjälpagentens chat med sig.
        t.a.list(&t.w);
        t.open();
        t.get(ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![],
            deleted: vec![parent],
        });
        assert_eq!((t.w.get_page(), t.open_id()), (1, None));
    }

    #[test]
    fn an_older_vm_shows_the_task_read_only() {
        let mut t = Test::on_vm(RunStatus::Running);
        t.open();
        let id = t.task.id;
        t.get(ServerMsg::Queue {
            session_id: id,
            items: vec![],
            received: None,
        });
        assert!(t.a.chat.is_none());
        assert_eq!(
            t.w.get_readonly(),
            "Update the VM's agent service to write here"
        );
        assert_eq!((t.w.get_page(), t.open_id()), (3, Some(id)));
        // Uppdraget och loggen.
        assert_eq!(t.w.get_bubbles().row_count(), 2);
        assert!(t.send("hello").is_empty());

        t.task.log.push_str("Text: Still looking.\n");
        t.update_task(RunStatus::Running);
        assert_eq!(t.w.get_bubbles().row_count(), 3);
        t.task.result = "All good.".into();
        t.update_task(RunStatus::Done);
        // Resultatet och "Completed".
        assert_eq!(t.w.get_bubbles().row_count(), 5);
        assert!(!t.w.get_running());
    }

    #[test]
    fn a_helper_without_its_host_is_read_only() {
        let mut t = Test::new(RunStatus::Done);
        t.open();
        assert_eq!(t.w.get_readonly(), "Read-only");
        assert!(t.w.get_bubbles().row_count() >= 2);

        let mut t = Test::on_vm(RunStatus::Done);
        t.w.set_online(false);
        t.open();
        assert_eq!(t.w.get_readonly(), "Offline · read-only");
        assert!(t.sent().is_empty());
    }

    #[test]
    fn a_computer_helper_is_opened_and_written_to_with_its_own_id() {
        let mut t = Test::new(RunStatus::Running);
        let (computer_id, parent, id) = (Uuid::new_v4(), t.parent.session_id, t.task.id);
        t.a.computers.hosts = vec![ComputerInfo {
            computer_id,
            name: "Studio".into(),
            online: true,
            last_seen: 0,
            capabilities: sc_core::protocol::ComputerCapabilities {
                can_configure: true,
                ..Default::default()
            },
        }];
        t.a.computers
            .sessions
            .insert(computer_id, vec![t.parent.clone()]);
        t.a.render(&t.w);
        t.open();
        let open = |session_id| ClientMsg::ComputerOpen {
            computer_id,
            session_id,
        };
        assert_eq!(t.sent(), [open(id), open(parent)]);
        assert_eq!(t.w.get_cfg_line(), "");
        assert!(!t.w.get_chat_can_archive());
        t.get(ServerMsg::ComputerHistory {
            approvals: Default::default(),
            computer_id,
            request_id: Uuid::nil(),
            session_id: id,
            items: vec![],
        });
        assert_eq!(t.w.get_readonly(), "");
        assert!(t.w.get_running());
        assert!(matches!(
            &t.send("also this")[..],
            [ClientMsg::ComputerQueueAdd { session_id, .. }] if *session_id == id
        ));
        t.task.status = RunStatus::Done;
        t.task.updated_at += 1;
        t.get(ServerMsg::ComputerTask {
            computer_id,
            task: t.task.clone(),
        });
        assert!(!t.w.get_running());
        assert_eq!(
            t.send("go on"),
            [ClientMsg::ComputerSend {
                computer_id,
                session_id: id,
                text: "go on".into(),
                attachments: Vec::new(),
            }]
        );
        t.sent();
        t.a.list(&t.w);
        assert!(t.sent().contains(&ClientMsg::ComputerClose {
            computer_id,
            session_id: id
        }));

        // En äldre dator känner inte till hjälpagentens chat.
        t.open();
        t.get(ServerMsg::Error {
            message: "Unknown local chat".into(),
        });
        assert!(t.a.chat.is_none() && t.a.computers.current.is_none());
        assert_eq!(
            t.w.get_readonly(),
            "Update SimpleCoding on the computer to write here"
        );

        t.a.computers.hosts[0].online = false;
        t.a.list(&t.w);
        t.open();
        assert_eq!(t.w.get_readonly(), "Computer offline · read-only");
    }

    #[test]
    fn waiting_state_priority_and_singular_plural() {
        assert_eq!(chat_state(true, true, 2), ChatState::NeedsApproval);
        assert_eq!(chat_state(true, false, 2), ChatState::NeedsApproval);
        assert_eq!(chat_state(false, true, 2), ChatState::Running);
        assert_eq!(chat_state(false, false, 1), ChatState::Waiting(1));
        assert_eq!(chat_state(false, false, 3), ChatState::Waiting(3));
        assert_eq!(chat_state(false, false, 0), ChatState::Idle);
        assert_eq!(waiting_label(1), "Waiting for 1 helper");
        assert_eq!(waiting_label(2), "Waiting for 2 helpers");
        assert_eq!(waiting_label(5), "Waiting for 5 helpers");
    }

    #[test]
    fn waiting_chat_updates_live_sends_directly_and_can_be_stopped() {
        let mut t = Test::on_vm(RunStatus::Running);
        let id = t.parent.session_id;
        let mut s = t.parent.clone();
        s.running = false;
        s.helper_total = 2;
        s.helper_running = 2;

        // Listan visar vänteläget och uppdateras när enbart helper_running ändras.
        t.get(ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![s.clone()],
            deleted: vec![],
        });
        let row_label = |w: &Phone| {
            let rows = w.get_rows();
            (0..rows.row_count())
                .filter_map(|i| rows.row_data(i))
                .find(|r| r.kind == "chat" && r.id == id.to_string().as_str())
                .unwrap()
                .waiting_label
                .to_string()
        };
        assert_eq!(row_label(&t.w), "Waiting for 2 helpers");

        s.helper_running = 1;
        t.get(ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![s.clone()],
            deleted: vec![],
        });
        assert_eq!(row_label(&t.w), "Waiting for 1 helper");

        // Med chatten öppen uppdateras räknaren och etiketten direkt.
        t.a.open_chat(&t.w, id);
        t.sent();
        assert!(!t.w.get_running());
        assert_eq!(t.w.get_waiting_helpers(), 1);
        assert_eq!(t.w.get_waiting_label(), "Waiting for 1 helper");

        s.helper_running = 2;
        t.get(ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![s.clone()],
            deleted: vec![],
        });
        assert_eq!(t.w.get_waiting_helpers(), 2);
        assert_eq!(t.w.get_waiting_label(), "Waiting for 2 helpers");

        // Stopp skickar Cancel trots att chatten själv inte kör.
        t.a.stop_chat(&t.w);
        assert_eq!(
            t.sent(),
            [ClientMsg::Cancel {
                session_id: id,
                wakeup_only: false,
            }]
        );

        // Textfältet skickar direkt som en vanlig tur (inte köat).
        let sent = t.send("Continue now");
        assert!(
            matches!(
                &sent[..],
                [ClientMsg::Start { run }] if run.session_id == id && run.prompt == "Continue now"
            ),
            "expected Start, got {sent:?}"
        );
        assert!(t.w.get_running());
        assert_eq!(t.w.get_waiting_helpers(), 0);
        assert_eq!(t.w.get_waiting_label(), "");

        // När sista hjälpagenten blir klar försvinner vänteläget.
        t.a.sending_state = None;
        t.w.set_sending(false);
        s.running = false;
        s.helper_running = 0;
        t.get(ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![s],
            deleted: vec![],
        });
        assert!(!t.w.get_running());
        assert_eq!(t.w.get_waiting_helpers(), 0);
        assert_eq!(t.w.get_waiting_label(), "");
        assert_eq!(row_label(&t.w), "");
    }

    #[test]
    fn cached_offline_chat_does_not_show_stale_waiting_state() {
        let mut t = Test::new(RunStatus::Running);
        let id = Uuid::new_v4();
        let task_id = Uuid::new_v4();
        let cache: sync::Cache = serde_json::from_value(serde_json::json!({
            "rev": 2,
            "projects": {},
            "sessions": {
                id.to_string(): {"title": "Cached", "leader": "claude", "workdir": "/repo"}
            },
            "messages": {},
            "tasks": {
                task_id.to_string(): {
                    "id": task_id,
                    "session_id": id,
                    "status": "running",
                    "updated_at": 10
                }
            }
        }))
        .unwrap();
        t.a.cache = cache;
        t.w.set_online(false);
        let merged = t.a.cache.merged(&[]);
        show_sessions(
            &t.w,
            merged,
            &[],
            &Computers::default(),
            &t.a.tasks,
            &t.a.cache,
            &t.a.list_helpers,
        );
        let rows = t.w.get_rows();
        let row = (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.kind == "chat" && r.id == id.to_string().as_str())
            .unwrap();
        assert!(!row.active);
        assert_eq!(row.waiting_label, "");
    }

    #[test]
    fn running_follow_up_keeps_helper_counts_without_waiting_state() {
        let mut t = Test::on_vm(RunStatus::Done);
        let id = t.parent.session_id;
        let mut s = t.parent.clone();
        s.running = false;
        s.helper_total = 1;
        s.helper_running = 0;
        s.helper_active = 1;
        t.get(ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![s],
            deleted: vec![],
        });
        let rows = t.w.get_rows();
        let row = (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.kind == "chat" && r.id == id.to_string().as_str())
            .unwrap();
        assert_eq!(row.waiting_label, "");
        assert_eq!(row.helper_total, 1);
        assert_eq!(row.helper_running, 1);
        assert_eq!(row.helper_summary, "1 running");

        t.a.open_chat(&t.w, id);
        assert_eq!(t.w.get_waiting_helpers(), 0);
        assert_eq!(t.w.get_waiting_label(), "");
    }
}

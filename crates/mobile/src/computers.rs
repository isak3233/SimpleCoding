use super::*;
use sc_core::protocol::ComputerInfo;

pub(super) fn heading(h: &ComputerInfo) -> String {
    format!(
        "{} · {}",
        h.name,
        if h.online { "Online" } else { "Offline" }
    )
}

/// A project as the chat list shows it under a computer.
pub(super) struct Project<'a> {
    pub name: &'a str,
    /// Empty for a synced row, whose workdir is only the project's name.
    pub path: &'a str,
    /// The same for every spelling of one folder.
    pub key: String,
}

fn windows_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [d, b':', ..] if d.is_ascii_alphabetic())
}

fn path_key(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if windows_drive(path) {
        trimmed.replace('/', "\\").to_lowercase()
    } else if trimmed.is_empty() {
        path.into()
    } else {
        trimmed.into()
    }
}

pub(super) fn project<'a>(h: &'a ComputerInfo, workdir: &'a str) -> Project<'a> {
    if !(workdir.starts_with('/') || workdir.starts_with("\\\\") || windows_drive(workdir)) {
        return Project {
            name: workdir,
            path: "",
            key: workdir.into(),
        };
    }
    let key = path_key(workdir);
    let name = h
        .capabilities
        .projects
        .iter()
        .find(|p| path_key(&p.path) == key)
        .map_or_else(|| basename(workdir), |p| p.name.as_str());
    Project {
        name,
        path: workdir,
        key,
    }
}

#[derive(Default)]
pub(super) struct Computers {
    pub hosts: Vec<ComputerInfo>,
    pub sessions: HashMap<Uuid, Vec<SessionInfo>>,
    pub current: Option<Uuid>,
}
impl Computers {
    pub fn owner(&self, id: Uuid) -> Option<&ComputerInfo> {
        self.hosts
            .iter()
            .filter(|h| {
                self.sessions
                    .get(&h.computer_id)
                    .is_some_and(|v| v.iter().any(|s| s.session_id == id))
            })
            .max_by_key(|h| h.online)
    }
    /// (may approve, may "always allow") in the open chat. A computer's chats
    /// never take "always", and take approvals only if the computer says so.
    pub fn approval_rights(&self) -> (bool, bool) {
        let Some(current) = self.current else {
            return (true, true);
        };
        let allow = self
            .hosts
            .iter()
            .any(|h| h.computer_id == current && h.capabilities.allow_approvals);
        (allow, false)
    }
    /// The answer to send, or None if the phone may not approve.
    pub fn approval_answer(
        &self,
        id: String,
        allow: bool,
        always: bool,
    ) -> Option<sc_core::ApprovalAnswer> {
        let (can_allow, can_always) = self.approval_rights();
        (!allow || can_allow).then(|| sc_core::ApprovalAnswer::new(id, allow, always && can_always))
    }
    pub fn merged(&self, mut rows: Vec<SessionInfo>, daemon: &[SessionInfo]) -> Vec<SessionInfo> {
        for h in &self.hosts {
            let Some(list) = self.sessions.get(&h.computer_id) else {
                continue;
            };
            for s in list {
                if daemon.iter().any(|d| d.session_id == s.session_id) {
                    continue;
                }
                if h.online {
                    rows.retain(|r| r.session_id != s.session_id);
                    rows.push(s.clone());
                }
            }
        }
        rows
    }
}
impl App {
    pub(super) fn presence(&mut self, w: &Phone, mut hosts: Vec<ComputerInfo>) {
        hosts.sort_by_key(|h| h.computer_id);
        let current = self.computers.current;
        for h in &hosts {
            if h.online {
                let computer_id = h.computer_id;
                self.send(ClientMsg::ComputerSessionsRequest { computer_id });
                if current == Some(computer_id)
                    && let Some(c) = &self.chat
                    && !self
                        .computers
                        .hosts
                        .iter()
                        .any(|old| old.computer_id == computer_id && old.online)
                {
                    self.send(ClientMsg::ComputerOpen {
                        computer_id,
                        session_id: c.info.session_id,
                    });
                }
            }
        }
        if current.is_some()
            && !hosts
                .iter()
                .any(|h| Some(h.computer_id) == current && h.online)
        {
            w.set_readonly("Computer offline – reconnects automatically".into());
            w.set_running(false);
            clear_waiting(w);
        }
        new_chat::destinations(w, &hosts);
        if w.get_page() == 9 && !w.get_host_id().is_empty() {
            let selected =
                |h: &&ComputerInfo| h.computer_id.to_string() == w.get_host_id().as_str();
            let next = hosts.iter().find(selected);
            if next.is_none_or(|h| !h.online)
                || self
                    .computers
                    .hosts
                    .iter()
                    .find(selected)
                    .map(|h| &h.capabilities)
                    != next.map(|h| &h.capabilities)
            {
                w.set_starting(false);
                w.set_page(8);
                w.set_problem(
                    "Computer unavailable or options changed. Choose a destination again.".into(),
                );
            }
        }
        self.computers.hosts = hosts;
        self.subscribe_expanded_computers(w);
        self.wf_sync_sources(w);
        self.rules_computers_changed(w);
        self.render(w);
        self.show_config(w);
        let hosts = self.computers.hosts.clone();
        self.push_computers(w, &hosts);
    }
    pub(super) fn computer_message(&mut self, w: &Phone, msg: ServerMsg) {
        let Some(id) = self.computers.current else {
            return;
        };
        let Some(c) = &mut self.chat else { return };
        match msg {
            ServerMsg::ComputerHistory {
                approvals,
                computer_id,
                session_id,
                items,
                ..
            } if id == computer_id && c.info.session_id == session_id => {
                #[cfg(debug_assertions)]
                println!("e2e: computer history {} messages", items.len());
                c.approvals = *approvals;
                c.history(items);
                // Hjälpagenten finns inte i datorns lista, som annars säger att den kör.
                if c.helper
                    .is_some_and(|h| h.status == sc_core::RunStatus::Running)
                {
                    c.info.running = true;
                }
                w.set_bubbles(ModelRc::new(VecModel::default()));
                w.set_readonly("".into());
                w.set_problem("".into());
                show_chat(w, c);
                w.invoke_stick_to_bottom();
                return;
            }
            ServerMsg::ComputerEvent {
                computer_id,
                session_id,
                seq,
                at,
                event,
            } if id == computer_id && c.info.session_id == session_id => {
                c.apply(ServerMsg::Event {
                    session_id,
                    seq,
                    at,
                    event,
                });
            }
            ServerMsg::ComputerDone {
                computer_id,
                session_id,
                seq,
                status,
            } if id == computer_id && c.info.session_id == session_id => {
                c.apply(ServerMsg::Done {
                    session_id,
                    seq,
                    status,
                    at: sc_core::now(),
                });
            }
            _ => return,
        }
        show_chat(w, c);
        #[cfg(debug_assertions)]
        if c.items
            .last()
            .is_some_and(|i| i.text == "Echo: Hello_from_phone_to_computer")
        {
            println!("e2e: computer reply");
        }
    }
    pub(super) fn open_computer(&mut self, w: &Phone, mut c: Chat, host: ComputerInfo) {
        self.keep_draft(w);
        self.drafting = false;
        self.custom_model = false;
        w.set_draft_open(false);
        self.readonly_chat = None;
        let computer_id = host.computer_id;
        self.computers.current = Some(computer_id);
        show_rights(w, &self.computers);
        w.set_computer(host.name.into());
        w.set_chat_archived(c.info.archived);
        w.set_chat_can_archive(host.online && c.helper.is_none());
        let session_id = c.info.session_id;
        self.push.platform.clear(session_id);
        w.set_bubbles(ModelRc::new(VecModel::default()));
        show_queue(w, &c.queue);
        if host.online && w.get_online() {
            show_chat(w, &mut c);
            w.set_readonly("Loading history…".into());
            self.send(ClientMsg::ComputerOpen {
                computer_id,
                session_id,
            });
        } else {
            let (note, items) = self.cache.history_items(session_id);
            w.set_readonly(format!("Computer offline – reconnects automatically. {note}").into());
            c.items = items;
            c.info.running = false;
            c.info.helper_running = 0;
            c.info.helper_active = 0;
            c.dirty_from = 0;
            show_chat(w, &mut c);
        }
        self.chat = Some(c);
        self.pending_images.clear();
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
}

#[test]
fn live_chats_replace_synced_rows_only_while_online() {
    let computer_id = Uuid::new_v4();
    let cached = session("Project", 0, "", false);
    let mut live = cached.clone();
    live.title = "Fresh".into();
    let mut computers = Computers {
        hosts: vec![ComputerInfo {
            computer_id,
            name: "Studio".into(),
            capabilities: Default::default(),
            online: true,
            last_seen: 0,
        }],
        sessions: HashMap::from([(computer_id, vec![live.clone()])]),
        current: None,
    };
    assert_eq!(computers.merged(vec![cached.clone()], &[]), [live]);
    computers.hosts[0].online = false;
    assert_eq!(
        computers.merged(vec![cached.clone()], &[]),
        std::slice::from_ref(&cached)
    );
    assert!(computers.merged(vec![], &[]).is_empty());
    assert_eq!(
        heading(computers.owner(cached.session_id).unwrap()),
        "Studio · Offline"
    );
}

#[test]
fn computer_chats_limit_approvals() {
    let computer_id = Uuid::new_v4();
    let mut computers = Computers {
        hosts: vec![ComputerInfo {
            computer_id,
            name: "Studio".into(),
            capabilities: Default::default(),
            online: true,
            last_seen: 0,
        }],
        ..Default::default()
    };
    let answer = |c: &Computers, allow| {
        c.approval_answer("r".into(), allow, true)
            .map(|a| (a.allow, a.always_for_chat))
    };
    // A chat on the VM.
    assert_eq!(computers.approval_rights(), (true, true));
    assert_eq!(answer(&computers, true), Some((true, true)));
    computers.current = Some(computer_id);
    assert_eq!(computers.approval_rights(), (true, false));
    assert_eq!(answer(&computers, true), Some((true, false)));
    computers.hosts[0].capabilities.allow_approvals = false;
    assert_eq!(computers.approval_rights(), (false, false));
    assert_eq!(answer(&computers, true), None);
    assert_eq!(answer(&computers, false), Some((false, false)));
    computers.hosts.clear();
    assert_eq!(answer(&computers, true), None);
}

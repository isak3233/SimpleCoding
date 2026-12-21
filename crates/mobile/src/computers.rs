use super::*;
use sc_core::protocol::ComputerInfo;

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
        }
        self.computers.hosts = hosts;
        self.render(w);
    }
    pub(super) fn computer_message(&mut self, w: &Phone, msg: ServerMsg) {
        let Some(id) = self.computers.current else {
            return;
        };
        let Some(c) = &mut self.chat else { return };
        match msg {
            ServerMsg::ComputerHistory {
                computer_id,
                session_id,
                items,
                ..
            } if id == computer_id && c.info.session_id == session_id => {
                #[cfg(debug_assertions)]
                println!("e2e: computer history {} messages", items.len());
                c.history(items);
                w.set_bubbles(ModelRc::new(VecModel::default()));
                w.set_readonly("".into());
                w.set_problem("".into());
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
                #[cfg(debug_assertions)]
                if c.items
                    .last()
                    .is_some_and(|i| i.text.contains("Echo: Hello_from_phone_to_computer"))
                {
                    println!("e2e: computer reply");
                }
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
    }
    pub(super) fn open_computer(&mut self, w: &Phone, s: SessionInfo, host: ComputerInfo) {
        let computer_id = host.computer_id;
        self.computers.current = Some(computer_id);
        w.set_computer(host.name.into());
        let session_id = s.session_id;
        let mut c = Chat::new(s, false);
        w.set_bubbles(ModelRc::new(VecModel::default()));
        show_chat(w, &mut c);
        if host.online && w.get_online() {
            w.set_readonly("Loading history…".into());
            self.send(ClientMsg::ComputerOpen {
                computer_id,
                session_id,
            });
        } else {
            let (note, rows) = self.cache.history(session_id);
            w.set_readonly(format!("Computer offline – reconnects automatically. {note}").into());
            w.set_bubbles(ModelRc::from(rows.as_slice()));
        }
        self.chat = Some(c);
        w.set_page(3);
    }
}

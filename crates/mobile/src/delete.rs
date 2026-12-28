//! Ta bort chattar för alltid, på VM:en eller på en dator.

use super::*;
use std::time::Instant;

/// Så många borttagna chattar kommer telefonen ihåg, för synkade rader som hänger kvar.
const REMEMBERED: usize = 1000;

impl App {
    /// Frågar först, om inte en chat nyss togs bort.
    pub(super) fn request_delete(&mut self, w: &Phone, id: Uuid) {
        if !self.delete_guard.needs_confirmation(Instant::now()) {
            return self.delete_chat(w, id);
        }
        let Some(s) = self.sessions.iter().find(|s| s.session_id == id) else {
            return;
        };
        let title = if s.title.is_empty() {
            "Untitled chat"
        } else {
            s.title.as_str()
        };
        w.set_confirm_delete_title(title.into());
        w.set_confirm_delete_running(s.running || s.active_helpers() > 0);
        w.set_confirm_delete(true);
        self.delete_asked = Some(id);
    }

    pub(super) fn confirm_delete(&mut self, w: &Phone) {
        w.set_confirm_delete(false);
        if let Some(id) = self.delete_asked.take() {
            self.delete_chat(w, id);
        }
    }

    /// Menyn i den öppna chatten visar Delete bara där det går.
    pub(super) fn show_delete_rights(&self, w: &Phone) {
        let id = self.chat.as_ref().map(|c| c.info.session_id);
        w.set_chat_can_delete(id.is_some_and(|id| can_delete(id, &self.daemon, &self.computers)));
    }

    pub(super) fn delete_chat(&mut self, w: &Phone, id: Uuid) {
        if !w.get_online() {
            return self.delete_refused(w, "Offline: cannot delete");
        }
        let computer_id = if self.daemon.iter().any(|s| s.session_id == id) {
            None
        } else {
            match self.computers.owner(id).filter(|h| h.online) {
                Some(host) if host.capabilities.can_delete => Some(host.computer_id),
                Some(_) => {
                    return self.delete_refused(
                        w,
                        "Update SimpleCoding on the computer and VM to delete its chats",
                    );
                }
                None => return self.delete_refused(w, "Computer offline: cannot delete"),
            }
        };
        self.delete_guard.deleted(Instant::now());
        self.delete_pending.insert(id, computer_id);
        self.forget_chat(w, id);
        self.send(match computer_id {
            None => ClientMsg::DeleteSession {
                session_id: id,
                keep_history: false,
            },
            Some(computer_id) => ClientMsg::ComputerDelete {
                computer_id,
                session_id: id,
            },
        });
        self.show_toast(
            w,
            "Chat deleted",
            "",
            false,
            Duration::from_millis(2500),
            None,
        );
    }

    fn delete_refused(&mut self, w: &Phone, message: &str) {
        self.show_toast(w, message, "", true, Duration::from_secs(4), None);
    }

    fn open_chat_id(&self) -> Option<Uuid> {
        self.shown_chat().map(|c| c.info.session_id)
    }

    /// Tar bort chatten ur alla listor och allt som sparats om den.
    pub(super) fn forget_chat(&mut self, w: &Phone, id: Uuid) {
        // En borttagen chat tar med sig sina hjälpagenter.
        if self
            .shown_chat()
            .is_some_and(|c| c.info.session_id == id || c.helper.is_some_and(|h| h.parent == id))
        {
            self.list(w);
        }
        self.daemon.retain(|s| s.session_id != id);
        for list in self.computers.sessions.values_mut() {
            list.retain(|s| s.session_id != id);
        }
        self.cache.remove(id);
        self.tasks.remove(&id);
        self.daemon_task_subs.remove(&id);
        self.computer_task_subs.remove(&id);
        self.summary_runs.remove(&id);
        self.resend.remove(&id);
        let s = &mut self.settings;
        s.sides.remove(&id);
        s.summaries.remove(&id);
        s.leaders.remove(&id);
        s.session_workflows.remove(&id);
        s.outbox.remove(&id);
        s.pending.remove(&id);
        if self
            .archive_pending
            .as_ref()
            .is_some_and(|p| p.session_id == id)
        {
            self.archive_pending = None;
        }
        if let Some(t) = &mut self.toast
            && t.undo.as_ref().is_some_and(|u| u.session_id == id)
        {
            t.undo = None;
            w.set_toast_action("".into());
        }
        if let Err(e) = self.settings.save(&self.path) {
            w.set_problem(e.to_string().into());
        }
        self.render(w);
    }

    /// `Sessions.deleted` från VM:en: borttagna härifrån eller från datorn.
    pub(super) fn sessions_deleted(&mut self, w: &Phone, deleted: &[Uuid]) {
        for &id in deleted {
            self.delete_pending.remove(&id);
            if !self.settings.deleted.contains(&id) || self.open_chat_id() == Some(id) {
                self.remember_deleted(id);
                self.forget_chat(w, id);
            }
        }
    }

    fn remember_deleted(&mut self, id: Uuid) {
        let deleted = &mut self.settings.deleted;
        deleted.retain(|d| *d != id);
        deleted.push(id);
        let extra = deleted.len().saturating_sub(REMEMBERED);
        deleted.drain(..extra);
    }

    /// Datorns lista utan chatten betyder att den är borta.
    pub(super) fn computer_listed(&mut self, computer_id: Uuid, sessions: &[SessionInfo]) {
        let gone: Vec<Uuid> = self
            .delete_pending
            .iter()
            .filter(|(id, computer)| {
                **computer == Some(computer_id) && !sessions.iter().any(|s| s.session_id == **id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in &gone {
            self.delete_pending.remove(id);
            self.remember_deleted(*id);
        }
        if !gone.is_empty()
            && let Err(e) = self.settings.save(&self.path)
        {
            eprintln!("Cannot save settings: {e}");
        }
    }

    /// Ett fel som säger att en borttagning inte gick. `false` om det gäller något annat.
    pub(super) fn delete_failed(&mut self, w: &Phone, message: &str) -> bool {
        let old_vm = message.contains("unknown variant `delete_session`")
            || message.contains("unknown variant `computer_delete`");
        let rejected = !self.delete_pending.is_empty()
            && (message == "Computer offline"
                || message == "Unknown local chat"
                || message == "Chat changed"
                || message.contains("synced from another computer"));
        if !old_vm && !rejected {
            return false;
        }
        // Felet säger inte vilken: hämta listorna igen, så att de kvarvarande syns.
        self.delete_pending.clear();
        self.refresh();
        self.render(w);
        self.delete_refused(
            w,
            if old_vm {
                "Update the VM's agent service to delete chats"
            } else {
                message
            },
        );
        true
    }

    /// Chattar som inte får visas: borttagna här, på VM:en eller i synken.
    pub(super) fn is_hidden(&self, id: Uuid) -> bool {
        self.delete_pending.contains_key(&id)
            || self.settings.deleted.contains(&id)
            || self.cache.is_deleted(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::protocol::{ComputerCapabilities, ComputerInfo};
    use sc_core::queue::Source;

    fn listed(a: &App) -> Vec<Uuid> {
        a.sessions.iter().map(|s| s.session_id).collect()
    }

    fn sent(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) -> Vec<ClientMsg> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[test]
    fn delete_and_queued_messages_on_the_phone() {
        slint::platform::set_platform(Box::new(crate::screenshot::Headless)).unwrap();
        let w = Phone::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (link, mut rx) = network::Link::test(&runtime);
        let mut a = App::new(
            Settings::default(),
            dir.path().join("settings.json"),
            runtime,
        );
        a.link = Some(link);

        let vm = session("/repo", 0, "", false);
        let other = session("/repo", 0, "", false);
        let pc = session("/pc", 0, "", false);
        let computer_id = Uuid::new_v4();
        a.daemon = vec![vm.clone(), other.clone()];
        a.computers.hosts = vec![ComputerInfo {
            computer_id,
            name: "Studio".into(),
            online: true,
            last_seen: 0,
            capabilities: ComputerCapabilities::default(),
        }];
        a.computers.sessions.insert(computer_id, vec![pc.clone()]);
        a.render(&w);
        assert_eq!(listed(&a).len(), 3);

        a.delete_chat(&w, vm.session_id);
        assert_eq!(listed(&a).len(), 3, "offline");
        assert!(sent(&mut rx).is_empty());
        w.set_online(true);

        // En äldre dator kan inte radera.
        a.delete_chat(&w, pc.session_id);
        assert_eq!(listed(&a).len(), 3);
        a.computers.hosts[0].capabilities.can_delete = true;

        // Ett meddelande i utkorgen sparas, och försvinner med chatten.
        a.open(&w, Chat::new(vm.clone(), None, None));
        sent(&mut rx);
        let add = ClientMsg::QueueAdd {
            session_id: vm.session_id,
            text: "later".into(),
            source: Source::User,
            id: None,
            attachments: Vec::new(),
        };
        let Some(ClientMsg::QueueAdd { id: Some(key), .. }) = a.keep_queued(&w, add).unwrap()
        else {
            panic!("no id")
        };
        let saved = fs::read_to_string(&a.path).unwrap();
        assert!(saved.contains("later"));

        // Ny anslutning: kön hämtas före omsändningen.
        a.prepare_resend();
        assert!(matches!(sent(&mut rx)[..], [ClientMsg::Attach { .. }]));
        a.vm_queue(&w, vm.session_id, vec![], Some(vec![])).unwrap();
        assert!(matches!(
            sent(&mut rx)[..],
            [ClientMsg::QueueAdd { id: Some(id), .. }] if id == key
        ));
        a.vm_queue(&w, vm.session_id, vec![], Some(vec![key]))
            .unwrap();
        assert!(a.settings.outbox.is_empty());

        a.delete_chat(&w, vm.session_id);
        assert!(!listed(&a).contains(&vm.session_id));
        assert!(a.chat.is_none());
        assert_eq!(w.get_page(), 1);
        assert!(sent(&mut rx).contains(&ClientMsg::DeleteSession {
            session_id: vm.session_id,
            keep_history: false,
        }));
        // En äldre agenttjänst: chatten kommer tillbaka med nästa lista.
        assert!(a.delete_failed(
            &w,
            "invalid message: unknown variant `delete_session`, expected `archive`"
        ));
        assert!(a.settings.deleted.is_empty() && sent(&mut rx).contains(&ClientMsg::Sessions));

        a.delete_chat(&w, pc.session_id);
        assert!(sent(&mut rx).contains(&ClientMsg::ComputerDelete {
            computer_id,
            session_id: pc.session_id
        }));
        a.computer_listed(computer_id, &[]);
        assert!(a.delete_pending.is_empty());
        assert!(!a.delete_failed(&w, "Unknown local chat"));

        // Borttagen på datorn: även en synkad rad med samma id döljs.
        a.sessions_deleted(&w, &[other.session_id]);
        assert!(listed(&a).is_empty());
        assert!(a.is_hidden(other.session_id));
    }
}

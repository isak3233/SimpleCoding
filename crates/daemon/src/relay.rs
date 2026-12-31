//! Only peers that opt in via ListComputers receive presence updates.
//! Route IDs identify authenticated sockets, never a VM run or a stored chat.
use super::Daemon;
use sc_core::protocol::{ClientMsg as C, ComputerInfo, ServerMsg as S, SessionInfo};
use sc_core::rules::RuleReply;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::mpsc;
use uuid::Uuid;

pub(super) struct OnlineComputerSession {
    pub computer_id: Uuid,
    pub computer_name: String,
    pub allow_chat_link: bool,
    pub session: SessionInfo,
}

#[derive(Default)]
pub(super) struct Hub {
    peers: HashMap<Uuid, Peer>,
    computers: HashMap<Uuid, Computer>,
    on_computer_offline: Option<Arc<dyn Fn(Uuid) + Send + Sync>>,
}
struct Peer {
    tx: mpsc::Sender<S>,
    watching: bool,
    opened: HashSet<(Uuid, Uuid)>,
}
struct Computer {
    info: ComputerInfo,
    owner: Option<Uuid>,
    sessions: Vec<SessionInfo>,
}
pub(super) struct Guard<'a> {
    pub id: Uuid,
    daemon: &'a Daemon,
}
pub(super) fn connect(daemon: &Daemon) -> (Guard<'_>, mpsc::Receiver<S>) {
    let id = Uuid::new_v4();
    let (tx, rx) = mpsc::channel(1024);
    daemon.relay.lock().unwrap().peers.insert(
        id,
        Peer {
            tx,
            watching: false,
            opened: Default::default(),
        },
    );
    (Guard { id, daemon }, rx)
}
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let mut hub = self.daemon.relay.lock().unwrap();
        hub.disconnect(self.id);
    }
}
impl Hub {
    fn disconnect(&mut self, id: Uuid) {
        if let Some(peer) = self.peers.remove(&id) {
            self.unregister(id);
            for (computer, session) in peer.opened {
                self.stop_if_idle(computer, session);
            }
        }
    }
    fn stop_if_idle(&mut self, computer_id: Uuid, session_id: Uuid) {
        if !self
            .peers
            .values()
            .any(|p| p.opened.contains(&(computer_id, session_id)))
            && let Some(owner) = self.computers.get(&computer_id).and_then(|c| c.owner)
        {
            self.send(owner, S::ComputerClose { session_id });
        }
    }
    fn send(&mut self, id: Uuid, msg: S) {
        // Disconnect a stalled reader so it can recover with a fresh history.
        if self
            .peers
            .get(&id)
            .is_some_and(|p| p.tx.try_send(msg).is_err())
        {
            self.disconnect(id);
        }
    }
    fn announce(&mut self, only: Option<Uuid>) {
        let computers: Vec<_> = self.computers.values().map(|c| c.info.clone()).collect();
        for id in self
            .peers
            .iter()
            .filter(|(id, p)| p.watching && only.is_none_or(|x| x == **id))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>()
        {
            self.send(
                id,
                S::Computers {
                    computers: computers.clone(),
                },
            );
        }
    }
    pub fn set_on_computer_offline(&mut self, cb: impl Fn(Uuid) + Send + Sync + 'static) {
        self.on_computer_offline = Some(Arc::new(cb));
    }

    pub fn online_computer_sessions(&self) -> Vec<(Uuid, String, Vec<SessionInfo>)> {
        let mut out: Vec<_> = self
            .computers
            .values()
            .filter(|c| c.info.online && c.owner.is_some())
            .map(|c| (c.info.computer_id, c.info.name.clone(), c.sessions.clone()))
            .collect();
        out.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        out
    }

    pub fn find_online_computer_for_session(
        &self,
        session_id: Uuid,
    ) -> Option<OnlineComputerSession> {
        for c in self
            .computers
            .values()
            .filter(|c| c.info.online && c.owner.is_some())
        {
            if let Some(session) = c.sessions.iter().find(|s| s.session_id == session_id) {
                return Some(OnlineComputerSession {
                    computer_id: c.info.computer_id,
                    computer_name: c.info.name.clone(),
                    allow_chat_link: c.info.capabilities.allow_chat_link,
                    session: session.clone(),
                });
            }
        }
        None
    }

    pub fn computer_owner(&self, computer_id: Uuid) -> Option<Uuid> {
        self.computers
            .get(&computer_id)
            .filter(|c| c.info.online)
            .and_then(|c| c.owner)
    }

    pub fn send_to_computer(&mut self, computer_id: Uuid, msg: S) -> bool {
        let Some(owner) = self.computer_owner(computer_id) else {
            return false;
        };
        let Some(peer) = self.peers.get(&owner) else {
            return false;
        };
        if peer.tx.try_send(msg).is_ok() {
            true
        } else {
            self.disconnect(owner);
            false
        }
    }

    pub fn computer_id_for_owner(&self, peer_id: Uuid) -> Option<Uuid> {
        self.computers
            .values()
            .find(|c| c.info.online && c.owner == Some(peer_id))
            .map(|c| c.info.computer_id)
    }

    pub fn computer_session(
        &self,
        computer_id: Uuid,
        session_id: Uuid,
    ) -> Option<(bool, Option<SessionInfo>)> {
        let c = self.computers.get(&computer_id)?;
        let session = c
            .sessions
            .iter()
            .find(|s| s.session_id == session_id)
            .cloned();
        Some((c.info.online && c.owner.is_some(), session))
    }

    fn unregister(&mut self, id: Uuid) {
        let offline_id = if let Some(c) = self.computers.values_mut().find(|c| c.owner == Some(id))
        {
            c.owner = None;
            c.info.online = false;
            c.info.last_seen = sc_core::now();
            Some(c.info.computer_id)
        } else {
            None
        };
        if let Some(computer_id) = offline_id {
            if let Some(cb) = &self.on_computer_offline {
                cb(computer_id);
            }
            self.announce(None);
        }
    }
    pub fn route(&mut self, id: Uuid, msg: C) {
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        match msg {
            C::RegisterComputer {
                computer_id,
                name,
                capabilities,
            } => {
                if let Some(c) = self
                    .computers
                    .get_mut(&computer_id)
                    .filter(|c| c.owner == Some(id))
                {
                    c.info.capabilities = capabilities;
                    c.info.name = name;
                    c.info.last_seen = sc_core::now();
                    self.announce(None);
                    return;
                }
                self.unregister(id);
                // A new tunnel can arrive before the old one detects a dropped link.
                // Force subscribers to reopen and reset their sequence on replacement.
                if let Some(old) = self.computers.get(&computer_id).and_then(|c| c.owner) {
                    self.unregister(old);
                }
                self.computers.insert(
                    computer_id,
                    Computer {
                        owner: Some(id),
                        info: ComputerInfo {
                            capabilities,
                            computer_id,
                            name,
                            online: true,
                            last_seen: sc_core::now(),
                        },
                        sessions: vec![],
                    },
                );
                self.announce(None);
            }
            C::UnregisterComputer => self.unregister(id),
            C::ListComputers => {
                peer.watching = true;
                self.announce(Some(id));
                // A newly connected phone can group cached, read-only sync rows
                // even if the desktop disconnected before the phone arrived.
                let offline: Vec<_> = self
                    .computers
                    .values()
                    .filter(|c| !c.info.online && !c.sessions.is_empty())
                    .map(|c| S::ComputerSessions {
                        computer_id: c.info.computer_id,
                        sessions: c.sessions.clone(),
                    })
                    .collect();
                for msg in offline {
                    self.send(id, msg);
                }
            }
            C::ComputerClose {
                computer_id,
                session_id,
            } => {
                if peer.opened.remove(&(computer_id, session_id)) {
                    self.stop_if_idle(computer_id, session_id);
                }
            }
            C::ComputerRules {
                computer_id,
                id: tag,
                op,
            } => {
                let refuse = |message: &str| S::Rules {
                    id: tag,
                    computer_id: Some(computer_id),
                    reply: RuleReply::error(message),
                };
                match self.computers.get(&computer_id).filter(|c| c.info.online) {
                    None => self.send(id, refuse("Computer offline")),
                    // En äldre dator kan inte tolka begäran och skulle aldrig svara.
                    Some(c) if !c.info.capabilities.rules => {
                        self.send(id, refuse(sc_core::rules::UPDATE_COMPUTER))
                    }
                    Some(c) => {
                        if let Some(owner) = c.owner {
                            let request_id = id;
                            self.send(
                                owner,
                                S::ComputerRules {
                                    request_id,
                                    id: tag,
                                    op,
                                },
                            );
                        }
                    }
                }
            }
            C::ComputerSessionsRequest { computer_id }
            | C::ComputerNewChat { computer_id, .. }
            | C::ComputerOpen { computer_id, .. }
            | C::ComputerQueueAdd { computer_id, .. }
            | C::ComputerQueueRemove { computer_id, .. }
            | C::ComputerQueueSendNow { computer_id, .. }
            | C::ComputerApprovalAnswer { computer_id, .. }
            | C::ComputerSend { computer_id, .. }
            | C::ComputerNotesRead { computer_id, .. }
            | C::ComputerNotesWrite { computer_id, .. }
            | C::ComputerGitBranches { computer_id, .. }
            | C::ComputerGitSwitchBranch { computer_id, .. }
            | C::ComputerCancel { computer_id, .. }
            | C::ComputerArchive { computer_id, .. }
            | C::ComputerDelete { computer_id, .. }
            | C::ComputerSettings { computer_id, .. }
            | C::ComputerWorkflow { computer_id, .. } => {
                let Some(c) = self.computers.get(&computer_id).filter(|c| c.info.online) else {
                    self.send(
                        id,
                        S::Error {
                            message: "Computer offline".into(),
                        },
                    );
                    return;
                };
                let Some(owner) = c.owner else { return };
                let request_id = id;
                let request = match msg {
                    C::ComputerNewChat { chat, .. } => S::ComputerNewChat { request_id, chat },
                    C::ComputerOpen { session_id, .. } => {
                        peer.opened.insert((computer_id, session_id));
                        S::ComputerOpen {
                            helpers: true,
                            request_id,
                            session_id,
                        }
                    }
                    C::ComputerQueueAdd {
                        session_id,
                        text,
                        source,
                        attachments,
                        ..
                    } => S::ComputerQueueAdd {
                        request_id,
                        session_id,
                        text,
                        source,
                        attachments,
                    },
                    C::ComputerQueueRemove { session_id, id, .. } => S::ComputerQueueRemove {
                        request_id,
                        session_id,
                        id,
                    },
                    C::ComputerQueueSendNow { session_id, id, .. } => S::ComputerQueueSendNow {
                        request_id,
                        session_id,
                        id,
                    },
                    C::ComputerApprovalAnswer {
                        session_id, answer, ..
                    } => S::ComputerApprovalAnswer {
                        request_id,
                        session_id,
                        answer,
                    },
                    C::ComputerSend {
                        session_id,
                        text,
                        attachments,
                        ..
                    } => S::ComputerSend {
                        request_id,
                        session_id,
                        text,
                        attachments,
                    },
                    C::ComputerNotesRead { session_id, .. } => S::ComputerNotesRequest {
                        request_id,
                        session_id,
                    },
                    C::ComputerNotesWrite {
                        session_id,
                        roadmap,
                        fixes,
                        ..
                    } => S::ComputerNotesWrite {
                        request_id,
                        session_id,
                        roadmap,
                        fixes,
                    },
                    C::ComputerGitBranches { session_id, .. } => S::ComputerGitBranches {
                        request_id,
                        session_id,
                    },
                    C::ComputerGitSwitchBranch {
                        session_id, branch, ..
                    } => S::ComputerGitSwitchBranch {
                        request_id,
                        session_id,
                        branch,
                    },
                    C::ComputerCancel { session_id, .. } => S::ComputerCancel {
                        request_id,
                        session_id,
                    },
                    C::ComputerArchive {
                        session_id,
                        archived,
                        ..
                    } => S::ComputerArchive {
                        request_id,
                        session_id,
                        archived,
                    },
                    C::ComputerDelete { session_id, .. } => S::ComputerDelete {
                        request_id,
                        session_id,
                    },
                    C::ComputerSettings {
                        session_id,
                        settings,
                        ..
                    } => S::ComputerSettings {
                        request_id,
                        session_id,
                        settings,
                    },
                    C::ComputerWorkflow { op, .. } => S::ComputerWorkflow { request_id, op },
                    _ => {
                        let sessions = c.sessions.clone();
                        self.send(
                            id,
                            S::ComputerSessions {
                                computer_id,
                                sessions,
                            },
                        );
                        return;
                    }
                };
                self.send(owner, request);
            }
            _ => {
                let Some((&computer_id, c)) =
                    self.computers.iter_mut().find(|(_, c)| c.owner == Some(id))
                else {
                    return;
                };
                c.info.last_seen = sc_core::now();
                let (session, reply) = match msg {
                    C::ComputerChatCreated {
                        request_id,
                        session,
                    } => {
                        self.send(
                            request_id,
                            S::ComputerChatCreated {
                                computer_id,
                                request_id,
                                session,
                            },
                        );
                        return;
                    }
                    C::ComputerNotesReply {
                        request_id,
                        workdir,
                        roadmap,
                        fixes,
                        error,
                    } => {
                        self.send(
                            request_id,
                            S::ProjectNotes {
                                workdir,
                                roadmap,
                                fixes,
                                error,
                            },
                        );
                        return;
                    }
                    C::ComputerNotesSaved {
                        request_id,
                        workdir,
                        error,
                    } => {
                        self.send(request_id, S::ProjectNotesSaved { workdir, error });
                        return;
                    }
                    C::ComputerGitBranchesReply {
                        request_id,
                        workdir,
                        is_repo,
                        current,
                        branches,
                        error,
                    } => {
                        self.send(
                            request_id,
                            S::GitBranches {
                                workdir,
                                is_repo,
                                current,
                                branches,
                                error,
                            },
                        );
                        return;
                    }
                    C::ComputerSessions { sessions } => {
                        c.sessions = sessions.clone();
                        (
                            None,
                            S::ComputerSessions {
                                computer_id,
                                sessions,
                            },
                        )
                    }
                    C::ComputerHistory {
                        approvals,
                        request_id,
                        session_id,
                        items,
                    } => {
                        if self
                            .peers
                            .get(&request_id)
                            .is_some_and(|p| p.opened.contains(&(computer_id, session_id)))
                        {
                            self.send(
                                request_id,
                                S::ComputerHistory {
                                    approvals,
                                    computer_id,
                                    request_id,
                                    session_id,
                                    items,
                                },
                            );
                        }
                        return;
                    }
                    C::ComputerError {
                        request_id,
                        message,
                    } => {
                        self.send(request_id, S::Error { message });
                        return;
                    }
                    C::ComputerWorkflows {
                        request_id,
                        workflows,
                    } => {
                        self.send(
                            request_id,
                            S::Workflows {
                                computer_id: Some(computer_id),
                                workflows,
                            },
                        );
                        return;
                    }
                    C::ComputerRulesReply {
                        request_id,
                        id,
                        reply,
                    } => {
                        self.send(
                            request_id,
                            S::Rules {
                                id,
                                computer_id: Some(computer_id),
                                reply,
                            },
                        );
                        return;
                    }
                    C::ComputerWorkflowText {
                        request_id,
                        id,
                        content,
                    } => {
                        self.send(
                            request_id,
                            S::WorkflowText {
                                computer_id: Some(computer_id),
                                id,
                                content,
                            },
                        );
                        return;
                    }
                    C::ComputerQueue { session_id, items } => (
                        Some(session_id),
                        S::ComputerQueue {
                            computer_id,
                            session_id,
                            items,
                        },
                    ),
                    C::ComputerTask { task } => {
                        (Some(task.session_id), S::ComputerTask { computer_id, task })
                    }
                    C::ComputerEvent {
                        session_id,
                        seq,
                        at,
                        event,
                    } => (
                        Some(session_id),
                        S::ComputerEvent {
                            computer_id,
                            session_id,
                            seq,
                            at,
                            event,
                        },
                    ),
                    C::ComputerDone {
                        session_id,
                        seq,
                        status,
                    } => (
                        Some(session_id),
                        S::ComputerDone {
                            computer_id,
                            session_id,
                            seq,
                            status,
                        },
                    ),
                    _ => return,
                };
                let targets: Vec<_> = self
                    .peers
                    .iter()
                    .filter(|(_, p)| {
                        session.map_or(p.watching, |s| p.opened.contains(&(computer_id, s)))
                    })
                    .map(|(id, _)| *id)
                    .collect();
                for target in targets {
                    self.send(target, reply.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computer_notes_read_and_write_route_round_trip() {
        let mut hub = Hub::default();
        let (desktop_tx, mut desktop_rx) = mpsc::channel(16);
        let (phone_tx, mut phone_rx) = mpsc::channel(16);
        let desktop_id = Uuid::new_v4();
        let phone_id = Uuid::new_v4();
        hub.peers.insert(
            desktop_id,
            Peer {
                tx: desktop_tx,
                watching: false,
                opened: Default::default(),
            },
        );
        hub.peers.insert(
            phone_id,
            Peer {
                tx: phone_tx,
                watching: false,
                opened: Default::default(),
            },
        );
        let computer_id = Uuid::new_v4();
        let session_id = Uuid::new_v4();

        hub.route(
            desktop_id,
            C::RegisterComputer {
                computer_id,
                name: "PC".into(),
                capabilities: Default::default(),
            },
        );
        hub.route(
            phone_id,
            C::ComputerNotesRead {
                computer_id,
                session_id,
            },
        );
        match desktop_rx.try_recv().unwrap() {
            S::ComputerNotesRequest {
                request_id,
                session_id: sid,
            } => {
                assert_eq!(request_id, phone_id);
                assert_eq!(sid, session_id);
            }
            other => panic!("unexpected desktop message: {other:?}"),
        }
        hub.route(
            desktop_id,
            C::ComputerNotesReply {
                request_id: phone_id,
                workdir: "/proj".into(),
                roadmap: "- [ ] A".into(),
                fixes: String::new(),
                error: None,
            },
        );
        assert!(matches!(
            phone_rx.try_recv().unwrap(),
            S::ProjectNotes { roadmap, .. } if roadmap == "- [ ] A"
        ));

        hub.route(
            phone_id,
            C::ComputerNotesWrite {
                computer_id,
                session_id,
                roadmap: Some("- [x] A".into()),
                fixes: None,
            },
        );
        match desktop_rx.try_recv().unwrap() {
            S::ComputerNotesWrite {
                request_id,
                session_id: sid,
                roadmap,
                fixes,
            } => {
                assert_eq!(request_id, phone_id);
                assert_eq!(sid, session_id);
                assert_eq!(roadmap.as_deref(), Some("- [x] A"));
                assert!(fixes.is_none());
            }
            other => panic!("unexpected desktop write message: {other:?}"),
        }
        hub.route(
            desktop_id,
            C::ComputerNotesSaved {
                request_id: phone_id,
                workdir: "/proj".into(),
                error: None,
            },
        );
        assert!(matches!(
            phone_rx.try_recv().unwrap(),
            S::ProjectNotesSaved { error: None, .. }
        ));
    }

    #[test]
    fn rule_requests_reach_only_computers_that_understand_them() {
        use sc_core::protocol::ComputerCapabilities;
        use sc_core::rules::RuleOp;
        let mut hub = Hub::default();
        let peer = |hub: &mut Hub| {
            let (tx, rx) = mpsc::channel(16);
            let id = Uuid::new_v4();
            hub.peers.insert(
                id,
                Peer {
                    tx,
                    watching: false,
                    opened: Default::default(),
                },
            );
            (id, rx)
        };
        let (desktop, mut desktop_rx) = peer(&mut hub);
        let (phone, mut phone_rx) = peer(&mut hub);
        let computer_id = Uuid::new_v4();
        let tag = Uuid::new_v4();
        let ask = || C::ComputerRules {
            computer_id,
            id: tag,
            op: RuleOp::Globals,
        };
        let register = |rules| C::RegisterComputer {
            computer_id,
            name: "PC".into(),
            capabilities: ComputerCapabilities {
                rules,
                ..Default::default()
            },
        };
        let refusal = |rx: &mut mpsc::Receiver<S>| match rx.try_recv().unwrap() {
            S::Rules {
                id,
                computer_id: from,
                reply: RuleReply::Error { message, .. },
            } => {
                assert_eq!((id, from), (tag, Some(computer_id)));
                message
            }
            other => panic!("unexpected phone message: {other:?}"),
        };

        hub.route(phone, ask());
        assert_eq!(refusal(&mut phone_rx), "Computer offline");
        hub.route(desktop, register(false));
        hub.route(phone, ask());
        assert_eq!(refusal(&mut phone_rx), sc_core::rules::UPDATE_COMPUTER);
        assert!(desktop_rx.try_recv().is_err());

        hub.route(desktop, register(true));
        hub.route(phone, ask());
        assert!(matches!(
            desktop_rx.try_recv().unwrap(),
            S::ComputerRules { request_id, id, op: RuleOp::Globals }
                if request_id == phone && id == tag
        ));
        hub.route(
            desktop,
            C::ComputerRulesReply {
                request_id: phone,
                id: tag,
                reply: RuleReply::Done,
            },
        );
        assert!(matches!(
            phone_rx.try_recv().unwrap(),
            S::Rules { id, computer_id: Some(from), reply: RuleReply::Done }
                if id == tag && from == computer_id
        ));
        // Bara datorn själv får svara.
        hub.route(
            phone,
            C::ComputerRulesReply {
                request_id: phone,
                id: tag,
                reply: RuleReply::Done,
            },
        );
        assert!(phone_rx.try_recv().is_err());
    }
}

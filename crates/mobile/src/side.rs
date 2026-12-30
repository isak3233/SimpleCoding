use crate::chat::Chat;
use sc_core::{
    AgentEvent as E, RunStatus,
    protocol::{ClientMsg, RunSpec, ServerMsg, SessionInfo},
    side::{self, side_id},
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use uuid::Uuid;

// The trailing timestamp defaults to zero for saved two-element replies.
#[derive(Serialize, Deserialize)]
pub struct Reply(pub u64, pub String, #[serde(default)] pub i64);

#[derive(Default, Serialize, Deserialize)]
pub struct Side {
    pub working: bool,
    /// Anteckningen som besvaras nu, och de senaste med sina svar.
    #[serde(default)]
    note: String,
    #[serde(default)]
    earlier: VecDeque<(String, String)>,
    seq: u64,
    text: String,
    denied: bool,
    #[serde(default)]
    command: bool,
    pub replies: Vec<Reply>,
    #[serde(default)]
    first_at: Option<i64>,
    // Only messages saved by versions before daemon-side forwarding.
    pending: VecDeque<String>,
    main_seq: u64,
    #[serde(skip)]
    sending: bool,
}

impl Side {
    pub fn start(&mut self, c: &Chat, note: &str) -> ClientMsg {
        let s = &c.info;
        let chat = c.items.iter().filter(|i| i.tool.is_none()).filter_map(|i| {
            if i.label.starts_with("You") {
                Some((side::USER, i.text.as_str()))
            } else {
                (i.label == s.provider.label()).then_some((side::MAIN_AGENT, i.text.as_str()))
            }
        });
        let earlier = self
            .earlier
            .iter()
            .flat_map(|(note, reply)| [(side::TO_SIDE, note.as_str()), (side::SIDE, reply)]);
        let lines: Vec<_> = chat.chain(earlier).collect();
        let context = side::context(s.provider, lines.into_iter());
        self.note = note.trim().into();
        self.working = true;
        self.main_seq = self.main_seq.max(c.seq);
        self.text.clear();
        self.first_at = None;
        self.denied = false;
        self.command = false;
        ClientMsg::Start {
            run: RunSpec {
                session_id: side_id(s.session_id),
                provider: s.provider,
                model: side::model(s.provider),
                workdir: s.workdir.clone(),
                prompt: side::prompt(&s.workdir, &s.title, &context, note),
                resume: None,
                yolo: false,
                delegation: false,
                effort: Some(side::EFFORT.into()),
                instructions: None,
                continue_on_reset: None,
                edits_only: true,
                hidden: true,
                mode: Default::default(),
                images: Vec::new(),
                attachments: Vec::new(),
                account: None,
            },
        }
    }

    // Replay acknowledgements before asking Sessions whether it is safe to retry.
    pub fn reconnect(&mut self, main: Uuid) -> Vec<ClientMsg> {
        self.sending = false;
        let mut requests = vec![];
        if !self.pending.is_empty() || self.working {
            requests.push(ClientMsg::Attach {
                session_id: main,
                after_seq: self.main_seq,
            });
        }
        if self.working {
            requests.push(ClientMsg::Attach {
                session_id: side_id(main),
                after_seq: self.seq,
            });
        }
        requests
    }

    pub fn next(
        &mut self,
        info: &SessionInfo,
        workflow: Option<String>,
        workflow_text: Option<String>,
    ) -> Option<ClientMsg> {
        if self.sending || info.running || self.main_seq < info.last_seq {
            return None;
        }
        let prompt = self.pending.front()?.clone();
        self.sending = true;
        Some(Chat::new(info.clone(), workflow, workflow_text).start(prompt))
    }

    pub fn observe_main(&mut self, seq: u64, msg: &ServerMsg) -> bool {
        if seq <= self.main_seq {
            return false;
        }
        self.main_seq = seq;
        if let ServerMsg::Event {
            event: E::User { text, .. },
            ..
        } = msg
            && self.pending.front() == Some(text)
        {
            self.pending.pop_front();
            self.sending = false;
            return true;
        }
        if let ServerMsg::Done { at, .. } = msg
            && !self.pending.is_empty()
        {
            if self.sending {
                self.sending = false;
                self.pending.pop_front();
                self.replies.push(Reply(
                    seq,
                    "Could not forward the message to the main agent.".into(),
                    *at,
                ));
            }
            return true;
        }
        false
    }

    pub fn observe_side(&mut self, seq: u64, msg: &ServerMsg) -> bool {
        if !self.working || seq <= self.seq {
            return false;
        }
        self.seq = seq;
        match msg {
            ServerMsg::Event { event, at, .. } => match event {
                E::TextDelta { text } => {
                    self.first_at.get_or_insert(*at);
                    self.text.push_str(text)
                }
                E::Text { text } => {
                    self.first_at.get_or_insert(*at);
                    self.text.clone_from(text)
                }
                E::ToolCall { name, .. } => {
                    self.command = name == "Bash";
                    self.first_at = None;
                    self.text.clear()
                }
                E::ToolResult {
                    is_error: true,
                    output,
                    ..
                } if side::permission_denied(output) && !self.command => self.denied = true,
                E::Error { message, .. } => {
                    self.first_at = Some(*at);
                    self.text = format!("Side agent error: {message}")
                }
                _ => {}
            },
            ServerMsg::Done { status, at, .. } => {
                self.working = false;
                let reply = side::split_reply(&self.text);
                let at = self.first_at.take().unwrap_or(*at);
                self.text.clear();
                // VM forwarding is performed by the daemon, including during replay.
                let mut shown = reply.shown;
                if shown.is_empty() {
                    shown = if *status == RunStatus::Done {
                        "Note processed.".into()
                    } else {
                        format!("Side agent stopped ({}).", status.label())
                    };
                }
                if self.denied {
                    shown.push_str(&format!(
                        "\n\nThe side agent could not write {}.",
                        side::FILES
                    ));
                }
                self.earlier
                    .push_back((std::mem::take(&mut self.note), shown.clone()));
                if self.earlier.len() > 10 {
                    self.earlier.pop_front();
                }
                self.replies.push(Reply(self.main_seq, shown, at));
                return true;
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_replay_and_resume() {
        let mut c = Chat::new(
            crate::session("/repo", 0, "", true),
            Some("leader".into()),
            Some(sc_core::workflow_text::LEADER.into()),
        );
        let id = c.info.session_id;
        c.apply(ServerMsg::Event {
            at: 0,
            session_id: id,
            seq: 1,
            event: E::User {
                sender: None,
                during_work: false,
                text: "recent".into(),
            },
        });
        let mut side = Side::default();
        let ClientMsg::Start { run } = side.start(&c, "note") else {
            panic!()
        };
        assert!(run.edits_only && !run.yolo && !run.delegation);
        assert_eq!(run.model.as_deref(), Some("sonnet"));
        assert_eq!(run.session_id, side_id(id));
        assert!(
            run.prompt.contains("User: recent") && run.prompt.contains("You are the side agent")
        );
        for (seq, event) in [
            (
                1,
                E::Started {
                    conversation_id: "next".into(),
                },
            ),
            (
                2,
                E::Text {
                    text: "Saved.\nTASK: fix it".into(),
                },
            ),
        ] {
            side.observe_side(
                seq,
                &ServerMsg::Event {
                    at: 123,
                    session_id: run.session_id,
                    seq,
                    event,
                },
            );
        }
        let done = ServerMsg::Done {
            at: 456,
            session_id: run.session_id,
            seq: 3,
            status: RunStatus::Done,
        };
        assert!(side.observe_side(3, &done));
        assert!(!side.observe_side(3, &done));
        assert_eq!(side.replies[0].1, "Saved.");
        assert_eq!(side.replies[0].2, 123);
        let old: Reply = serde_json::from_str(r#"[1,"old"]"#).unwrap();
        assert_eq!(old.2, 0);
        assert!(side.next(&c.info, Some("leader".into()), None).is_none());
        let mut side: Side = serde_json::from_slice(&serde_json::to_vec(&side).unwrap()).unwrap();
        assert!(side.reconnect(id).is_empty());
        c.info.running = false;
        assert!(side.next(&c.info, Some("leader".into()), None).is_none());
        let ClientMsg::Start { run } = side.start(&c, "more") else {
            panic!()
        };
        assert_eq!(run.resume, None);
        assert!(run.prompt.contains("User to you: note\n\nYou: Saved."));
    }

    #[test]
    fn daemon_forwards_when_idle_and_permission_denied_note() {
        let mut c = Chat::new(crate::session("/repo", 1, "", false), None, None);
        c.info.running = false;
        c.info.last_seq = 0;
        let mut side = Side::default();
        let ClientMsg::Start { run } = side.start(&c, "fix typo") else {
            panic!()
        };
        assert_eq!(run.model, None);
        assert!(run.edits_only);
        side.observe_side(
            1,
            &ServerMsg::Event {
                at: 0,
                session_id: run.session_id,
                seq: 1,
                event: E::ToolResult {
                    id: "t1".into(),
                    output: "Permission denied writing FIXES.md".into(),
                    is_error: true,
                },
            },
        );
        side.observe_side(
            2,
            &ServerMsg::Event {
                at: 0,
                session_id: run.session_id,
                seq: 2,
                event: E::Text {
                    text: "Could not write file.\nTO_AGENT: Update typo in README.".into(),
                },
            },
        );
        assert!(side.observe_side(
            3,
            &ServerMsg::Done {
                at: 456,
                session_id: run.session_id,
                seq: 3,
                status: RunStatus::Done,
            },
        ));
        assert!(side.replies[0].1.contains(side::FILES));
        assert!(side.next(&c.info, None, None).is_none());
    }
}

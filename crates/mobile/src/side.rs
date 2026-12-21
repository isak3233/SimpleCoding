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
    resume: Option<String>,
    seq: u64,
    text: String,
    denied: bool,
    pub replies: Vec<Reply>,
    #[serde(default)]
    first_at: Option<i64>,
    pending: VecDeque<String>,
    main_seq: u64,
    #[serde(skip)]
    sending: bool,
}

impl Side {
    pub fn start(&mut self, c: &Chat, note: &str) -> ClientMsg {
        let s = &c.info;
        let mut recent: Vec<_> = c
            .items
            .iter()
            .rev()
            .filter(|i| i.tool.is_none() && (i.label == "You" || i.label == s.provider.label()))
            .take(6)
            .map(|i| {
                let who = if i.label == "You" {
                    "User"
                } else {
                    "Main agent"
                };
                let body: String = i.text.chars().take(400).collect();
                format!("{who}: {}", body.trim())
            })
            .collect();
        recent.reverse();
        self.working = true;
        self.main_seq = self.main_seq.max(c.seq);
        self.text.clear();
        self.first_at = None;
        self.denied = false;
        ClientMsg::Start {
            run: RunSpec {
                session_id: side_id(s.session_id),
                provider: s.provider,
                model: side::model(s.provider),
                workdir: s.workdir.clone(),
                prompt: side::project_prompt(
                    &s.workdir,
                    &s.title,
                    &recent.join("\n"),
                    note,
                    self.resume.is_none(),
                ),
                resume: self.resume.clone(),
                yolo: false,
                delegation: false,
                effort: Some("low".into()),
                instructions: None,
                edits_only: true,
                hidden: true,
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

    pub fn next(&mut self, info: &SessionInfo, leader: bool) -> Option<ClientMsg> {
        if self.sending || info.running || self.main_seq < info.last_seq {
            return None;
        }
        let prompt = self.pending.front()?.clone();
        self.sending = true;
        Some(Chat::new(info.clone(), leader).start(prompt))
    }

    pub fn observe_main(&mut self, seq: u64, msg: &ServerMsg) -> bool {
        if seq <= self.main_seq {
            return false;
        }
        self.main_seq = seq;
        if let ServerMsg::Event {
            event: E::User { text },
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
                E::Started { conversation_id } if !conversation_id.is_empty() => {
                    self.resume = Some(conversation_id.clone())
                }
                E::TextDelta { text } => {
                    self.first_at.get_or_insert(*at);
                    self.text.push_str(text)
                }
                E::Text { text } => {
                    self.first_at.get_or_insert(*at);
                    self.text.clone_from(text)
                }
                E::ToolCall { .. } => {
                    self.first_at = None;
                    self.text.clear()
                }
                E::ToolResult {
                    is_error: true,
                    output,
                    ..
                } if side::permission_denied(output) => self.denied = true,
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
                if reply.has_message() && *status == RunStatus::Done {
                    self.pending.push_back(side::to_main(&reply));
                }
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
        let mut c = Chat::new(crate::session("/repo", 0, "", true), true);
        let id = c.info.session_id;
        c.apply(ServerMsg::Event {
            at: 0,
            session_id: id,
            seq: 1,
            event: E::User {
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
        assert!(side.next(&c.info, true).is_none());
        let mut side: Side = serde_json::from_slice(&serde_json::to_vec(&side).unwrap()).unwrap();
        assert_eq!(
            side.reconnect(id),
            [ClientMsg::Attach {
                session_id: id,
                after_seq: 1
            }]
        );
        c.info.running = false;
        let ClientMsg::Start { run } = side.next(&c.info, true).unwrap() else {
            panic!()
        };
        assert!(run.prompt.contains("fix it") && !run.edits_only);
        assert!(side.next(&c.info, true).is_none());
        side.observe_main(
            2,
            &ServerMsg::Event {
                at: 0,
                session_id: id,
                seq: 2,
                event: E::User { text: run.prompt },
            },
        );
        assert!(side.next(&c.info, true).is_none());
        let ClientMsg::Start { run } = side.start(&c, "more") else {
            panic!()
        };
        assert_eq!(run.resume.as_deref(), Some("next"));
        assert!(!run.prompt.contains("You are the side agent"));
    }

    #[test]
    fn immediate_forward_when_idle_and_permission_denied_note() {
        let mut c = Chat::new(crate::session("/repo", 1, "", false), false);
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
        let ClientMsg::Start { run: forwarded } = side.next(&c.info, false).unwrap() else {
            panic!()
        };
        assert!(forwarded.prompt.contains("Update typo in README."));
        assert!(!forwarded.edits_only);
    }
}

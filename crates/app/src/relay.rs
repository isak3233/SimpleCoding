//! Desktop policy and wire conversion. A phone request never contains a RunSpec.
use crate::chat::Transcript;
use sc_adapters::process::RunOutput;
use sc_core::{
    Role, RunStatus, Session, Target,
    protocol::{ClientMsg, HistoryItem, RunSpec, ServerMsg, SessionInfo},
};
use sc_store::Store;
use std::collections::HashMap;
use uuid::Uuid;

pub fn registration(store: &Store) -> sc_store::Result<ClientMsg> {
    let computer_id = match store
        .meta("computer_id")?
        .and_then(|v| Uuid::parse_str(&v).ok())
    {
        Some(id) => id,
        None => {
            let id = Uuid::new_v4();
            store.set_meta("computer_id", &id.to_string())?;
            id
        }
    };
    let name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .and_then(|v| String::from_utf8(v.stdout).ok())
        })
        .unwrap_or_else(|| "Computer".into());
    Ok(ClientMsg::RegisterComputer {
        computer_id,
        name: name.trim().into(),
    })
}

fn visible(s: &Session) -> bool {
    s.target == Target::Local && !s.archived
}
pub fn sessions(all: &[Session]) -> Vec<SessionInfo> {
    // Store and App both keep newest first.
    all.iter()
        .filter(|s| visible(s))
        .take(200)
        .map(|s| SessionInfo {
            session_id: s.id,
            workdir: s.workdir.clone(),
            provider: s.leader,
            model: s.model.clone(),
            title: s.title.clone(),
            updated_at: s.updated_at / 1000,
            running: s.status == RunStatus::Running,
            last_seq: 0,
            conversation_id: None,
            yolo: false,
        })
        .collect()
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Open,
    Send(String),
    Cancel,
}
pub fn request(msg: ServerMsg) -> Option<(Uuid, Uuid, Action)> {
    Some(match msg {
        ServerMsg::ComputerOpen {
            request_id,
            session_id,
        } => (request_id, session_id, Action::Open),
        ServerMsg::ComputerSend {
            request_id,
            session_id,
            text,
        } => (request_id, session_id, Action::Send(text.trim().to_owned())),
        ServerMsg::ComputerCancel {
            request_id,
            session_id,
        } => (request_id, session_id, Action::Cancel),
        _ => return None,
    })
}
pub fn validate(session: Option<&Session>, action: &Action) -> Result<(), &'static str> {
    if !session.is_some_and(visible) {
        return Err("Unknown local chat");
    }
    if matches!(action,Action::Send(text) if text.trim().is_empty()) {
        return Err("Empty message");
    }
    Ok(())
}
pub fn history(request_id: Uuid, s: &Session, t: &Transcript) -> ClientMsg {
    let items = t
        .items
        .iter()
        .map(|i| {
            let m = &i.msg;
            let label = match m.role {
                Role::User => "You",
                Role::Assistant if m.title.is_empty() => s.leader.label(),
                _ if m.title.is_empty() => m.role.id(),
                _ => &m.title,
            };
            HistoryItem {
                role: m.role,
                label: label.into(),
                at: m.created_at / 1000,
                streaming: i.open,
                text: if m.role == Role::Tool {
                    m.body
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(160)
                        .collect()
                } else {
                    m.body.clone()
                },
            }
        })
        .collect();
    ClientMsg::ComputerHistory {
        request_id,
        session_id: s.id,
        items,
    }
}

#[derive(Default)]
pub struct Relay {
    pub advertised: Option<Vec<SessionInfo>>,
    seq: HashMap<Uuid, u64>,
}
impl Relay {
    pub fn watch(&mut self, id: Uuid) {
        self.seq.entry(id).or_default();
    }
    pub fn close(&mut self, id: Uuid) {
        self.seq.remove(&id);
    }
    pub fn output(&mut self, session_id: Uuid, out: &RunOutput) -> Option<ClientMsg> {
        let n = self.seq.get_mut(&session_id)?;
        *n += 1;
        let seq = *n;
        Some(match out {
            RunOutput::Event(event) => ClientMsg::ComputerEvent {
                session_id,
                seq,
                at: sc_core::now(),
                event: event.clone(),
            },
            RunOutput::Exit(status) => ClientMsg::ComputerDone {
                session_id,
                seq,
                status: *status,
            },
        })
    }
}

pub fn turn(session: &Session, prompt: String, instructions: String) -> RunSpec {
    RunSpec {
        session_id: session.id,
        provider: session.leader,
        model: session.model.clone(),
        workdir: session.workdir.clone(),
        prompt,
        resume: session.conversation_id.clone(),
        yolo: session.yolo,
        delegation: true,
        effort: session.effort.clone(),
        instructions: Some(instructions),
        edits_only: false,
        hidden: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::{Project, Provider};
    #[test]
    fn only_existing_visible_local_chats_accept_text() {
        let mut s = Session::new(&Project::new(".", Target::Local), Provider::Claude);
        let send = Action::Send("hello".into());
        assert!(validate(None, &send).is_err());
        assert!(validate(Some(&s), &send).is_ok());
        assert!(validate(Some(&s), &Action::Send(" ".into())).is_err());
        s.archived = true;
        assert!(validate(Some(&s), &Action::Open).is_err());
        s.archived = false;
        s.target = Target::Remote { name: "VM".into() };
        assert!(validate(Some(&s), &send).is_err());
        assert!(validate(Some(&s), &Action::Cancel).is_err());
    }

    #[test]
    fn registration_is_stable_and_history_preserves_labels_and_times() {
        let db = Store::in_memory().unwrap();
        assert_eq!(registration(&db).unwrap(), registration(&db).unwrap());
        let s = Session::new(&Project::new(".", Target::Local), Provider::Claude);
        let mut t = Transcript::new(s.id);
        let first = t.prompt(None, "Hello");
        t.add(Role::Assistant, "", "Hi");
        t.add(Role::Tool, "Read", "file.rs\ncontents");
        let ClientMsg::ComputerHistory { items, .. } = history(Uuid::new_v4(), &s, &t) else {
            panic!()
        };
        assert_eq!(items[0].at, first.created_at / 1000);
        assert_eq!(items[0].label, "You");
        assert_eq!(items[1].label, s.leader.label());
        assert_eq!(items[2].text, "file.rs");
    }

    #[test]
    fn local_output_only_streams_while_watched() {
        let id = Uuid::new_v4();
        let out = RunOutput::Exit(RunStatus::Done);
        let mut r = Relay::default();
        assert!(r.output(id, &out).is_none());
        r.watch(id);
        assert!(matches!(
            r.output(id, &out),
            Some(ClientMsg::ComputerDone { seq: 1, .. })
        ));
        r.close(id);
        assert!(r.output(id, &out).is_none());
    }
}

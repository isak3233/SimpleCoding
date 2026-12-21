//! Desktop policy and wire conversion. A phone request never contains a RunSpec.
use crate::chat::Transcript;
use sc_adapters::process::RunOutput;
use sc_core::{
    Project, Provider, Role, RunStatus, Session, Target,
    protocol::{ClientMsg, HistoryItem, RunSpec, ServerMsg, SessionInfo},
    protocol::{
        ComputerCapabilities, ComputerProject, ComputerProvider, ComputerWorkflow, NewComputerChat,
    },
};
use sc_store::Store;
use std::collections::HashMap;
use uuid::Uuid;

pub fn capabilities(
    projects: &[Project],
    catalog: &sc_core::models::Catalog,
    allow_yolo: bool,
) -> ComputerCapabilities {
    let workflows = |list: Vec<crate::workflow::Workflow>| {
        list.into_iter()
            .map(|w| ComputerWorkflow {
                id: w.id,
                name: w.name,
            })
            .collect()
    };
    ComputerCapabilities {
        projects: projects
            .iter()
            .filter(|p| p.target == Target::Local)
            .map(|p| ComputerProject {
                project_id: p.id,
                name: p.name.clone(),
                path: p.path.clone(),
                workflows: workflows(crate::workflow::list(None, Some(p.path.as_ref()))),
            })
            .collect(),
        providers: Provider::ALL
            .into_iter()
            .map(|provider| {
                let (models, model_names) = catalog.get(provider).iter().cloned().unzip();
                ComputerProvider {
                    provider,
                    installed: sc_adapters::discover::is_installed(provider.program()),
                    models,
                    model_names,
                }
            })
            .collect(),
        workflows: workflows(crate::workflow::list(
            crate::workflow::global_dir().as_deref(),
            None,
        )),
        allow_yolo,
    }
}

// Recheck the live catalog before accepting a possibly stale phone form.
// Store::project also returns tombstones, so use the active project list.
pub fn prepare_session(
    store: &Store,
    advertised: &ComputerCapabilities,
    catalog: &sc_core::models::Catalog,
    allow_yolo: bool,
    chat: &NewComputerChat,
) -> Result<Session, &'static str> {
    let project = store
        .projects()
        .map_err(|_| "Cannot read projects")?
        .into_iter()
        .find(|p| p.id == chat.project_id && p.target == Target::Local)
        .ok_or("Unknown local project")?;
    let current = capabilities(std::slice::from_ref(&project), catalog, allow_yolo);
    let session = new_session(Some(&project), &current, chat)?;
    if !advertised
        .projects
        .iter()
        .any(|p| p.project_id == project.id && p.path == project.path)
        || !advertised
            .providers
            .iter()
            .any(|p| p.provider == chat.provider && p.installed)
    {
        return Err("Computer options changed. Choose the project and agent again.");
    }
    Ok(session)
}

fn new_session(
    project: Option<&Project>,
    caps: &ComputerCapabilities,
    chat: &NewComputerChat,
) -> Result<Session, &'static str> {
    let project = project
        .filter(|p| p.target == Target::Local && p.id == chat.project_id)
        .ok_or("Unknown local project")?;
    let advertised = caps
        .projects
        .iter()
        .find(|p| p.project_id == project.id && p.path == project.path)
        .ok_or("Project changed")?;
    if !caps
        .providers
        .iter()
        .any(|p| p.provider == chat.provider && p.installed)
    {
        return Err("Agent is not installed");
    }
    if chat.text.trim().is_empty() {
        return Err("Empty message");
    }
    if chat.yolo && !caps.allow_yolo {
        return Err("Turn on 'Allow Full access from the phone' on the computer");
    }
    if let Some(id) = &chat.workflow
        && !caps
            .workflows
            .iter()
            .chain(&advertised.workflows)
            .any(|w| w.id == *id)
    {
        return Err("Unknown workflow");
    }
    if let Some(level) = &chat.effort
        && !sc_adapters::efforts(chat.provider).contains(&level.as_str())
    {
        return Err("Invalid effort");
    }
    let mut session = Session::new(project, chat.provider);
    if let Some(raw) = &chat.model {
        let model = raw.trim();
        if model.is_empty()
            || model.chars().count() > 100
            || raw.chars().any(char::is_control)
            || model.starts_with('-')
        {
            return Err("Invalid model ID");
        }
        session.model = Some(model.into());
    }
    session.workflow = chat.workflow.clone();
    session.effort = chat.effort.clone();
    session.yolo = chat.yolo;
    Ok(session)
}

pub fn registration(
    store: &Store,
    capabilities: ComputerCapabilities,
) -> sc_store::Result<ClientMsg> {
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
        capabilities,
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
            needs_approval: false,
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
    Open { helpers: bool },
    Enqueue(String, sc_core::queue::Source),
    Remove(Uuid),
    SendNow(Uuid),
    Answer(sc_core::ApprovalAnswer),
    Send(String),
    Cancel,
}
pub fn request(msg: ServerMsg) -> Option<(Uuid, Uuid, Action)> {
    Some(match msg {
        ServerMsg::ComputerOpen {
            helpers,
            request_id,
            session_id,
        } => (request_id, session_id, Action::Open { helpers }),
        ServerMsg::ComputerQueueAdd {
            request_id,
            session_id,
            text,
            source,
        } => (request_id, session_id, Action::Enqueue(text, source)),
        ServerMsg::ComputerQueueRemove {
            request_id,
            session_id,
            id,
        } => (request_id, session_id, Action::Remove(id)),
        ServerMsg::ComputerQueueSendNow {
            request_id,
            session_id,
            id,
        } => (request_id, session_id, Action::SendNow(id)),
        ServerMsg::ComputerApprovalAnswer {
            request_id,
            session_id,
            answer,
        } => (request_id, session_id, Action::Answer(answer)),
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
                Role::User if m.title.is_empty() => "You",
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
        approvals: Box::new(t.approvals.clone()),
        request_id,
        session_id: s.id,
        items,
    }
}

#[derive(Default)]
pub struct Relay {
    pub capabilities: Option<ComputerCapabilities>,
    pub checked: Option<std::time::Instant>,
    pub advertised: Option<Vec<SessionInfo>>,
    seq: HashMap<Uuid, u64>,
    sent_tasks: HashMap<Uuid, HashMap<Uuid, i64>>,
}
impl Relay {
    pub fn watching(&self, id: Uuid) -> bool {
        self.seq.contains_key(&id)
    }
    pub fn watch(&mut self, id: Uuid) {
        self.seq.entry(id).or_default();
    }
    pub fn close(&mut self, id: Uuid) {
        self.seq.remove(&id);
        self.sent_tasks.remove(&id);
    }

    pub fn watch_tasks(&mut self, id: Uuid) {
        // A second phone needs the full snapshot too.
        self.sent_tasks.insert(id, HashMap::new());
    }

    pub fn task_updates(&mut self, store: &Store) -> Vec<ClientMsg> {
        let mut updates = Vec::new();
        for (&id, sent) in &mut self.sent_tasks {
            if !store
                .session(id)
                .ok()
                .flatten()
                .as_ref()
                .is_some_and(visible)
            {
                continue;
            }
            for task in store.tasks(id).unwrap_or_default() {
                if sent.insert(task.id, task.updated_at) != Some(task.updated_at) {
                    updates.push(ClientMsg::ComputerTask { task });
                }
            }
        }
        updates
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
    #[test]
    fn phone_creation_policy() {
        let mut p = Project::new(".", Target::Local);
        let mut caps = ComputerCapabilities {
            projects: vec![ComputerProject {
                project_id: p.id,
                path: p.path.clone(),
                name: p.name.clone(),
                workflows: vec![],
            }],
            providers: vec![ComputerProvider {
                provider: Provider::Claude,
                installed: true,
                models: vec![],
                model_names: vec![],
            }],
            workflows: vec![ComputerWorkflow {
                id: "leader".into(),
                name: "Leader".into(),
            }],
            ..Default::default()
        };
        let mut chat = NewComputerChat {
            project_id: p.id,
            provider: Provider::Claude,
            model: Some(" custom ".into()),
            workflow: Some("leader".into()),
            effort: None,
            yolo: true,
            text: "hello".into(),
        };
        assert!(
            new_session(Some(&p), &caps, &chat)
                .unwrap_err()
                .contains("Allow Full access")
        );
        caps.allow_yolo = true;
        let s = new_session(Some(&p), &caps, &chat).unwrap();
        assert!(s.yolo);
        assert_eq!(s.model.as_deref(), Some("custom"));
        assert_eq!(s.workflow, chat.workflow);
        let db = Store::in_memory().unwrap();
        db.upsert_project(&p).unwrap();
        db.delete_project(p.id).unwrap();
        assert_eq!(
            prepare_session(&db, &caps, &Default::default(), true, &chat),
            Err("Unknown local project")
        );
        assert!(new_session(None, &caps, &chat).is_err());
        p.target = Target::Remote { name: "VM".into() };
        assert!(new_session(Some(&p), &caps, &chat).is_err());
        p.target = Target::Local;
        for model in ["x".repeat(101), "x\n".into(), " ".into(), "--flag".into()] {
            chat.model = Some(model);
            assert!(new_session(Some(&p), &caps, &chat).is_err());
        }
        chat.model = None;
        chat.workflow = Some("unknown".into());
        assert!(new_session(Some(&p), &caps, &chat).is_err());
        chat.workflow = None;
        assert!(new_session(Some(&p), &caps, &chat).is_ok());
        caps.providers[0].installed = false;
        assert!(new_session(Some(&p), &caps, &chat).is_err());
        chat.provider = Provider::Codex;
        assert!(new_session(Some(&p), &caps, &chat).is_err());
    }
    #[test]
    fn task_snapshots_follow_open_chats_and_replay_on_reopen() {
        let db = Store::in_memory().unwrap();
        let project = Project::new(".", Target::Local);
        let s = Session::new(&project, Provider::Claude);
        db.upsert_project(&project).unwrap();
        db.upsert_session(&s).unwrap();
        let mut task = sc_core::Task {
            id: Uuid::new_v4(),
            session_id: s.id,
            provider: Provider::Codex,
            model: None,
            prompt: "Check search".into(),
            workdir: ".".into(),
            worktree: None,
            status: RunStatus::Running,
            result: String::new(),
            log: "Tool: Read search.rs".into(),
            created_at: 1,
            updated_at: 1,
        };
        db.upsert_task(&task).unwrap();
        let mut relay = Relay::default();
        relay.watch(s.id);
        assert!(relay.task_updates(&db).is_empty());
        relay.watch_tasks(s.id);
        assert_eq!(
            relay.task_updates(&db),
            [ClientMsg::ComputerTask { task: task.clone() }]
        );
        assert!(relay.task_updates(&db).is_empty());
        task.status = RunStatus::Done;
        task.updated_at += 1;
        db.upsert_task(&task).unwrap();
        assert_eq!(
            relay.task_updates(&db),
            [ClientMsg::ComputerTask { task: task.clone() }]
        );
        relay.watch_tasks(s.id);
        assert_eq!(relay.task_updates(&db).len(), 1);
        relay.close(s.id);
        task.updated_at += 1;
        db.upsert_task(&task).unwrap();
        assert!(relay.task_updates(&db).is_empty());
    }

    #[test]
    fn only_existing_visible_local_chats_accept_text() {
        let mut s = Session::new(&Project::new(".", Target::Local), Provider::Claude);
        let send = Action::Send("hello".into());
        assert!(validate(None, &send).is_err());
        assert!(validate(Some(&s), &send).is_ok());
        assert!(validate(Some(&s), &Action::Send(" ".into())).is_err());
        s.archived = true;
        assert!(validate(Some(&s), &Action::Open { helpers: true }).is_err());
        s.archived = false;
        s.target = Target::Remote { name: "VM".into() };
        assert!(validate(Some(&s), &send).is_err());
        assert!(validate(Some(&s), &Action::Cancel).is_err());
    }

    #[test]
    fn registration_is_stable_and_history_preserves_labels_and_times() {
        let db = Store::in_memory().unwrap();
        assert_eq!(
            registration(&db, Default::default()).unwrap(),
            registration(&db, Default::default()).unwrap()
        );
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
    fn approval_survives_computer_history_and_phone_answer() {
        let s = Session::new(&Project::new(".", Target::Local), Provider::Claude);
        let mut t = Transcript::new(s.id);
        let r = sc_core::ApprovalRequest {
            id: "req".into(),
            session_id: s.id,
            tool: "Bash".into(),
            summary: "gh --version".into(),
            input_json: r#"{"command":"gh --version"}"#.into(),
            created_at: 123,
        };
        t.apply(&sc_core::AgentEvent::ApprovalRequested { request: r.clone() });
        let request_id = Uuid::new_v4();
        let ClientMsg::ComputerHistory { approvals, .. } = history(request_id, &s, &t) else {
            panic!()
        };
        assert_eq!(approvals.card(), Some((&r, "")));
        let answer = sc_core::ApprovalAnswer::new(r.id.clone(), false, true);
        assert!(!answer.always_for_chat);
        assert_eq!(
            request(ServerMsg::ComputerApprovalAnswer {
                session_id: s.id,
                request_id,
                answer: answer.clone()
            }),
            Some((request_id, s.id, Action::Answer(answer.clone())))
        );
        t.apply(&sc_core::AgentEvent::ApprovalResolved {
            request: Box::new(r),
            answer,
            by: "Phone".into(),
            at: 124,
        });
        assert!(t.approvals.card().unwrap().1.starts_with("Denied · Phone"));
        t.prompt(None, "next turn");
        assert!(t.approvals.card().is_none());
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

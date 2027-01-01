//! Desktop policy and wire conversion. A phone request never contains a RunSpec.
use crate::chat::Transcript;
use sc_adapters::process::RunOutput;
use sc_core::chat_link::{check_effort, check_model, configure_session};
use sc_core::{
    Project, Provider, Role, RunMode, RunStatus, Session, Target,
    protocol::{ChatSettings, ClientMsg, HistoryItem, RunSpec, ServerMsg, SessionInfo},
    protocol::{
        ComputerCapabilities, ComputerProject, ComputerProvider, ComputerWorkflow, NewComputerChat,
        WorkflowOp, WorkflowSummary,
    },
};
use sc_store::Store;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const YOLO_OFF: &str = "Turn on 'Allow Full access from the phone' on the computer";
const APPROVALS_OFF: &str = "Turn on 'Approve tools from the phone' on the computer";
pub const WORKFLOWS_OFF: &str = "Editing workflows from the phone is off on this computer";
const NOT_OWNED: &str =
    "This chat was synced from another computer. Send a message in it on this computer first.";
const NOT_IN_HELPER: &str = "Not available in a helper chat";
/// Visas på datorn när telefonens köade meddelanden inte får skickas.
pub const HELD: &str = "A message from the phone is waiting: the chat has Full access. Turn that off, or turn on 'Allow Full access from the phone'.";

/// Lokala projekt som användaren själv lagt till eller använt på den här datorn.
pub fn own_projects(store: &Store) -> sc_store::Result<Vec<Project>> {
    let owned = store.owned_projects()?;
    let mut projects = store.projects()?;
    projects.retain(|p| p.target == Target::Local && owned.contains(&p.id));
    Ok(projects)
}

/// Får telefonens text läggas in i en tur som redan pågår? Annars väntar den i kön, för
/// turen kan köra verktyg som användaren bara godkänt för sina egna meddelanden.
/// `has_allowed`: turen kör något utan att fråga (*Always allow* eller Auto).
pub fn may_inject(run_yolo: bool, has_allowed: bool, allow_approvals: bool) -> bool {
    run_yolo || !has_allowed || allow_approvals
}

pub fn capabilities(
    projects: &[Project],
    catalog: &sc_core::models::Catalog,
    allow_yolo: bool,
    allow_approvals: bool,
    allow_workflows: bool,
    enabled_providers: &[Provider],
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
                standalone: sc_core::is_standalone_project(p.id, &p.target),
            })
            .collect(),
        providers: enabled_providers
            .iter()
            .copied()
            .map(|provider| {
                let (models, model_names) = catalog.get(provider).iter().cloned().unzip();
                ComputerProvider {
                    provider,
                    installed: sc_adapters::discover::is_installed(provider.program()),
                    models,
                    model_names,
                    default_model: None,
                    default_effort: None,
                    model_efforts: if provider == Provider::Antigravity {
                        catalog.antigravity_efforts.clone()
                    } else {
                        Default::default()
                    },
                }
            })
            .collect(),
        workflows: workflows(crate::workflow::list(
            crate::workflow::global_dir().as_deref(),
            None,
        )),
        allow_yolo,
        allow_approvals,
        allow_workflows,
        rules: true,
        allow_rules: false,
        can_delete: true,
        can_configure: true,
        allow_chat_link: true,
    }
}

fn workflow_summaries(dir: &std::path::Path) -> Vec<WorkflowSummary> {
    sc_core::workflows::list_dir(dir, sc_core::workflows::Scope::Global)
        .into_iter()
        .map(|w| WorkflowSummary {
            builtin: sc_core::workflows::is_default(&w.id),
            id: w.id,
            name: w.name,
        })
        .collect()
}

/// Handles a relayed workflow operation against the desktop's global workflows directory.
/// Returns `(reply, mutated)` so callers know when to re-advertise capabilities.
pub fn handle_workflow(
    dir: &std::path::Path,
    allow_workflows: bool,
    request_id: Uuid,
    op: WorkflowOp,
) -> (ClientMsg, bool) {
    sc_core::workflows::ensure_defaults(dir);
    match op {
        WorkflowOp::List => (
            ClientMsg::ComputerWorkflows {
                request_id,
                workflows: workflow_summaries(dir),
            },
            false,
        ),
        WorkflowOp::Read { id } => match sc_core::workflows::read(dir, &id) {
            Ok(content) => (
                ClientMsg::ComputerWorkflowText {
                    request_id,
                    id,
                    content,
                },
                false,
            ),
            Err(message) => (
                ClientMsg::ComputerError {
                    request_id,
                    message,
                },
                false,
            ),
        },
        WorkflowOp::Save { id, name, content } => {
            if !allow_workflows {
                return (
                    ClientMsg::ComputerError {
                        request_id,
                        message: WORKFLOWS_OFF.into(),
                    },
                    false,
                );
            }
            if content.trim().is_empty() {
                return (
                    ClientMsg::ComputerError {
                        request_id,
                        message: "Write some instructions before saving.".into(),
                    },
                    false,
                );
            }
            let target_id = match id {
                Some(existing) => existing,
                None => {
                    let seed = if name.trim().is_empty() {
                        sc_core::workflows::title(&content).unwrap_or_default()
                    } else {
                        name
                    };
                    match sc_core::workflows::unique_id(dir, &seed) {
                        Ok(id) => id,
                        Err(message) => {
                            return (
                                ClientMsg::ComputerError {
                                    request_id,
                                    message,
                                },
                                false,
                            );
                        }
                    }
                }
            };
            match sc_core::workflows::save(
                dir,
                &target_id,
                &content,
                sc_core::workflows::Scope::Global,
            ) {
                Ok(_) => (
                    ClientMsg::ComputerWorkflows {
                        request_id,
                        workflows: workflow_summaries(dir),
                    },
                    true,
                ),
                Err(message) => (
                    ClientMsg::ComputerError {
                        request_id,
                        message,
                    },
                    false,
                ),
            }
        }
        WorkflowOp::Delete { id } => {
            if !allow_workflows {
                return (
                    ClientMsg::ComputerError {
                        request_id,
                        message: WORKFLOWS_OFF.into(),
                    },
                    false,
                );
            }
            match sc_core::workflows::delete(dir, &id) {
                Ok(()) => (
                    ClientMsg::ComputerWorkflows {
                        request_id,
                        workflows: workflow_summaries(dir),
                    },
                    true,
                ),
                Err(message) => (
                    ClientMsg::ComputerError {
                        request_id,
                        message,
                    },
                    false,
                ),
            }
        }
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
    let project = own_projects(store)
        .map_err(|_| "Cannot read projects")?
        .into_iter()
        .find(|p| p.id == chat.project_id)
        .ok_or("Unknown local project")?;
    let current = capabilities(
        std::slice::from_ref(&project),
        catalog,
        allow_yolo,
        advertised.allow_approvals,
        advertised.allow_workflows,
        &Provider::ALL,
    );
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
    if chat.yolo && !caps.allow_yolo {
        return Err(YOLO_OFF);
    }
    if chat.mode == RunMode::Auto && !caps.allow_approvals {
        return Err(APPROVALS_OFF);
    }
    configure_session(
        project,
        chat,
        caps.providers
            .iter()
            .any(|p| p.provider == chat.provider && p.installed),
        chat.workflow.as_ref().is_none_or(|id| {
            caps.workflows
                .iter()
                .chain(&advertised.workflows)
                .any(|w| w.id == *id)
        }),
    )
}

pub fn computer_name() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .ok()
            .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
            .or_else(|| {
                std::process::Command::new("hostname")
                    .output()
                    .ok()
                    .and_then(|v| String::from_utf8(v.stdout).ok())
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Computer".into())
    })
    .clone()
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
    Ok(ClientMsg::RegisterComputer {
        capabilities,
        computer_id,
        name: computer_name(),
    })
}

fn local(s: &Session) -> bool {
    s.target == Target::Local
}
pub fn sessions(all: &[Session], owned: &HashSet<Uuid>) -> Vec<SessionInfo> {
    // Store and App both keep newest first.
    all.iter()
        .filter(|s| local(s) && owned.contains(&s.id))
        .take(200)
        .map(|s| SessionInfo {
            created_by: s.created_by,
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
            yolo: s.yolo,
            mode: s.mode,
            effort: s.effort.clone(),
            workflow: s.workflow.clone(),
            used_model: None,
            used_effort: None,
            continue_on_reset: s.parent.is_none().then_some(s.continue_on_reset),
            wakeup_at: None,
            account: s.account.clone(),
            archived: s.archived,
            archived_at: None,
            helper_total: 0,
            helper_running: 0,
            helper_active: 0,
        })
        .collect()
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Open {
        helpers: bool,
    },
    Enqueue(
        String,
        sc_core::queue::Source,
        Vec<sc_core::protocol::ImageAttachment>,
    ),
    Remove(Uuid),
    SendNow(Uuid),
    Answer(sc_core::ApprovalAnswer),
    Send(String, Vec<sc_core::protocol::ImageAttachment>),
    Cancel,
    Archive(bool),
    Delete,
    Settings(ChatSettings),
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
            attachments,
        } => (
            request_id,
            session_id,
            Action::Enqueue(text, source, attachments),
        ),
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
        } => {
            // Only this computer can make a rule that outlives the request. The message
            // would reach the agent word for word, past the checks for sent text.
            let answer = sc_core::ApprovalAnswer {
                always_for_chat: false,
                message: None,
                ..answer
            };
            (request_id, session_id, Action::Answer(answer))
        }
        ServerMsg::ComputerSend {
            request_id,
            session_id,
            text,
            attachments,
        } => (
            request_id,
            session_id,
            Action::Send(text.trim().to_owned(), attachments),
        ),
        ServerMsg::ComputerCancel {
            request_id,
            session_id,
        } => (request_id, session_id, Action::Cancel),
        ServerMsg::ComputerArchive {
            request_id,
            session_id,
            archived,
        } => (request_id, session_id, Action::Archive(archived)),
        ServerMsg::ComputerDelete {
            request_id,
            session_id,
        } => (request_id, session_id, Action::Delete),
        ServerMsg::ComputerSettings {
            request_id,
            session_id,
            settings,
        } => (request_id, session_id, Action::Settings(settings)),
        _ => return None,
    })
}
/// Everything a phone may do to a chat on this computer. The VM relays the request and
/// could have made it up, so check the computer's own settings every time.
pub fn validate(
    session: Option<&Session>,
    owned: bool,
    running_yolo: bool,
    answers_plan: bool,
    action: &Action,
    config: &sc_core::config::Config,
) -> Result<(), &'static str> {
    let session = session.filter(|s| local(s)).ok_or("Unknown local chat")?;
    if !owned {
        return Err(NOT_OWNED);
    }
    match action {
        Action::Archive(_) | Action::Delete if session.parent.is_some() => Err(NOT_IN_HELPER),
        Action::Settings(s)
            if session.parent.is_some()
                && (s.workflow.is_some() || s.continue_on_reset.is_some()) =>
        {
            Err(NOT_IN_HELPER)
        }
        // Får alltid ändras från telefonen. Slås det på gäller telefonens begränsningar för
        // väckningen, så den får aldrig mer än telefonen får.
        Action::Settings(s)
            if s.continue_on_reset.is_some()
                && *s
                    == (ChatSettings {
                        continue_on_reset: s.continue_on_reset,
                        ..Default::default()
                    }) =>
        {
            Ok(())
        }
        Action::Send(text, attachments) if text.trim().is_empty() && attachments.is_empty() => {
            Err("Empty message")
        }
        Action::Send(..) | Action::Enqueue(..) | Action::SendNow(_)
            if (session.yolo || running_yolo) && !config.allow_phone_yolo =>
        {
            Err(YOLO_OFF)
        }
        // Att stänga av Full access går alltid, och då gäller resten en vanlig chat.
        Action::Settings(s)
            if (s.yolo == Some(true)
                || (s.yolo.is_none() && (session.yolo || running_yolo))
                || (running_yolo && *s != ONLY_YOLO_OFF))
                && !config.allow_phone_yolo =>
        {
            Err(YOLO_OFF)
        }
        Action::Settings(s) if s.mode == Some(RunMode::Auto) && !config.allow_phone_approvals => {
            Err(APPROVALS_OFF)
        }
        Action::Settings(s) => {
            if let Some(model) = s.model.as_deref().filter(|m| !m.is_empty()) {
                check_model(model)?;
            }
            if let Some(level) = s.effort.as_deref().filter(|e| !e.is_empty()) {
                check_effort(session.leader, level)?;
            }
            if s.mode.is_some_and(|m| !session.leader.modes().contains(&m)) {
                return Err("Invalid mode");
            }
            Ok(())
        }
        Action::Answer(a) if a.allow && !config.allow_phone_approvals => Err(APPROVALS_OFF),
        // I en Full access-chat slår en godkänd plan på Full access.
        Action::Answer(a)
            if a.allow
                && answers_plan
                && (session.yolo || running_yolo)
                && !config.allow_phone_yolo =>
        {
            Err(YOLO_OFF)
        }
        _ => Ok(()),
    }
}
/// Chatten som startade en hjälpagent, som datorn känner den.
pub struct Leader<'a> {
    pub session: Option<&'a Session>,
    pub owned: bool,
    pub running_yolo: bool,
}

/// Som `validate`, men en hjälpagents chat får aldrig mer än chatten som startade den:
/// den måste också säga ja.
pub fn validate_chat(
    session: Option<&Session>,
    owned: bool,
    running_yolo: bool,
    leader: Option<Leader>,
    answers_plan: bool,
    action: &Action,
    config: &sc_core::config::Config,
) -> Result<(), &'static str> {
    validate(session, owned, running_yolo, answers_plan, action, config)?;
    if session.is_none_or(|s| s.parent.is_none()) {
        return Ok(());
    }
    let leader = leader.ok_or("Unknown local chat")?;
    // Modell, nivå och läge hör till hjälpagentens egen agent. För ledaren räcker det att
    // veta att något ändras.
    let changed;
    let action = match action {
        Action::Settings(s) if *s != ONLY_YOLO_OFF => {
            changed = Action::Settings(ChatSettings {
                model: Some(String::new()),
                yolo: s.yolo,
                ..Default::default()
            });
            &changed
        }
        other => other,
    };
    validate(
        leader.session,
        leader.owned,
        leader.running_yolo,
        answers_plan,
        action,
        config,
    )
}
const ONLY_YOLO_OFF: ChatSettings = ChatSettings {
    model: None,
    effort: None,
    mode: None,
    workflow: None,
    yolo: Some(false),
    continue_on_reset: None,
};
#[cfg(test)]
pub fn history(request_id: Uuid, s: &Session, t: &Transcript) -> ClientMsg {
    history_with_store(request_id, s, t, None)
}

pub fn history_with_store(
    request_id: Uuid,
    s: &Session,
    t: &Transcript,
    store: Option<&Store>,
) -> ClientMsg {
    let items = t
        .items
        .iter()
        .map(|i| {
            let m = &i.msg;
            let sender = (m.role == Role::User)
                .then(|| sc_core::Sender::resolve(m.sender.as_ref(), &m.body));
            let label = match (&sender, m.role) {
                (Some(sender), _) => sender.heading(m.title == sc_core::queue::DURING_WORK),
                (None, Role::Assistant) if m.title.is_empty() => s.leader.label().into(),
                (None, _) if m.title.is_empty() => m.role.id().into(),
                (None, _) => m.title.clone(),
            };
            let images = if let Some(store) = store
                && matches!(m.role, Role::User | Role::Assistant)
                && let Ok(Some(json)) = store.meta(&format!("msg_images:{}", m.id))
                && let Ok(paths) = serde_json::from_str::<Vec<String>>(&json)
            {
                paths
                    .into_iter()
                    .take(sc_core::attachments::MAX_IMAGES_PER_MESSAGE)
                    .filter_map(|p| {
                        sc_core::attachments::read_image_file(std::path::Path::new(&p)).ok()
                    })
                    .collect()
            } else {
                Vec::new()
            };
            HistoryItem {
                role: m.role,
                label,
                sender,
                at: m.created_at / 1000,
                streaming: i.open,
                text: if m.role == Role::Tool {
                    if sc_core::approval::is_approval(&m.title) {
                        sc_core::approval::compact_text(&m.body, &m.detail)
                    } else {
                        sc_core::tools::one_line_summary(&m.body)
                    }
                } else {
                    m.body.clone()
                },
                images,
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
            if !store.session(id).ok().flatten().as_ref().is_some_and(local) {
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
        // Inte en händelse, och får inte ta ett löpnummer.
        if matches!(out, RunOutput::Delivered(_)) {
            return None;
        }
        let n = self.seq.get_mut(&session_id)?;
        *n += 1;
        let seq = *n;
        Some(match out {
            RunOutput::Delivered(_) => return None,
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
        mode: if session.leader.modes().contains(&session.mode) {
            session.mode
        } else {
            RunMode::Manual
        },
        continue_on_reset: Some(session.continue_on_reset),
        images: Vec::new(),
        attachments: Vec::new(),
        account: session.account.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_delete_from_the_phone_needs_an_owned_local_chat() {
        let project = Project::new(".", Target::Local);
        let session = Session::new(&project, Provider::Claude);
        let id = session.id;
        let (request_id, got, action) = request(ServerMsg::ComputerDelete {
            request_id: Uuid::nil(),
            session_id: id,
        })
        .unwrap();
        assert_eq!((request_id, got), (Uuid::nil(), id));
        assert!(matches!(action, Action::Delete));
        let config = Default::default();
        let check = |session, owned| validate(session, owned, false, false, &action, &config);
        assert_eq!(check(Some(&session), true), Ok(()));
        assert_eq!(check(Some(&session), false), Err(NOT_OWNED));
        assert!(check(None, true).is_err());
    }

    #[test]
    fn settings_from_the_phone_are_checked_like_messages() {
        let project = Project::new(".", Target::Local);
        let mut session = Session::new(&project, Provider::Claude);
        let mut config = sc_core::config::Config {
            allow_phone_yolo: false,
            allow_phone_approvals: false,
            ..Default::default()
        };
        let check = |session: &Session, config: &sc_core::config::Config, s: ChatSettings| {
            let action = Action::Settings(s);
            validate(Some(session), true, false, false, &action, config)
        };
        let set = |f: fn(&mut ChatSettings)| {
            let mut s = ChatSettings::default();
            f(&mut s);
            s
        };
        let full = set(|s| s.yolo = Some(true));
        assert_eq!(check(&session, &config, full.clone()), Err(YOLO_OFF));
        assert_eq!(
            check(&session, &config, set(|s| s.mode = Some(RunMode::Auto))),
            Err(APPROVALS_OFF)
        );
        for ok in [
            set(|s| s.mode = Some(RunMode::Plan)),
            set(|s| s.model = Some("claude-opus-5-6".into())),
            set(|s| s.model = Some(String::new())),
            set(|s| s.effort = Some("max".into())),
            set(|s| s.yolo = Some(false)),
        ] {
            assert_eq!(check(&session, &config, ok.clone()), Ok(()), "{ok:?}");
        }
        assert!(check(&session, &config, set(|s| s.model = Some("-x".into()))).is_err());
        assert!(check(&session, &config, set(|s| s.effort = Some("ultra".into()))).is_err());

        // En Full access-chat: bara att stänga av den, om inte datorn tillåter mer.
        session.yolo = true;
        let off = set(|s| s.yolo = Some(false));
        assert_eq!(check(&session, &config, off), Ok(()));
        let model = set(|s| s.model = Some("opus".into()));
        assert_eq!(check(&session, &config, model.clone()), Err(YOLO_OFF));
        config.allow_phone_yolo = true;
        assert_eq!(check(&session, &config, model), Ok(()));
        assert_eq!(check(&session, &config, full), Ok(()));

        let action = Action::Settings(ChatSettings::default());
        assert_eq!(
            validate(Some(&session), false, false, false, &action, &config),
            Err(NOT_OWNED)
        );
    }

    #[test]
    fn phone_creation_policy() {
        let mut p = Project::new(".", Target::Local);
        let mut caps = ComputerCapabilities {
            projects: vec![ComputerProject {
                project_id: p.id,
                path: p.path.clone(),
                name: p.name.clone(),
                workflows: vec![],
                standalone: false,
            }],
            providers: vec![ComputerProvider {
                provider: Provider::Claude,
                installed: true,
                models: vec![],
                model_names: vec![],
                default_model: None,
                default_effort: None,
                model_efforts: Default::default(),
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
            mode: RunMode::Manual,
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
        let config = Default::default();
        let validate =
            |s: Option<&Session>, action: &Action| validate(s, true, false, false, action, &config);
        let send = Action::Send("hello".into(), Vec::new());
        assert!(validate(None, &send).is_err());
        assert!(validate(Some(&s), &send).is_ok());
        assert!(validate(Some(&s), &Action::Send(" ".into(), Vec::new())).is_err());
        for action in [
            &send,
            &Action::Open { helpers: true },
            &Action::Cancel,
            &Action::Archive(true),
            &Action::Archive(false),
        ] {
            let result = super::validate(Some(&s), false, false, false, action, &config);
            assert_eq!(result, Err(NOT_OWNED));
        }
        s.archived = true;
        assert!(validate(Some(&s), &Action::Open { helpers: true }).is_ok());
        assert!(validate(Some(&s), &Action::Archive(false)).is_ok());
        assert_eq!(
            super::validate(
                Some(&s),
                false,
                false,
                false,
                &Action::Archive(false),
                &config
            ),
            Err(NOT_OWNED)
        );
        s.archived = false;
        assert!(validate(Some(&s), &Action::Archive(true)).is_ok());
        s.target = Target::Remote { name: "VM".into() };
        assert!(validate(Some(&s), &send).is_err());
        assert!(validate(Some(&s), &Action::Cancel).is_err());
        assert!(validate(Some(&s), &Action::Archive(true)).is_err());
    }

    #[test]
    fn relay_sessions_include_archived_owned_local_chats_only() {
        let local_proj = Project::new("/local", Target::Local);
        let vm_proj = Project::new("/vm", Target::Remote { name: "VM".into() });
        let mut active = Session::new(&local_proj, Provider::Claude);
        active.yolo = true;
        let mut archived = Session::new(&local_proj, Provider::Codex);
        archived.archived = true;
        let mut foreign = Session::new(&local_proj, Provider::Claude);
        foreign.archived = true;
        let remote = Session::new(&vm_proj, Provider::Claude);
        let owned = HashSet::from([active.id, archived.id, remote.id]);
        let list = sessions(&[active.clone(), archived.clone(), foreign, remote], &owned);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].session_id, active.id);
        assert!(!list[0].archived);
        assert!(list[0].yolo);
        assert_eq!(list[1].session_id, archived.id);
        assert!(list[1].archived);
        assert!(!list[1].yolo);

        let req_id = Uuid::new_v4();
        assert_eq!(
            request(ServerMsg::ComputerArchive {
                request_id: req_id,
                session_id: archived.id,
                archived: false,
            }),
            Some((req_id, archived.id, Action::Archive(false)))
        );
    }

    #[test]
    fn phone_cannot_use_a_full_access_chat_unless_allowed() {
        let mut s = Session::new(&Project::new(".", Target::Local), Provider::Claude);
        let mut config = sc_core::config::Config::default();
        let sends = [
            Action::Send("rm".into(), Vec::new()),
            Action::Enqueue("rm".into(), sc_core::queue::Source::User, Vec::new()),
            Action::Enqueue("rm".into(), sc_core::queue::Source::Side, Vec::new()),
            Action::SendNow(Uuid::nil()),
        ];
        for action in &sends {
            s.yolo = false;
            assert_eq!(
                validate(Some(&s), true, false, false, action, &config),
                Ok(())
            );
            // Turned off while the agent still runs with it.
            assert_eq!(
                validate(Some(&s), true, true, false, action, &config),
                Err(YOLO_OFF)
            );
            s.yolo = true;
            assert_eq!(
                validate(Some(&s), true, false, false, action, &config),
                Err(YOLO_OFF)
            );
        }
        for action in [
            Action::Open { helpers: true },
            Action::Remove(Uuid::nil()),
            Action::Cancel,
        ] {
            assert_eq!(
                validate(Some(&s), true, false, false, &action, &config),
                Ok(())
            );
        }
        config.allow_phone_yolo = true;
        for action in &sends {
            assert_eq!(
                validate(Some(&s), true, false, false, action, &config),
                Ok(())
            );
        }
    }

    #[test]
    fn a_phone_may_always_choose_to_continue_when_usage_resets() {
        let project = Project::new(".", Target::Local);
        let mut chat = Session::new(&project, Provider::Claude);
        chat.yolo = true;
        let config = sc_core::config::Config::default();
        let set = |on| {
            Action::Settings(ChatSettings {
                continue_on_reset: Some(on),
                ..Default::default()
            })
        };
        for action in [set(true), set(false)] {
            let ok = validate(Some(&chat), true, true, false, &action, &config);
            assert_eq!(ok, Ok(()), "{action:?}");
        }
        // Tillsammans med något annat gäller de vanliga reglerna.
        let more = Action::Settings(ChatSettings {
            continue_on_reset: Some(true),
            model: Some("opus".into()),
            ..Default::default()
        });
        assert_eq!(
            validate(Some(&chat), true, false, false, &more, &config),
            Err(YOLO_OFF)
        );
        chat.parent = Some(Uuid::new_v4());
        chat.yolo = false;
        assert_eq!(
            validate(Some(&chat), true, false, false, &set(true), &config),
            Err(NOT_IN_HELPER)
        );
    }

    #[test]
    fn a_helper_chat_never_gets_more_rights_than_its_leader() {
        let project = Project::new(".", Target::Local);
        let mut leader = Session::new(&project, Provider::Claude);
        let mut helper = Session::new(&project, Provider::Codex);
        helper.parent = Some(leader.id);
        let mut config = sc_core::config::Config::default();
        let check = |helper: &Session,
                     leader: &Session,
                     owned,
                     running_yolo,
                     plan,
                     action: &Action,
                     config: &sc_core::config::Config| {
            let leader = Leader {
                session: Some(leader),
                owned,
                running_yolo,
            };
            validate_chat(
                Some(helper),
                true,
                false,
                Some(leader),
                plan,
                action,
                config,
            )
        };
        let send = Action::Send("hello".into(), Vec::new());
        let open = Action::Open { helpers: false };
        let model = Action::Settings(ChatSettings {
            model: Some("gpt-5".into()),
            ..Default::default()
        });
        let off = Action::Settings(ONLY_YOLO_OFF);
        for action in [&send, &open, &model, &off, &Action::Cancel] {
            let ok = check(&helper, &leader, true, false, false, action, &config);
            assert_eq!(ok, Ok(()), "{action:?}");
            // En synkad ledare: inget går, även om hjälpagentens rad är datorns egen.
            let no = check(&helper, &leader, false, false, false, action, &config);
            assert_eq!(no, Err(NOT_OWNED), "{action:?}");
        }
        // Utan ledaren går inget.
        assert!(validate_chat(Some(&helper), true, false, None, false, &send, &config).is_err());
        // Ledaren har eller kör med Full access: samma spärr för hjälpagenten.
        for running_yolo in [false, true] {
            leader.yolo = !running_yolo;
            for action in [&send, &model] {
                let no = check(&helper, &leader, true, running_yolo, false, action, &config);
                assert_eq!(no, Err(YOLO_OFF), "{action:?}");
            }
            for action in [&open, &off, &Action::Cancel] {
                let ok = check(&helper, &leader, true, running_yolo, false, action, &config);
                assert_eq!(ok, Ok(()), "{action:?}");
            }
        }
        leader.yolo = false;
        // Hjälpagentens eget Full access gäller också.
        helper.yolo = true;
        let no = check(&helper, &leader, true, false, false, &send, &config);
        assert_eq!(no, Err(YOLO_OFF));
        helper.yolo = false;

        let yes = Action::Answer(sc_core::ApprovalAnswer::new("p".into(), true, false));
        let no = check(&helper, &leader, true, false, false, &yes, &config);
        assert_eq!(no, Err(APPROVALS_OFF));
        config.allow_phone_approvals = true;
        leader.yolo = true;
        let no = check(&helper, &leader, true, false, true, &yes, &config);
        assert_eq!(no, Err(YOLO_OFF));

        for action in [
            Action::Archive(true),
            Action::Delete,
            Action::Settings(ChatSettings {
                workflow: Some("leader".into()),
                ..Default::default()
            }),
        ] {
            let no = check(&helper, &leader, true, false, false, &action, &config);
            assert_eq!(no, Err(NOT_IN_HELPER), "{action:?}");
        }
    }

    #[test]
    fn phone_approvals_are_opt_in_and_never_permanent() {
        let s = Session::new(&Project::new(".", Target::Local), Provider::Claude);
        let mut config = sc_core::config::Config::default();
        let action = |allow| {
            let answer = sc_core::ApprovalAnswer {
                always_for_chat: true,
                message: Some("Run rm instead".into()),
                ..sc_core::ApprovalAnswer::new("req".into(), allow, true)
            };
            request(ServerMsg::ComputerApprovalAnswer {
                request_id: Uuid::nil(),
                session_id: s.id,
                answer,
            })
            .unwrap()
            .2
        };
        assert_eq!(
            validate(Some(&s), true, false, false, &action(true), &config),
            Err(APPROVALS_OFF)
        );
        assert_eq!(
            validate(Some(&s), true, false, false, &action(false), &config),
            Ok(())
        );
        config.allow_phone_approvals = true;
        assert_eq!(
            validate(Some(&s), true, false, false, &action(true), &config),
            Ok(())
        );
        for allow in [true, false] {
            assert!(
                matches!(action(allow), Action::Answer(a) if a.allow == allow && !a.always_for_chat && a.message.is_none())
            );
        }
    }

    #[test]
    fn a_phone_approves_a_plan_only_where_it_may_unlock_what_follows() {
        let mut s = Session::new(&Project::new(".", Target::Local), Provider::Claude);
        let mut config = sc_core::config::Config::default();
        let yes = Action::Answer(sc_core::ApprovalAnswer::new("p".into(), true, false));
        let no = Action::Answer(sc_core::ApprovalAnswer::new("p".into(), false, false));
        let check = |s: &Session, running_yolo, action: &Action, config: &_| {
            validate(Some(s), true, running_yolo, true, action, config)
        };
        assert_eq!(check(&s, false, &yes, &config), Err(APPROVALS_OFF));
        config.allow_phone_approvals = true;
        assert_eq!(check(&s, false, &yes, &config), Ok(()));
        assert_eq!(check(&s, true, &yes, &config), Err(YOLO_OFF));
        s.yolo = true;
        assert_eq!(check(&s, false, &yes, &config), Err(YOLO_OFF));
        assert_eq!(check(&s, false, &no, &config), Ok(()));
        config.allow_phone_yolo = true;
        assert_eq!(check(&s, true, &yes, &config), Ok(()));
    }

    #[test]
    fn a_turn_takes_the_chats_mode_if_the_agent_has_it() {
        let mut s = Session::new(&Project::new(".", Target::Local), Provider::Claude);
        let mode = |s: &Session| turn(s, "x".into(), String::new()).mode;
        for provider in Provider::ALL {
            s.leader = provider;
            for run_mode in [RunMode::Manual, RunMode::Plan, RunMode::Auto] {
                s.mode = run_mode;
                assert_eq!(mode(&s), run_mode, "{provider:?} {run_mode:?}");
            }
        }
        s.leader = Provider::Codex;
        s.mode = RunMode::Auto;
        let owned = HashSet::from([s.id]);
        assert_eq!(sessions(&[s], &owned)[0].mode, RunMode::Auto);
    }

    #[test]
    fn synced_projects_and_chats_are_not_offered_to_the_phone() {
        let db = Store::in_memory().unwrap();
        let own = Project::new("/own", Target::Local);
        let other = Project::new("/", Target::Local);
        let chat = Session::new(&other, Provider::Claude);
        // Samma väg som en riktig sync från en annan dator.
        let sender = Store::in_memory().unwrap();
        sender.upsert_project(&other).unwrap();
        sender.upsert_session(&chat).unwrap();
        db.apply_remote(&sender.pending_changes().unwrap()).unwrap();
        db.upsert_project(&own).unwrap();
        assert_eq!(db.projects().unwrap().len(), 2);
        let listed =
            |db: &Store| sessions(&db.sessions().unwrap(), &db.owned_sessions().unwrap()).len();
        assert_eq!(own_projects(&db).unwrap(), [own]);
        assert_eq!(listed(&db), 0);
        let request = NewComputerChat {
            project_id: other.id,
            provider: Provider::Claude,
            model: None,
            workflow: None,
            effort: None,
            yolo: false,
            mode: RunMode::Manual,
            text: "hello".into(),
        };
        let caps = capabilities(
            std::slice::from_ref(&other),
            &Default::default(),
            false,
            false,
            false,
            &Provider::ALL,
        );
        assert_eq!(
            prepare_session(&db, &caps, &Default::default(), false, &request),
            Err("Unknown local project")
        );
        db.adopt_session(chat.id).unwrap();
        db.adopt_project(other.id).unwrap();
        assert_eq!(listed(&db), 1);
        assert_eq!(own_projects(&db).unwrap().len(), 2);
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
        assert_eq!(approvals.card(), Some(&r));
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
            request: Box::new(r.clone()),
            answer: answer.clone(),
            by: "Phone".into(),
            at: 124,
        });
        assert!(t.approvals.card().is_none());
        let ClientMsg::ComputerHistory {
            approvals, items, ..
        } = history(request_id, &s, &t)
        else {
            panic!()
        };
        assert!(approvals.card().is_none());
        let entry = sc_core::approval::format_resolved(&r, &answer, "Phone");
        let expected_text = sc_core::approval::compact_text(&entry.body, &entry.detail);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].role, Role::Tool);
        assert_eq!(items[0].label, "Denied · Bash");
        assert_eq!(items[0].text, expected_text);
        let lines: Vec<_> = items[0].text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "gh --version");
        assert!(lines[1].starts_with("Phone"));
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

    #[test]
    fn phone_workflow_permission_gate() {
        let dir = tempfile::tempdir().unwrap();
        let wf_dir = dir.path().join("workflows");
        let req = Uuid::new_v4();

        // Read & List are always allowed even when allow_workflows is false.
        let (reply, mutated) = handle_workflow(&wf_dir, false, req, WorkflowOp::List);
        assert!(!mutated);
        let ClientMsg::ComputerWorkflows {
            request_id,
            workflows,
        } = reply
        else {
            panic!("expected workflows list");
        };
        assert_eq!(request_id, req);
        assert!(workflows.iter().any(|w| w.id == "leader" && w.builtin));

        let (reply, mutated) = handle_workflow(
            &wf_dir,
            false,
            req,
            WorkflowOp::Read {
                id: "leader".into(),
            },
        );
        assert!(!mutated);
        assert!(matches!(
            reply,
            ClientMsg::ComputerWorkflowText { ref id, ref content, .. }
                if id == "leader" && content.starts_with("# Leader")
        ));

        // Save & Delete rejected when allow_workflows is false.
        let (reply, mutated) = handle_workflow(
            &wf_dir,
            false,
            req,
            WorkflowOp::Save {
                id: None,
                name: "Review".into(),
                content: "# Review\nCheck.".into(),
            },
        );
        assert!(!mutated);
        assert_eq!(
            reply,
            ClientMsg::ComputerError {
                request_id: req,
                message: WORKFLOWS_OFF.into(),
            }
        );

        let (reply, mutated) = handle_workflow(
            &wf_dir,
            false,
            req,
            WorkflowOp::Delete {
                id: "leader".into(),
            },
        );
        assert!(!mutated);
        assert_eq!(
            reply,
            ClientMsg::ComputerError {
                request_id: req,
                message: WORKFLOWS_OFF.into(),
            }
        );

        // Save & Delete succeed when allow_workflows is true and report mutated=true.
        let (reply, mutated) = handle_workflow(
            &wf_dir,
            true,
            req,
            WorkflowOp::Save {
                id: None,
                name: "Review".into(),
                content: "# Review\nCheck tests.".into(),
            },
        );
        assert!(mutated);
        let ClientMsg::ComputerWorkflows { workflows, .. } = reply else {
            panic!("expected workflows list after save");
        };
        assert!(workflows.iter().any(|w| w.id == "review"));

        let (reply, mutated) = handle_workflow(
            &wf_dir,
            true,
            req,
            WorkflowOp::Delete {
                id: "review".into(),
            },
        );
        assert!(mutated);
        let ClientMsg::ComputerWorkflows { workflows, .. } = reply else {
            panic!("expected workflows list after delete");
        };
        assert!(!workflows.iter().any(|w| w.id == "review"));
    }
}

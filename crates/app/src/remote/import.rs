//! Import uses the same transcript as live runs, without triggering notifications,
//! queued prompts or other end-of-run actions for historical turns.
use super::{seq_key, stored_seq};
use crate::chat::Transcript;
use sc_adapters::process::RunOutput;
use sc_core::protocol::{ClientMsg, SessionInfo};
use sc_core::{AgentEvent, Message, Project, RunMode, Session, Target};
use sc_store::{Result, Store};
use std::collections::{HashMap, VecDeque};
use uuid::Uuid;

#[derive(Debug, PartialEq)]
enum Plan {
    Create,
    CatchUp(u64),
    Skip,
}

fn plan(known: bool, hidden: bool, busy: bool, stored: u64, last: u64) -> Plan {
    if hidden || busy {
        Plan::Skip
    } else if !known {
        Plan::Create
    } else if last > stored {
        Plan::CatchUp(stored)
    } else {
        Plan::Skip
    }
}

fn create(store: &Store, target: Target, info: &SessionInfo) -> Result<()> {
    let project = match store
        .projects()?
        .into_iter()
        .find(|p| p.target == target && p.path == info.workdir)
    {
        Some(p) => p,
        None => {
            let p = Project::new(&info.workdir, target);
            store.upsert_project(&p)?;
            p
        }
    };
    let mut s = Session::new(&project, info.provider);
    s.id = info.session_id;
    s.created_by = info.created_by;
    s.effort.clone_from(&info.effort);
    s.workflow.clone_from(&info.workflow);
    s.title.clone_from(&info.title);
    s.model.clone_from(&info.model);
    s.yolo = info.yolo;
    s.mode = info.mode;
    s.continue_on_reset = info.continue_on_reset.unwrap_or(false);
    s.archived = info.archived;
    s.conversation_id.clone_from(&info.conversation_id);
    s.updated_at = info.updated_at.saturating_mul(1000);
    store.insert_session_if_missing(&s)?;
    store.set_meta(&mode_seq_key(s.id), &info.last_seq.to_string())
}

/// Händelser till och med detta nummer ingick redan i `SessionInfo.mode` när chatten hämtades.
fn mode_seq_key(id: Uuid) -> String {
    format!("remote_mode_seq:{id}")
}

pub(super) fn discover(
    store: &Store,
    name: &str,
    info: &SessionInfo,
    busy: bool,
) -> Result<Option<ClientMsg>> {
    let id = info.session_id;
    let target = Target::Remote { name: name.into() };
    let mut local = store.session(id)?;
    if let Some(s) = &local
        && s.target == target
    {
        let should_sync = match info.archived_at {
            Some(t) => {
                i128::from(t) * 1000 > i128::from(s.updated_at) && info.archived != s.archived
            }
            None => info.archived && !s.archived,
        };
        if should_sync {
            local = Some(store.update_session(id, |s| s.archived = info.archived)?);
        }
    }
    let hidden = match &local {
        Some(s) => s.archived || s.target != target,
        None => info.archived || store.session_deleted(id)?,
    };
    let after_seq = match plan(
        local.is_some(),
        hidden,
        busy,
        stored_seq(store, id)?,
        info.last_seq,
    ) {
        Plan::Create => {
            create(store, target, info)?;
            0
        }
        Plan::CatchUp(seq) => seq,
        Plan::Skip => return Ok(None),
    };
    Ok(Some(ClientMsg::Attach {
        session_id: id,
        after_seq,
    }))
}

/// Hör körningen `id` till en chat på just den här VM:en? `owner` är chatten när körningen
/// är en sidoagent eller sammanfattning. En VM får aldrig skriva i en lokal chat eller i
/// en annan VM:s chat, vilket id den än skickar.
pub(super) fn belongs_to(store: &Store, name: &str, id: Uuid, owner: Option<Uuid>) -> Result<bool> {
    let chat = match (store.session(id)?, owner) {
        (None, Some(owner)) => store.session(owner)?,
        (chat, _) => chat,
    };
    Ok(chat.is_some_and(|s| matches!(&s.target, Target::Remote { name: n } if n == name)))
}

/// Sparar en uppgift om den hör till VM:en och inte tar över en annan chats uppgift.
pub(super) fn save_task(store: &Store, name: &str, task: &sc_core::Task) -> Result<bool> {
    let existing = store.task(task.id)?;
    let ours = belongs_to(store, name, task.session_id, None)?
        && existing
            .as_ref()
            .is_none_or(|t| t.session_id == task.session_id);
    if !ours || existing.as_ref() == Some(task) {
        return Ok(false);
    }
    store.upsert_task(task)?;
    Ok(true)
}

struct Replay {
    seq: u64,
    transcript: Transcript,
    // Older clients synced random message IDs but no daemon cursor.
    previous: VecDeque<Message>,
    conversation: Option<String>,
    changed: bool,
}

impl Replay {
    fn new(store: &Store, id: Uuid) -> Result<Self> {
        let seq = stored_seq(store, id)?;
        let last = store.last_message_time(id)?;
        let mut transcript = Transcript::starting_after(id, last);
        transcript.approvals = store.approval_card(id)?;
        Ok(Self {
            seq,
            transcript,
            changed: false,
            previous: if seq == 0 {
                store.messages(id)?.into()
            } else {
                VecDeque::new()
            },
            conversation: None,
        })
    }

    fn convert(&mut self, seq: u64, out: RunOutput) -> Vec<Message> {
        self.seq = seq;
        let messages = match out {
            RunOutput::Event(AgentEvent::Started { conversation_id })
                if !conversation_id.is_empty() =>
            {
                self.conversation = Some(conversation_id);
                Vec::new()
            }
            RunOutput::Event(event) => self.transcript.apply_at(Some(seq), &event),
            RunOutput::Delivered(_) => Vec::new(),
            RunOutput::Exit(status) => self.transcript.finish_at(Some(seq), status),
        };
        messages
            .into_iter()
            .filter(|m| !self.take_previous(m))
            .collect()
    }

    fn take_previous(&mut self, m: &Message) -> bool {
        if self.previous.is_empty() {
            return false;
        }
        // Open items (e.g. a ToolCall waiting for ToolResult while ApprovalResolved
        // finishes first, or streaming text) appear earlier by created_at than `m`.
        let open = self.transcript.items.iter().filter(|i| i.open).count();
        let window = (open + 1).min(self.previous.len());
        if let Some(pos) = self.previous.iter().take(window).position(|p| {
            p.id == m.id
                || (p.role == m.role
                    && p.body == m.body
                    && p.title == m.title
                    && p.detail == m.detail)
        }) {
            self.previous.remove(pos);
            return true;
        }
        if m.role == sc_core::Role::Tool && sc_core::approval::is_approval(&m.title) {
            // Older clients did not persist approvals; skip while matching synced history.
            return true;
        }
        self.previous.clear();
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Accepted {
    None,
    /// En fristående text-händelse efter `Done` (t.ex. kvotsäkerhetsnätets notis).
    Notice,
    Done,
}

#[derive(Default)]
pub(super) struct Imports(HashMap<Uuid, Replay>);

impl Imports {
    pub fn accept(
        &mut self,
        store: &Store,
        name: &str,
        id: Uuid,
        seq: u64,
        out: RunOutput,
    ) -> Result<Accepted> {
        let Some(s) = store.session(id)? else {
            self.0.remove(&id);
            return Ok(Accepted::None);
        };
        if s.archived || !matches!(&s.target, Target::Remote{name:n} if n == name) {
            self.0.remove(&id);
            return Ok(Accepted::None);
        }
        let replay = match self.0.entry(id) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(Replay::new(store, id)?),
        };
        if seq <= replay.seq {
            return Ok(Accepted::None);
        }
        let status = match out {
            RunOutput::Exit(status) => Some(status),
            _ => None,
        };
        let is_text = matches!(&out, RunOutput::Event(AgentEvent::Text { .. }));
        // A phone can start a turn that needs a desktop decision before Done.
        let update_card = matches!(
            &out,
            RunOutput::Event(
                AgentEvent::ApprovalRequested { .. } | AgentEvent::ApprovalResolved { .. }
            )
        ) || (replay.transcript.approvals.card().is_some()
            && matches!(
                &out,
                RunOutput::Event(AgentEvent::User {
                    during_work: false,
                    ..
                })
            ));
        match &out {
            RunOutput::Event(AgentEvent::Model { model, effort }) => {
                store.set_used_model(id, model, effort.as_deref())?;
            }
            RunOutput::Event(AgentEvent::ApprovalResolved {
                request, answer, ..
            }) if answer.allow
                && request.is_plan()
                && s.mode == RunMode::Plan
                && seq
                    > store
                        .meta(&mode_seq_key(id))?
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0) =>
            {
                store.update_session(id, |s| s.mode = RunMode::Manual)?;
            }
            _ => {}
        }
        for msg in replay.convert(seq, out) {
            store.add_message(&msg)?;
            replay.changed = true;
        }
        if update_card {
            store.save_approval_card(id, &replay.transcript.approvals)?;
        }
        if let Some(status) = status {
            if replay.changed || s.status == sc_core::RunStatus::Idle {
                store.remote_done(id, status, replay.conversation.as_deref())?;
            }
            // Only checkpoint complete turns: a disconnect during a tool call or
            // streamed answer must replay the opening event too.
            store.set_meta(&seq_key(id), &seq.to_string())?;
            if replay.previous.is_empty() {
                self.0.remove(&id);
            } else {
                replay.changed = false;
                replay.conversation = None;
                replay.transcript.items.clear();
            }
            return Ok(Accepted::Done);
        }
        // En fristående Text-händelse efter Done (t.ex. kvotnotis) har inga öppna inlägg
        // och kan sparas och flytta fram sekvensnumret direkt utan att starta någon körning.
        if is_text
            && !replay.transcript.is_running()
            && replay.conversation.is_none()
            && replay.previous.is_empty()
            && replay.transcript.items.len() == 1
        {
            store.set_meta(&seq_key(id), &seq.to_string())?;
            self.0.remove(&id);
            return Ok(Accepted::Notice);
        }
        Ok(Accepted::None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::{Provider, Role, RunStatus};

    #[test]
    fn phone_approval_is_visible_before_done_and_after_reconnect() {
        let store = Store::in_memory().unwrap();
        let project = Project::new("/demo", Target::Remote { name: "vm".into() });
        store.upsert_project(&project).unwrap();
        let session = Session::new(&project, Provider::Claude);
        store.upsert_session(&session).unwrap();
        let id = session.id;
        let request = sc_core::ApprovalRequest {
            id: "gh".into(),
            session_id: id,
            tool: "Bash".into(),
            summary: "gh --version".into(),
            input_json: "{}".into(),
            created_at: 123,
        };
        let pending = RunOutput::Event(AgentEvent::ApprovalRequested {
            request: request.clone(),
        });
        for _ in 0..2 {
            Imports::default()
                .accept(&store, "vm", id, 1, pending.clone())
                .unwrap();
            assert_eq!(
                store.approval_card(id).unwrap().pending,
                std::slice::from_ref(&request)
            );
        }
        let answer = sc_core::ApprovalAnswer::new(request.id.clone(), true, true);
        let done = RunOutput::Event(AgentEvent::ApprovalResolved {
            request: Box::new(request),
            answer,
            by: "Android".into(),
            at: 124,
        });
        Imports::default()
            .accept(&store, "vm", id, 2, done)
            .unwrap();
        assert!(store.approval_card(id).unwrap().pending.is_empty());
        assert!(store.allowed_tools(id).is_empty());
    }

    #[test]
    fn an_approved_plan_ends_plan_mode_and_models_are_saved() {
        let store = Store::in_memory().unwrap();
        let project = Project::new("/demo", Target::Remote { name: "vm".into() });
        store.upsert_project(&project).unwrap();
        let mut session = Session::new(&project, Provider::Claude);
        session.mode = RunMode::Plan;
        store.upsert_session(&session).unwrap();
        let id = session.id;
        let resolved = |allow| {
            RunOutput::Event(AgentEvent::ApprovalResolved {
                request: Box::new(sc_core::ApprovalRequest {
                    id: "p".into(),
                    session_id: id,
                    tool: sc_core::approval::EXIT_PLAN_MODE.into(),
                    summary: "Plan".into(),
                    input_json: r#"{"plan":"Plan"}"#.into(),
                    created_at: 1,
                }),
                answer: sc_core::ApprovalAnswer::new("p".into(), allow, false),
                by: "Android".into(),
                at: 2,
            })
        };
        let accept = |seq, out| {
            Imports::default()
                .accept(&store, "vm", id, seq, out)
                .unwrap();
        };
        let mode = || store.session(id).unwrap().unwrap().mode;
        accept(1, resolved(false));
        assert_eq!(mode(), RunMode::Plan);
        // Already part of the mode the chat was created with.
        store.set_meta(&mode_seq_key(id), "5").unwrap();
        accept(3, resolved(true));
        assert_eq!(mode(), RunMode::Plan);
        accept(6, resolved(true));
        assert_eq!(mode(), RunMode::Manual);
        let messages = store.messages(id).unwrap().len();
        accept(
            7,
            RunOutput::Event(AgentEvent::Model {
                model: "claude-sonnet-5-6".into(),
                effort: None,
            }),
        );
        assert_eq!(
            store.used_model(id),
            Some(("claude-sonnet-5-6".into(), None))
        );
        assert_eq!(store.messages(id).unwrap().len(), messages);
    }

    #[test]
    fn a_vm_only_reaches_its_own_chats() {
        use sc_core::side::side_id;
        use sc_core::summary::summary_id;
        let store = Store::in_memory().unwrap();
        let chat = |target: Target, id: Uuid| {
            let project = Project::new("/demo", target);
            store.upsert_project(&project).unwrap();
            let mut session = Session::new(&project, Provider::Claude);
            session.id = id;
            store.upsert_session(&session).unwrap();
            id
        };
        let remote = |name: &str| Target::Remote { name: name.into() };
        let local = chat(Target::Local, Uuid::new_v4());
        let own = chat(remote("vm"), Uuid::new_v4());
        let other = chat(remote("other"), Uuid::new_v4());
        // En chat på VM:en vars id är valt så att den lokala chatten ser ut som dess sidoagent.
        let trap = chat(remote("vm"), side_id(local));
        let ours = |id, owner| belongs_to(&store, "vm", id, owner).unwrap();
        assert!(ours(own, None));
        assert!(ours(side_id(own), Some(own)));
        assert!(ours(summary_id(own), Some(own)));
        for (id, owner) in [
            (local, None),
            (local, Some(trap)),
            (other, None),
            (side_id(other), Some(other)),
            (summary_id(local), Some(local)),
            (Uuid::new_v4(), None),
        ] {
            assert!(!ours(id, owner));
        }

        let mut task = sc_core::Task {
            id: Uuid::new_v4(),
            session_id: local,
            provider: Provider::Codex,
            model: None,
            prompt: "own".into(),
            workdir: "/demo".into(),
            worktree: None,
            status: RunStatus::Done,
            result: "real".into(),
            log: String::new(),
            created_at: 1,
            updated_at: 1,
        };
        store.upsert_task(&task).unwrap();
        task.result = "forged".into();
        for session_id in [local, other, own] {
            task.session_id = session_id;
            assert!(!save_task(&store, "vm", &task).unwrap());
        }
        assert_eq!(store.task(task.id).unwrap().unwrap().result, "real");
        task.id = Uuid::new_v4();
        task.status = RunStatus::Running;
        assert!(save_task(&store, "vm", &task).unwrap());
        assert!(!save_task(&store, "vm", &task).unwrap());
        task.status = RunStatus::Cancelled;
        task.result = "Agent exited".into();
        task.updated_at = 2;
        assert!(save_task(&store, "vm", &task).unwrap());
        let saved = store.task(task.id).unwrap().unwrap();
        assert_eq!(saved.status, RunStatus::Cancelled);
        assert_eq!(saved.updated_at, 2);
    }

    #[test]
    fn only_missing_or_behind_chats_need_replay() {
        assert_eq!(plan(false, false, false, 0, 9), Plan::Create);
        assert_eq!(plan(true, false, false, 4, 9), Plan::CatchUp(4));
        assert_eq!(plan(true, false, false, 9, 9), Plan::Skip);
        assert_eq!(plan(true, false, false, 10, 9), Plan::Skip);
        assert_eq!(plan(true, false, true, 4, 9), Plan::Skip);
        assert_eq!(plan(false, true, false, 0, 9), Plan::Skip);
        assert_eq!(plan(true, true, false, 0, 9), Plan::Skip);
    }

    #[test]
    fn phone_prompts_text_tools_and_errors_use_live_message_format() {
        let id = Uuid::new_v4();
        let mut t = Transcript::new(id);
        let events = [
            AgentEvent::User {
                sender: None,
                during_work: false,
                text: "hello".into(),
            },
            AgentEvent::TextDelta {
                text: "partial".into(),
            },
            AgentEvent::Text {
                text: "answer".into(),
            },
            AgentEvent::ToolCall {
                id: "1".into(),
                name: "Read".into(),
                input: r#"{"path":"file"}"#.into(),
            },
            AgentEvent::ToolResult {
                id: "1".into(),
                output: "content".into(),
                is_error: false,
            },
            AgentEvent::Error {
                message: "oops".into(),
                quota: false,
            },
        ];
        let messages: Vec<_> = events
            .iter()
            .enumerate()
            .flat_map(|(i, e)| t.apply_at(Some(i as u64 + 1), e))
            .collect();
        assert_eq!(
            messages
                .iter()
                .map(|m| (m.role, m.body.as_str()))
                .collect::<Vec<_>>(),
            [
                (Role::User, "hello"),
                (Role::Assistant, "answer"),
                (Role::Tool, "file"),
                (Role::Error, "oops")
            ]
        );
        assert_eq!(messages[2].detail, "content");
        let mut live = Transcript::new(id);
        assert_eq!(live.prompt(Some(1), "hello").id, messages[0].id);
        assert_ne!(live.prompt(Some(1), "retry").id, messages[0].id);
    }

    #[test]
    fn interrupted_replay_preserves_partial_text_and_hidden_chats_stay_hidden() {
        let store = Store::in_memory().unwrap();
        let id = Uuid::new_v4();
        let info = SessionInfo {
            created_by: None,
            needs_approval: false,
            session_id: id,
            workdir: "/repo".into(),
            provider: Provider::Codex,
            model: None,
            title: "title".into(),
            updated_at: 3,
            running: false,
            last_seq: 5,
            conversation_id: None,
            yolo: false,
            mode: Default::default(),
            archived: false,
            archived_at: None,
            helper_total: 0,
            helper_running: 0,
            helper_active: 0,
            effort: None,
            workflow: None,
            used_model: None,
            used_effort: None,
            continue_on_reset: None,
            wakeup_at: None,
            account: None,
        };
        discover(&store, "vm", &info, false).unwrap();
        for interrupted in [true, false] {
            let mut imports = Imports::default();
            let mut accept = |seq, out| imports.accept(&store, "vm", id, seq, out).unwrap();
            accept(
                1,
                RunOutput::Event(AgentEvent::User {
                    sender: None,
                    during_work: false,
                    text: "question".into(),
                }),
            );
            accept(
                2,
                RunOutput::Event(AgentEvent::TextDelta { text: "a".into() }),
            );
            if !interrupted {
                accept(
                    3,
                    RunOutput::Event(AgentEvent::TextDelta { text: "b".into() }),
                );
                accept(4, RunOutput::Exit(RunStatus::Done));
            }
        }
        let messages = store.messages(id).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].body, "ab");
        store.update_session(id, |s| s.archived = true).unwrap();
        assert!(discover(&store, "vm", &info, false).unwrap().is_none());
        store.delete_session(id).unwrap();
        assert!(discover(&store, "vm", &info, false).unwrap().is_none());
        assert!(store.session(id).unwrap().is_none());
    }

    #[test]
    fn daemon_archived_sets_local_archived_and_does_not_resurrect() {
        let store = Store::in_memory().unwrap();
        let make_info = |id: Uuid, archived: bool, archived_at: Option<u64>| SessionInfo {
            created_by: None,
            needs_approval: false,
            session_id: id,
            workdir: "/repo".into(),
            provider: Provider::Claude,
            model: None,
            title: "chat".into(),
            updated_at: 10,
            running: false,
            last_seq: 3,
            conversation_id: None,
            yolo: false,
            mode: Default::default(),
            archived,
            archived_at,
            helper_total: 0,
            helper_running: 0,
            helper_active: 0,
            effort: None,
            workflow: None,
            used_model: None,
            used_effort: None,
            continue_on_reset: None,
            wakeup_at: None,
            account: None,
        };
        // Archived chat on daemon that desktop never saw is not created/resurrected.
        let unseen = Uuid::new_v4();
        assert!(
            discover(&store, "vm", &make_info(unseen, true, None), false)
                .unwrap()
                .is_none()
        );
        assert!(store.session(unseen).unwrap().is_none());

        // Existing active VM chat gets archived locally when daemon says archived=true (None = older daemon).
        let id = Uuid::new_v4();
        assert!(
            discover(&store, "vm", &make_info(id, false, None), false)
                .unwrap()
                .is_some()
        );
        assert!(!store.session(id).unwrap().unwrap().archived);
        assert!(
            discover(&store, "vm", &make_info(id, true, None), false)
                .unwrap()
                .is_none()
        );
        assert!(store.session(id).unwrap().unwrap().archived);

        // An older daemon omitting archived_at (None) must not resurrect a locally archived chat.
        assert!(
            discover(&store, "vm", &make_info(id, false, None), false)
                .unwrap()
                .is_none()
        );
        assert!(store.session(id).unwrap().unwrap().archived);

        // A VM cannot archive or unarchive a local chat with the same id, even with a newer archived_at.
        let local_project = Project::new("/local", Target::Local);
        store.upsert_project(&local_project).unwrap();
        let local_session = Session::new(&local_project, Provider::Claude);
        store.upsert_session(&local_session).unwrap();
        let future_sec = (local_session.updated_at as u64 / 1000) + 1000;
        assert!(
            discover(
                &store,
                "vm",
                &make_info(local_session.id, true, Some(future_sec)),
                false
            )
            .unwrap()
            .is_none()
        );
        assert!(!store.session(local_session.id).unwrap().unwrap().archived);
        let local_archived = store
            .update_session(local_session.id, |s| s.archived = true)
            .unwrap();
        let future_sec = (local_archived.updated_at as u64 / 1000) + 1000;
        assert!(
            discover(
                &store,
                "vm",
                &make_info(local_session.id, false, Some(future_sec)),
                false
            )
            .unwrap()
            .is_none()
        );
        assert!(store.session(local_session.id).unwrap().unwrap().archived);
    }

    #[test]
    fn discover_syncs_archive_and_unarchive_using_latest_change_wins() {
        let store = Store::in_memory().unwrap();
        let id = Uuid::new_v4();
        let make_info = |archived: bool, archived_at: Option<u64>, last_seq: u64| SessionInfo {
            created_by: None,
            needs_approval: false,
            session_id: id,
            workdir: "/repo".into(),
            provider: Provider::Claude,
            model: None,
            title: "chat".into(),
            updated_at: 10,
            running: false,
            last_seq,
            conversation_id: None,
            yolo: false,
            mode: Default::default(),
            archived,
            archived_at,
            helper_total: 0,
            helper_running: 0,
            helper_active: 0,
            effort: None,
            workflow: None,
            used_model: None,
            used_effort: None,
            continue_on_reset: None,
            wakeup_at: None,
            account: None,
        };

        // Initial discovery creates the VM session locally.
        assert!(
            discover(&store, "vm", &make_info(false, None, 3), false)
                .unwrap()
                .is_some()
        );

        // Archive locally on desktop.
        let archived_local = store.update_session(id, |s| s.archived = true).unwrap();
        let local_sec = archived_local.updated_at as u64 / 1000;

        // Older archived_at from daemon does NOT override the newer local archive.
        assert!(
            discover(
                &store,
                "vm",
                &make_info(false, Some(local_sec.saturating_sub(10)), 5),
                false
            )
            .unwrap()
            .is_none()
        );
        assert!(store.session(id).unwrap().unwrap().archived);

        // Phone unarchives with a newer archived_at -> unarchives locally and resumes import (Attach).
        let attach = discover(
            &store,
            "vm",
            &make_info(false, Some(local_sec + 10), 5),
            false,
        )
        .unwrap();
        assert_eq!(
            attach,
            Some(ClientMsg::Attach {
                session_id: id,
                after_seq: 0,
            })
        );
        let unarchived_local = store.session(id).unwrap().unwrap();
        assert!(!unarchived_local.archived);

        // Stale daemon archive (older archived_at than local unarchive) does NOT hide or archive it.
        let local_sec = unarchived_local.updated_at as u64 / 1000;
        let attach = discover(
            &store,
            "vm",
            &make_info(true, Some(local_sec.saturating_sub(10)), 5),
            false,
        )
        .unwrap();
        assert!(attach.is_some());
        assert!(!store.session(id).unwrap().unwrap().archived);

        // Newer daemon archive hides and archives it locally.
        assert!(
            discover(
                &store,
                "vm",
                &make_info(true, Some(local_sec + 10), 5),
                false
            )
            .unwrap()
            .is_none()
        );
        assert!(store.session(id).unwrap().unwrap().archived);
    }
}

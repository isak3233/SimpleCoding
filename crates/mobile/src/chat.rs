use sc_core::{
    AgentEvent as E, Role, RunMode, RunStatus,
    composer::ContinueState,
    protocol::{ClientMsg, RunSpec, ServerMsg, SessionInfo},
    summary::Activity,
    workflows::format_instructions,
};
use std::collections::HashSet;
use uuid::Uuid;

pub struct Item {
    pub at: i64,
    pub(crate) role: Role,
    pub(crate) open: bool,
    pub label: String,
    pub text: String,
    pub error: bool,
    pub tool: Option<String>,
    pub images: Vec<slint::Image>,
    /// Skrivet av användaren, inte av en agent eller av SimpleCoding.
    pub own: bool,
}
/// En hjälpagents chat: samma vy som andra, men inte med i chattlistan.
#[derive(Clone, Copy)]
pub struct HelperChat {
    /// Chatten som startade hjälpagenten.
    pub parent: Uuid,
    pub status: RunStatus,
    /// Chatten man kom från; `None` är listan.
    pub from: Option<Uuid>,
}
pub struct Chat {
    pub helper: Option<HelperChat>,
    pub approvals: sc_core::Approvals,
    pub queue: Vec<sc_core::queue::QueuedMessage>,
    pub info: SessionInfo,
    pub workflow: Option<String>,
    pub workflow_text: Option<String>,
    pub quota: String,
    pub context: (u64, u64),
    /// Modell och nivå som den senaste turen körde på.
    pub used: Option<(String, Option<String>)>,
    /// Plan-läget valdes efter turen, så den gav ingen plan.
    pub plan_dismissed: bool,
    quota_after: u64,
    pub items: Vec<Item>,
    pub expanded_runs: HashSet<usize>,
    pub rows: Vec<sc_core::tools::Row>,
    pub window_start: Option<usize>,
    pub rendered_items: usize,
    pub sent_thumbs: std::collections::HashMap<String, Vec<slint::Image>>,
    pub seq: u64,
    replies: usize,
    stream: Option<usize>,
    pub dirty_from: usize,
}
fn summary(text: &str) -> String {
    let json = serde_json::from_str::<serde_json::Value>(text).ok();
    let value = json
        .as_ref()
        .and_then(|v| {
            [
                "command",
                "CommandLine",
                "file_path",
                "path",
                "Path",
                "query",
            ]
            .iter()
            .find_map(|k| v[*k].as_str())
        })
        .unwrap_or(text);
    value
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(100)
        .collect()
}
impl Chat {
    pub fn new(info: SessionInfo, workflow: Option<String>, workflow_text: Option<String>) -> Self {
        Self {
            helper: None,
            approvals: Default::default(),
            queue: vec![],
            info,
            workflow,
            workflow_text,
            quota: String::new(),
            context: (0, 0),
            used: None,
            plan_dismissed: false,
            quota_after: 0,
            items: vec![],
            expanded_runs: HashSet::new(),
            rows: vec![],
            window_start: None,
            rendered_items: 0,
            sent_thumbs: std::collections::HashMap::new(),
            seq: 0,
            replies: 0,
            stream: None,
            dirty_from: 0,
        }
    }

    /// Antigravity och Codex har inget godkännande av planer: en klar plan-tur är en färdig plan.
    pub fn plan_ready(&self) -> bool {
        let last = self
            .items
            .iter()
            .rev()
            .find(|i| i.tool.is_none() && !(i.label == "Run" && i.text == "Completed"));
        self.info.provider != sc_core::Provider::Claude
            && self.info.mode == RunMode::Plan
            && !self.plan_dismissed
            && last.is_some_and(|i| i.role == Role::Assistant)
    }

    /// Får Send bli Continue? Fältet, nätverket och det som visas på skärmen kontrollerar UI:t.
    pub fn can_continue(&self) -> bool {
        ContinueState {
            has_history: self
                .items
                .iter()
                .any(|i| i.tool.is_none() && matches!(i.role, Role::User | Role::Assistant)),
            working: self.info.running
                || self.seq < self.info.last_seq
                || match self.helper {
                    Some(h) => h.status == RunStatus::Running,
                    None => !self.info.archived && self.info.helper_running > 0,
                },
            awaiting_answer: self.approvals.card().is_some() || self.plan_ready(),
            blocked: false,
        }
        .offers_continue()
    }

    pub fn toggle_run(&mut self, start: usize) {
        if !self.expanded_runs.remove(&start) {
            self.expanded_runs.insert(start);
        }
        self.dirty_from = self.dirty_from.min(start);
    }

    pub fn tool_entries(&self) -> Vec<sc_core::tools::Entry<'_>> {
        self.items
            .iter()
            .map(|i| {
                let is_tool = i.tool.is_some();
                let failed = !sc_core::approval::is_approval(&i.label)
                    && (i.error || (is_tool && sc_core::tools::parse_name(&i.label).1));
                sc_core::tools::Entry {
                    is_tool,
                    name: &i.label,
                    body: &i.text,
                    open: i.open,
                    failed,
                }
            })
            .collect()
    }
    // A provider snapshot is newer than the events replayed on attach.
    pub fn set_quota(&mut self, snapshot: Option<&String>) {
        if let Some(value) = snapshot.filter(|s| !s.is_empty()) {
            self.quota.clone_from(value);
            self.quota_after = self.info.last_seq.max(self.seq);
        }
    }

    pub fn side_replies(&mut self, side: &crate::side::Side) {
        while let Some(crate::side::Reply(after, text, at)) = side.replies.get(self.replies)
            && *after <= self.seq
        {
            let stream = self.stream;
            self.push(Role::Info, "Side agent", text.clone(), false, *at);
            self.stream = stream;
            self.replies += 1;
        }
    }
    pub fn activity(&self) -> impl ExactSizeIterator<Item = Activity<'_>> {
        self.items.iter().map(|i| Activity {
            role: i.role,
            title: if sc_core::approval::is_approval(&i.label) {
                i.label.as_str()
            } else {
                i.label
                    .split_once(" · ")
                    .map_or(i.label.as_str(), |(name, _)| name)
            },
            body: &i.text,
            open: i.open,
        })
    }
    pub fn attach(&self) -> ClientMsg {
        ClientMsg::Attach {
            session_id: self.info.session_id,
            after_seq: self.seq,
        }
    }
    #[cfg(test)]
    pub fn submit(&self, computer: Option<uuid::Uuid>, busy: bool, text: String) -> ClientMsg {
        self.submit_with_attachments(computer, busy, text, Vec::new())
    }
    pub fn submit_with_attachments(
        &self,
        computer: Option<uuid::Uuid>,
        busy: bool,
        text: String,
        attachments: Vec<sc_core::protocol::ImageAttachment>,
    ) -> ClientMsg {
        let session_id = self.info.session_id;
        let source = sc_core::queue::Source::User;
        match (computer, busy) {
            (Some(computer_id), true) => ClientMsg::ComputerQueueAdd {
                computer_id,
                session_id,
                text,
                source,
                attachments,
            },
            (Some(computer_id), false) => ClientMsg::ComputerSend {
                computer_id,
                session_id,
                text,
                attachments,
            },
            // Id:t sätts när meddelandet läggs i utkorgen.
            (None, true) => ClientMsg::QueueAdd {
                session_id,
                text,
                source,
                id: None,
                attachments,
            },
            (None, false) => self.start_with_attachments(text, attachments),
        }
    }
    pub fn start(&self, prompt: String) -> ClientMsg {
        self.start_with_attachments(prompt, Vec::new())
    }
    pub fn start_with_attachments(
        &self,
        prompt: String,
        attachments: Vec<sc_core::protocol::ImageAttachment>,
    ) -> ClientMsg {
        let s = &self.info;
        let instructions = format_instructions(self.workflow_text.as_deref());
        ClientMsg::start(RunSpec {
            session_id: s.session_id,
            provider: s.provider,
            model: s.model.clone(),
            workdir: s.workdir.clone(),
            prompt,
            resume: s.conversation_id.clone(),
            yolo: s.yolo,
            delegation: true,
            effort: s.effort.clone(),
            instructions: Some(instructions),
            edits_only: false,
            hidden: false,
            mode: if s.provider.modes().contains(&s.mode) {
                s.mode
            } else {
                RunMode::Manual
            },
            // Värden behåller chattens val.
            continue_on_reset: None,
            images: Vec::new(),
            attachments,
            account: None,
        })
    }
    fn push(&mut self, role: Role, label: &str, text: String, error: bool, at: i64) {
        self.push_with_images(role, label, text, error, at, Vec::new());
    }

    fn push_with_images(
        &mut self,
        role: Role,
        label: &str,
        text: String,
        error: bool,
        at: i64,
        images: Vec<slint::Image>,
    ) {
        self.stream = None;
        self.items.push(Item {
            at,
            role,
            open: false,
            label: label.into(),
            text,
            error,
            tool: None,
            images,
            own: false,
        });
    }
    /// Ett användarinlägg, märkt med vem som egentligen skrev det.
    fn push_user(&mut self, sender: &sc_core::Sender, label: &str, text: String, at: i64) {
        self.push(Role::User, label, text, false, at);
        self.items.last_mut().unwrap().own = sender.is_user();
    }
    pub fn history(&mut self, items: Vec<sc_core::protocol::HistoryItem>) {
        self.items.clear();
        self.expanded_runs.clear();
        self.rows.clear();
        self.window_start = None;
        self.rendered_items = 0;
        self.stream = None;
        self.seq = 0;
        self.dirty_from = 0;
        for item in items {
            let failed = item.role == Role::Error
                || (item.role == Role::Tool
                    && !sc_core::approval::is_approval(&item.label)
                    && sc_core::tools::parse_name(&item.label).1);
            let images: Vec<slint::Image> = item
                .images
                .iter()
                .filter_map(|att| {
                    let bytes = sc_core::attachments::decode_base64(&att.data_base64).ok()?;
                    crate::render::decode_thumbnail(&bytes, 960)
                })
                .collect();
            let sender = (item.role == Role::User)
                .then(|| sc_core::Sender::resolve(item.sender.as_ref(), &item.text));
            // En äldre dator skickar ingen avsändare och kallar allt för "You".
            let label = match &sender {
                Some(sender) if item.sender.is_none() => {
                    sender.heading(item.label == sc_core::queue::DURING_WORK)
                }
                _ => item.label,
            };
            self.push_with_images(item.role, &label, item.text, failed, item.at, images);
            self.items.last_mut().unwrap().own = sender.is_some_and(|s| s.is_user());
            if item.role == Role::Tool {
                let last = self.items.last_mut().unwrap();
                last.tool = Some(String::new());
                last.open = item.streaming;
            }
            if item.streaming {
                self.info.running = true;
                if item.role == Role::Assistant {
                    self.stream = Some(self.items.len() - 1);
                }
            }
        }
    }
    /// The VM numbers a chat's events from 1, so a 1 after later ones starts a replay of the
    /// whole chat. What got here first was live events sent before our Attach: start over,
    /// or the replay would be dropped as already seen.
    pub fn full_replay(&mut self, session_id: uuid::Uuid, seq: u64) -> bool {
        let restart = session_id == self.info.session_id && seq == 1 && self.seq > 0;
        if restart {
            self.history(vec![]);
            self.approvals = Default::default();
            self.context = (0, 0);
            self.replies = 0;
        }
        restart
    }
    pub fn apply(&mut self, msg: ServerMsg) {
        match msg {
            ServerMsg::Done {
                at,
                session_id,
                seq,
                status,
            } if session_id == self.info.session_id && seq > self.seq => {
                self.seq = seq;
                self.info.running = false;
                for (idx, item) in self.items.iter_mut().enumerate() {
                    if item.open {
                        item.open = false;
                        self.dirty_from = self.dirty_from.min(idx);
                    }
                }
                self.push(
                    Role::Info,
                    "Run",
                    match status {
                        RunStatus::Done => "Completed",
                        RunStatus::Cancelled => "Stopped",
                        _ => "Failed",
                    }
                    .into(),
                    status == RunStatus::Error,
                    at,
                );
            }
            ServerMsg::Error { message } => self.push(Role::Error, "Error", message, true, 0),
            ServerMsg::Event {
                at,
                session_id,
                seq,
                event,
            } if session_id == self.info.session_id && seq > self.seq => {
                self.seq = seq;
                // En fristående Text- eller statushändelse efter Done (t.ex. kvotnotis)
                // får inte få chatten att se ut som om en tur kör.
                if !matches!(
                    event,
                    E::Text { .. }
                        | E::Limits { .. }
                        | E::Context { .. }
                        | E::Model { .. }
                        | E::Usage { .. }
                        | E::Finished { .. }
                        | E::Log { .. }
                        | E::Unknown
                ) {
                    self.info.running = true;
                }
                self.approvals.apply(&event);
                #[cfg(debug_assertions)]
                match &event {
                    E::ApprovalRequested { .. } => println!("e2e: approval requested"),
                    E::ApprovalResolved { answer, .. } => println!(
                        "e2e: approval {}",
                        if answer.allow { "approved" } else { "denied" }
                    ),
                    _ => {}
                }
                match event {
                    E::Limits { windows } if seq > self.quota_after && !windows.is_empty() => {
                        self.quota = crate::usage::short(&windows);
                    }
                    E::Context { used, window } => {
                        self.context.0 = used;
                        if window > 0 {
                            self.context.1 = window;
                        }
                    }
                    E::Model { model, effort } => self.used = Some((model, effort)),
                    E::User {
                        text,
                        during_work,
                        sender,
                    } => {
                        self.plan_dismissed &= during_work;
                        if self.info.title.is_empty() {
                            self.info.title = text.chars().take(80).collect();
                        }
                        let stream = self.stream;
                        let sender = sc_core::Sender::resolve(sender.as_ref(), &text);
                        let label = sender.heading(during_work);
                        self.push_user(&sender, &label, text, at);
                        if during_work {
                            self.stream = stream;
                        }
                    }
                    E::Started { conversation_id } => {
                        self.info.conversation_id = Some(conversation_id)
                    }
                    E::TextDelta { text } => {
                        if let Some(i) = self.stream {
                            self.dirty_from = self.dirty_from.min(i);
                            self.items[i].text.push_str(&text)
                        } else {
                            self.push(Role::Assistant, self.info.provider.label(), text, false, at);
                            self.stream = Some(self.items.len() - 1)
                        }
                    }
                    E::Text { text } => {
                        if let Some(i) = self.stream.take() {
                            self.dirty_from = self.dirty_from.min(i);
                            self.items[i].text = text
                        } else {
                            self.push(Role::Assistant, self.info.provider.label(), text, false, at)
                        }
                    }
                    E::Image { caption, image } => {
                        let imgs: Vec<slint::Image> =
                            sc_core::attachments::decode_base64(&image.data_base64)
                                .ok()
                                .and_then(|bytes| crate::render::decode_thumbnail(&bytes, 960))
                                .into_iter()
                                .collect();
                        self.push_with_images(
                            Role::Assistant,
                            self.info.provider.label(),
                            caption,
                            false,
                            at,
                            imgs,
                        );
                    }
                    E::ApprovalResolved {
                        request,
                        answer,
                        by,
                        at: resolved_at,
                    } => {
                        // Older events are already part of `info.mode`.
                        if answer.allow
                            && request.is_plan()
                            && seq > self.info.last_seq
                            && self.info.mode == RunMode::Plan
                        {
                            self.info.mode = RunMode::Manual;
                        }
                        let entry = sc_core::approval::format_resolved(&request, &answer, &by);
                        let text = sc_core::approval::compact_text(&entry.body, &entry.detail);
                        let stream = self.stream;
                        self.push(Role::Tool, &entry.title, text, false, resolved_at);
                        self.items.last_mut().unwrap().tool = Some(String::new());
                        self.stream = stream;
                    }
                    E::ToolCall { id, name, input } => {
                        self.push(Role::Tool, &name, summary(&input), false, at);
                        let item = self.items.last_mut().unwrap();
                        item.open = true;
                        item.tool = Some(id);
                    }
                    E::ToolResult {
                        id,
                        output,
                        is_error,
                    } => {
                        let result = if is_error { "Failed" } else { "Done" };
                        if let Some((index, item)) = self
                            .items
                            .iter_mut()
                            .enumerate()
                            .rev()
                            .find(|(_, i)| i.open && i.tool.as_ref() == Some(&id))
                        {
                            self.dirty_from = self.dirty_from.min(index);

                            item.open = false;
                            item.error = is_error;
                            item.label.push_str(&format!(" · {result}"));
                            if !output.trim().is_empty() {
                                item.text.push_str(&format!("\n{}", summary(&output)));
                            }
                        } else {
                            self.push(Role::Tool, result, summary(&output), is_error, at);
                            self.items.last_mut().unwrap().tool = Some(id);
                        }
                    }
                    E::Error { message, .. } => self.push(Role::Error, "Error", message, true, at),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
#[test]
fn computer_history_can_resume_a_partial_reply() {
    use sc_core::protocol::HistoryItem;
    let mut c = Chat::new(crate::session("p", 0, "", false), None, None);
    c.seq = 250;
    c.history(vec![HistoryItem {
        role: Role::Assistant,
        label: "Claude".into(),
        sender: None,
        text: "Hel".into(),
        at: 123,
        streaming: true,
        images: Vec::new(),
    }]);
    c.apply(ServerMsg::Event {
        session_id: c.info.session_id,
        at: 124,
        seq: 1,
        event: E::TextDelta { text: "lo".into() },
    });
    assert_eq!(c.items.len(), 1);
    assert_eq!(c.items[0].text, "Hello");
    assert_eq!(c.items[0].at, 123);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continue_needs_history_and_nothing_to_wait_for() {
        let mut chat = Chat::new(crate::session("/repo", 0, "", false), None, None);
        assert!(!chat.can_continue(), "new chat");
        chat.push(Role::User, "You", "Fix it".into(), false, 0);
        assert!(chat.can_continue());
        chat.info.running = true;
        assert!(!chat.can_continue());
        chat.info.running = false;
        chat.info.helper_running = 1;
        assert!(!chat.can_continue(), "waiting for a helper");
        chat.info.helper_running = 0;
        chat.approvals.apply(&E::ApprovalRequested {
            request: sc_core::ApprovalRequest {
                id: "a".into(),
                session_id: chat.info.session_id,
                tool: "Bash".into(),
                summary: "ls".into(),
                input_json: "{}".into(),
                created_at: 0,
            },
        });
        assert!(!chat.can_continue(), "an approval is waiting");
    }
    #[test]
    fn a_plan_chat_starts_with_start_plan_until_the_plan_is_approved() {
        let mut chat = Chat::new(crate::session("/repo", 0, "", false), None, None);
        chat.info.mode = RunMode::Plan;
        let ClientMsg::StartPlan { run } = chat.start("plan".into()) else {
            panic!()
        };
        assert_eq!(run.mode, RunMode::Plan);
        let session_id = chat.info.session_id;
        chat.apply(ServerMsg::Event {
            at: 0,
            session_id,
            seq: 1,
            event: E::ApprovalResolved {
                request: Box::new(sc_core::ApprovalRequest {
                    id: "p".into(),
                    session_id,
                    tool: sc_core::approval::EXIT_PLAN_MODE.into(),
                    summary: "Plan".into(),
                    input_json: "{}".into(),
                    created_at: 0,
                }),
                answer: sc_core::ApprovalAnswer::new("p".into(), true, false),
                by: "Android".into(),
                at: 1,
            },
        });
        assert!(matches!(chat.start("go".into()), ClientMsg::Start { .. }));
        // Codex also supports plan mode.
        chat.info.provider = sc_core::Provider::Codex;
        chat.info.mode = RunMode::Plan;
        let ClientMsg::StartPlan { run } = chat.start("plan with codex".into()) else {
            panic!()
        };
        assert_eq!(run.mode, RunMode::Plan);
        chat.apply(ServerMsg::Event {
            at: 2,
            session_id,
            seq: 2,
            event: E::Text {
                text: "1. Do the thing".into(),
            },
        });
        assert!(chat.plan_ready());
    }

    #[test]
    fn approval_replay_cannot_reopen_a_resolved_card() {
        let mut chat = Chat::new(crate::session("/repo", 0, "", false), None, None);
        let session_id = chat.info.session_id;
        let request = sc_core::ApprovalRequest {
            id: "req".into(),
            session_id,
            tool: "Bash".into(),
            summary: "gh --version".into(),
            input_json: "{}".into(),
            created_at: 123,
        };
        let msg = ServerMsg::Event {
            session_id,
            seq: 1,
            at: 123,
            event: E::ApprovalRequested {
                request: request.clone(),
            },
        };
        chat.apply(msg.clone());
        assert_eq!(chat.approvals.card(), Some(&request));
        let answer = sc_core::ApprovalAnswer::new(request.id.clone(), true, true);
        chat.apply(ServerMsg::Event {
            session_id,
            seq: 2,
            at: 124,
            event: E::ApprovalResolved {
                request: Box::new(request),
                answer,
                by: "Desktop".into(),
                at: 124,
            },
        });
        chat.apply(msg);
        assert!(chat.approvals.pending.is_empty());
        assert!(chat.approvals.card().is_none());
        assert_eq!(chat.items.len(), 1);
        assert_eq!(chat.items[0].label, "Approved · Bash");
        let lines: Vec<_> = chat.items[0].text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "gh --version");
        // The time is added when the row is drawn, not stored in the text.
        assert_eq!(lines[1], "Desktop");
        chat.toggle_run(0);
        let rows = sc_core::tools::group(&chat.tool_entries(), false);
        let sc_core::tools::Row::ToolRun(run) = &rows[0] else {
            panic!("expected approval row");
        };
        let step =
            slint::Model::row_data(&crate::render::tool_run(run, &chat.items, true).steps, 0)
                .unwrap();
        assert_eq!(
            step.detail.as_str(),
            format!("Desktop · {}", sc_core::message_time::label(124))
        );
    }

    #[test]
    fn phone_auto_approval_and_streaming_text_after_approval() {
        let mut chat = Chat::new(crate::session("/repo", 0, "", false), None, None);
        let session_id = chat.info.session_id;
        let req = sc_core::ApprovalRequest {
            id: "auto".into(),
            session_id,
            tool: "Bash".into(),
            summary: "cargo test".into(),
            input_json: r#"{"command":"cargo test"}"#.into(),
            created_at: 100,
        };
        chat.apply(ServerMsg::Event {
            session_id,
            seq: 1,
            at: 100,
            event: E::TextDelta {
                text: "Running ".into(),
            },
        });
        chat.apply(ServerMsg::Event {
            session_id,
            seq: 2,
            at: 101,
            event: E::ApprovalResolved {
                request: Box::new(req.clone()),
                answer: sc_core::ApprovalAnswer::new("auto".into(), true, false),
                by: "Chat rule".into(),
                at: 101,
            },
        });
        assert!(chat.approvals.card().is_none());
        chat.apply(ServerMsg::Event {
            session_id,
            seq: 3,
            at: 102,
            event: E::TextDelta {
                text: "tests.".into(),
            },
        });
        chat.apply(ServerMsg::Event {
            session_id,
            seq: 4,
            at: 103,
            event: E::Text {
                text: "Running tests.".into(),
            },
        });
        assert_eq!(chat.items.len(), 2);
        assert_eq!(chat.items[0].role, Role::Assistant);
        assert_eq!(chat.items[0].text, "Running tests.");
        assert_eq!(chat.items[1].role, Role::Tool);
        assert_eq!(chat.items[1].label, "Auto-approved · Bash");
        let rows = sc_core::tools::group(&chat.tool_entries(), false);
        assert_eq!(rows.len(), 2);
        let sc_core::tools::Row::ToolRun(run) = &rows[1] else {
            panic!("expected grouped approval row");
        };
        assert_eq!(run.summary, "1 approved");

        // Relay history with the same two lines renders identically via render::tool_run.
        let mut from_history = Chat::new(crate::session("/repo", 0, "", false), None, None);
        let entry = sc_core::approval::format_resolved(
            &req,
            &sc_core::ApprovalAnswer::new("auto".into(), false, false),
            "Phone",
        );
        let compact = sc_core::approval::compact_text(&entry.body, &entry.detail);
        from_history.history(vec![sc_core::protocol::HistoryItem {
            role: Role::Tool,
            label: entry.title.clone(),
            sender: None,
            text: compact.clone(),
            at: 101,
            streaming: false,
            images: Vec::new(),
        }]);
        let hrows = sc_core::tools::group(&from_history.tool_entries(), false);
        let sc_core::tools::Row::ToolRun(hrun) = &hrows[0] else {
            panic!("expected grouped history row");
        };
        let bubble = crate::render::tool_run(hrun, &from_history.items, true);
        let step = slint::Model::row_data(&bubble.steps, 0).unwrap();
        assert_eq!(step.name.as_str(), "Denied · Bash");
        assert_eq!(step.summary.as_str(), "cargo test");
        assert_eq!(entry.detail, "Phone");
        assert_eq!(
            step.detail.as_str(),
            format!("Phone · {}", sc_core::message_time::label(101))
        );
        assert!(step.denied);
        assert!(!step.failed);
    }

    #[test]
    fn replay_and_resume() {
        use sc_core::workflow_text::LEADER;
        let session_id = Uuid::nil();
        let mut c = Chat::new(
            super::super::session("/repo", 0, "", false),
            Some("leader".into()),
            Some(LEADER.into()),
        );
        c.info.session_id = session_id;
        for (i, event) in [
            E::User {
                sender: None,
                during_work: false,
                text: "hello".into(),
            },
            E::Started {
                conversation_id: "abc".into(),
            },
            E::TextDelta { text: "a".into() },
            E::TextDelta { text: "b".into() },
            E::Text {
                text: "final".into(),
            },
            E::ToolCall {
                id: "1".into(),
                name: "Read".into(),
                input: "file".into(),
            },
            E::ToolResult {
                id: "1".into(),
                output: "missing\nmore".into(),
                is_error: true,
            },
        ]
        .into_iter()
        .enumerate()
        {
            let msg = ServerMsg::Event {
                session_id,
                seq: i as u64 + 1,
                at: 100 + i as i64,
                event,
            };
            c.apply(msg.clone());
            c.apply(msg);
            if i == 3 {
                assert_eq!(c.items[1].text, "ab");
            }
        }
        assert!(c.info.running);
        assert_eq!(c.items.len(), 3);
        assert_eq!(c.items[1].text, "final");
        assert_eq!(c.items[1].at, 102);
        assert!(c.items[2].error);
        assert_eq!(c.items[2].text, "file\nmissing");
        c.apply(ServerMsg::Done {
            at: 108,
            session_id,
            seq: 8,
            status: RunStatus::Done,
        });
        assert!(!c.info.running);
        assert_eq!(c.items.last().unwrap().at, 108);
        assert_eq!(
            c.attach(),
            ClientMsg::Attach {
                session_id,
                after_seq: 8
            }
        );
        let ClientMsg::Start { run } = c.start("next".into()) else {
            panic!()
        };
        assert_eq!(run.resume.as_deref(), Some("abc"));
        assert!(run.instructions.unwrap().ends_with(LEADER.trim()));
    }

    #[test]
    fn quota_snapshot_survives_replay_and_live_limits_replace_it() {
        let mut c = Chat::new(
            crate::session("/repo", 0, "", false),
            Some("leader".into()),
            Some(sc_core::workflow_text::LEADER.into()),
        );
        c.info.last_seq = 3;
        c.set_quota(Some(&"5h 31%".to_string()));
        let limits = E::Limits {
            windows: vec![sc_core::LimitWindow {
                name: "5 hours".into(),
                used_percent: 43.,
                resets_at: None,
            }],
        };
        for (i, event) in [
            limits.clone(),
            E::Context {
                used: 100,
                window: 1_000_000,
            },
            E::Context {
                used: 45_000,
                window: 0,
            },
            limits,
        ]
        .into_iter()
        .enumerate()
        {
            c.apply(ServerMsg::Event {
                session_id: c.info.session_id,
                seq: i as u64 + 1,
                at: 100 + i as i64,
                event,
            });
            assert_eq!(c.quota, if i < 3 { "5h 31%" } else { "5h 43%" });
        }
        assert_eq!(
            crate::usage::context(c.context.0, c.context.1),
            "Context 45k / 1.0M"
        );
        assert!(c.items.is_empty());
    }

    #[test]
    fn existing_session_without_leader() {
        let mut info = crate::session("/work", 1, "model", true);
        info.conversation_id = Some("previous".into());
        let mut chat = Chat::new(info.clone(), None, None);
        chat.apply(ServerMsg::Event {
            session_id: uuid::Uuid::new_v4(),
            seq: 7,
            at: 0,
            event: E::User {
                sender: None,
                during_work: false,
                text: "unrelated".into(),
            },
        });
        assert_eq!(chat.seq, 0);
        assert!(chat.items.is_empty());
        let ClientMsg::Start { run } = chat.start("continue".into()) else {
            panic!()
        };
        assert_eq!(
            run.instructions.as_deref(),
            Some(sc_core::workflows::format_instructions(None).as_str())
        );
        assert_eq!(run.session_id, info.session_id);
        assert_eq!(run.provider, info.provider);
        assert_eq!(run.workdir, info.workdir);
        assert_eq!(run.model, info.model);
        assert_eq!(run.resume, info.conversation_id);
        assert!(run.yolo && run.delegation);
    }

    #[test]
    fn instructions_built_from_selected_workflow() {
        use sc_core::workflow_text::QUESTION_PROTOCOL;
        let info = crate::session("/repo", 0, "", false);

        // No workflow -> default format_instructions(None).
        let none_chat = Chat::new(info.clone(), None, None);
        let ClientMsg::Start { run } = none_chat.start("hello".into()) else {
            panic!()
        };
        assert_eq!(
            run.instructions.as_deref(),
            Some(sc_core::workflows::format_instructions(None).as_str())
        );

        // Custom workflow -> QUESTION_PROTOCOL + workflow text.
        let body = "# Security Audit\n\nCheck every input for injection.";
        let custom_chat = Chat::new(info, Some("security".into()), Some(body.into()));
        let ClientMsg::Start { run } = custom_chat.start("audit".into()) else {
            panic!()
        };
        let inst = run.instructions.unwrap();
        assert!(inst.starts_with(QUESTION_PROTOCOL));
        assert!(inst.contains("Follow this workflow chosen by the user:"));
        assert!(inst.ends_with(body));
    }

    #[test]
    fn image_event_decodes_and_appends_assistant_screenshot() {
        let mut img = image::RgbaImage::new(2, 2);
        img.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let att = sc_core::attachments::encode_png_attachment("shot.png", png.get_ref()).unwrap();

        let mut c = Chat::new(crate::session("/repo", 0, "", false), None, None);
        let id = c.info.session_id;
        c.apply(ServerMsg::Event {
            session_id: id,
            seq: 1,
            at: 100,
            event: E::Image {
                caption: "Preview".into(),
                image: att,
            },
        });
        assert_eq!(c.items.len(), 1);
        assert_eq!(c.items[0].role, Role::Assistant);
        assert_eq!(c.items[0].text, "Preview");
        assert_eq!(c.items[0].images.len(), 1);
    }

    #[test]
    fn text_event_after_done_shows_notice_without_making_chat_busy() {
        let mut c = Chat::new(crate::session("/repo", 0, "", false), None, None);
        let id = c.info.session_id;
        c.apply(ServerMsg::Event {
            session_id: id,
            seq: 1,
            at: 100,
            event: E::User {
                sender: None,
                during_work: false,
                text: "run".into(),
            },
        });
        assert!(c.info.running);
        c.apply(ServerMsg::Event {
            session_id: id,
            seq: 2,
            at: 101,
            event: E::Error {
                quota: true,
                message: "Quota exhausted.".into(),
            },
        });
        c.apply(ServerMsg::Done {
            session_id: id,
            seq: 3,
            at: 102,
            status: RunStatus::Error,
        });
        assert!(!c.info.running);
        c.apply(ServerMsg::Event {
            session_id: id,
            seq: 4,
            at: 105,
            event: E::Text {
                text: "Will continue automatically at 2026-12-25 22:00 +01:00 (in 1h 0m).".into(),
            },
        });
        assert!(!c.info.running, "post-Done Text must not mark chat busy");
        assert_eq!(c.seq, 4);
        assert!(
            c.items
                .last()
                .is_some_and(|i| i.text.contains("Will continue automatically at "))
        );
    }
}

#[test]
fn only_the_users_own_messages_are_shown_as_theirs() {
    use sc_core::Sender;
    let mut c = Chat::new(crate::session("p", 0, "", false), None, None);
    let session_id = c.info.session_id;
    let agent = Sender::chat(sc_core::Provider::Codex, "Build");
    let incoming = "[Message from chat \"Build\" (x, local)]\nhi";
    for (seq, sender, during_work, text) in [
        (1, Some(Sender::User), false, incoming),
        (2, Some(agent.clone()), false, "go"),
        (3, Some(Sender::App), true, "wake"),
        // En äldre daemon skickar ingen avsändare.
        (4, None, false, incoming),
    ] {
        c.apply(ServerMsg::Event {
            session_id,
            at: 0,
            seq,
            event: E::User {
                text: text.into(),
                during_work,
                sender,
            },
        });
    }
    let shown: Vec<_> = c.items.iter().map(|i| (i.label.as_str(), i.own)).collect();
    assert_eq!(
        shown,
        [
            ("You", true),
            ("Codex · Build", false),
            ("SimpleCoding · sent during work", false),
            ("Agent · Build", false),
        ]
    );
    // Historik från en dator: samma sak, även från en äldre som kallar allt "You".
    let item = |label: &str, sender, text: &str| sc_core::protocol::HistoryItem {
        role: Role::User,
        label: label.into(),
        sender,
        text: text.into(),
        at: 0,
        streaming: false,
        images: Vec::new(),
    };
    c.history(vec![
        item("Codex · Build", Some(agent), "go"),
        item("You", None, incoming),
        item("You", None, "mine"),
    ]);
    let shown: Vec<_> = c.items.iter().map(|i| (i.label.as_str(), i.own)).collect();
    assert_eq!(
        shown,
        [
            ("Codex · Build", false),
            ("Agent · Build", false),
            ("You", true),
        ]
    );
}

#[test]
fn busy_composer_routes_to_queue_owner() {
    let c = Chat::new(crate::session("/repo", 0, "", false), None, None);
    let host = uuid::Uuid::new_v4();
    assert!(
        matches!(c.submit(None,true,"a".into()),ClientMsg::QueueAdd{session_id,..} if session_id==c.info.session_id)
    );
    assert!(
        matches!(c.submit(Some(host),true,"b".into()),ClientMsg::ComputerQueueAdd{computer_id,..} if computer_id==host)
    );
    assert!(matches!(
        c.submit(None, false, "c".into()),
        ClientMsg::Start { .. }
    ));
}

#[test]
fn a_full_replay_replaces_live_events_that_came_first() {
    let mut c = Chat::new(crate::session("p", 0, "", false), None, None);
    let id = c.info.session_id;
    let event = |seq, text: &str| ServerMsg::Event {
        session_id: id,
        at: 0,
        seq,
        event: E::Text { text: text.into() },
    };
    // A live event overtakes the replay we asked for.
    c.apply(event(3, "third"));
    for (seq, text) in [(1, "first"), (2, "second"), (3, "third")] {
        assert_eq!(c.full_replay(id, seq), seq == 1);
        c.apply(event(seq, text));
    }
    let texts: Vec<_> = c.items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(texts, ["first", "second", "third"]);
    // Another chat's replay changes nothing.
    assert!(!c.full_replay(uuid::Uuid::new_v4(), 1));
}

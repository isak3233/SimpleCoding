use super::*;
use rusqlite::OptionalExtension;
use sc_core::queue::{Queue, Source};

impl EventLog {
    pub(super) fn queue(&self, id: Uuid) -> anyhow::Result<Queue> {
        let json: Option<String> = self
            .0
            .query_row(
                "SELECT items FROM queues WHERE session_id=?",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(match json {
            Some(s) => serde_json::from_str(&s)?,
            None => Queue::default(),
        })
    }
    pub(super) fn set_mode(&self, id: Uuid, mode: RunMode) -> anyhow::Result<()> {
        let Some(mut spec) = self.template(id)? else {
            return Ok(());
        };
        spec.mode = mode;
        self.0.execute(
            "UPDATE sessions SET template=? WHERE session_id=?",
            params![serde_json::to_string(&spec)?, id.to_string()],
        )?;
        Ok(())
    }
    pub(super) fn set_settings(
        &self,
        id: Uuid,
        s: &sc_core::protocol::ChatSettings,
        instructions: Option<String>,
    ) -> anyhow::Result<()> {
        let Some(mut spec) = self.template(id)? else {
            return Ok(());
        };
        // `""` är standardmodellen eller -nivån.
        let or_default = |v: &String| Some(v.clone()).filter(|v| !v.is_empty());
        if let Some(model) = &s.model {
            spec.model = or_default(model);
        }
        if let Some(effort) = &s.effort {
            spec.effort = or_default(effort);
        }
        if let Some(mode) = s.mode {
            spec.mode = mode;
        }
        if let Some(yolo) = s.yolo {
            spec.yolo = yolo;
        }
        if let Some(on) = s.continue_on_reset {
            spec.continue_on_reset = Some(on);
        }
        if instructions.is_some() {
            spec.instructions = instructions;
        }
        self.0.execute(
            "UPDATE sessions SET template=?, model=?, yolo=? WHERE session_id=?",
            params![
                serde_json::to_string(&spec)?,
                spec.model,
                spec.yolo,
                id.to_string()
            ],
        )?;
        Ok(())
    }
    pub(super) fn is_paused(&self, id: Uuid) -> anyhow::Result<bool> {
        Ok(self
            .0
            .query_row(
                "SELECT paused FROM sessions WHERE session_id=?",
                [id.to_string()],
                |r| r.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false))
    }
    pub(super) fn template(&self, id: Uuid) -> anyhow::Result<Option<RunSpec>> {
        let row = self
            .0
            .query_row(
                "SELECT template, conversation_id, workdir, provider, model, yolo
             FROM sessions WHERE session_id=? AND deleted_at IS NULL",
                [id.to_string()],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, bool>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((template, resume, workdir, provider, model, yolo)) = row else {
            return Ok(None);
        };
        let mut spec: RunSpec = if let Some(json) = template {
            serde_json::from_str(&json)?
        } else {
            // Chats created before queue support have no stored workflow.
            RunSpec {
                session_id: id,
                workdir,
                provider: sc_core::Provider::from_id(&provider)
                    .ok_or_else(|| anyhow::anyhow!("Unknown provider for {id}"))?,
                model,
                yolo,
                prompt: String::new(),
                resume: None,
                delegation: true,
                effort: None,
                instructions: None,
                edits_only: false,
                hidden: false,
                mode: RunMode::Manual,
                continue_on_reset: None,
                images: Vec::new(),
                attachments: Vec::new(),
                account: None,
            }
        };
        spec.yolo |= yolo;
        spec.resume = resume.or(spec.resume);
        Ok(Some(spec))
    }
    /// Har id:t tagits emot? Även om meddelandet har levererats sedan dess.
    fn was_received(&self, id: Uuid) -> rusqlite::Result<bool> {
        self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM received WHERE id=?)",
            [id.to_string()],
            |r| r.get(0),
        )
    }
    /// Sparar kön och id:t i samma transaktion, så att ett omskick aldrig möts av ett
    /// mottaget id utan sitt meddelande.
    fn accept(&self, session: Uuid, id: Uuid, q: &Queue) -> anyhow::Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO received(id,session_id) VALUES (?,?)",
            params![id.to_string(), session.to_string()],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO queues(session_id,items) VALUES (?,?)",
            params![session.to_string(), serde_json::to_string(q)?],
        )?;
        tx.execute(
            "DELETE FROM received WHERE rowid <= (SELECT MAX(rowid) FROM received) - 5000",
            [],
        )?;
        Ok(tx.commit()?)
    }
    fn received(&self, session: Uuid) -> anyhow::Result<Vec<Uuid>> {
        let mut q = self
            .0
            .prepare("SELECT id FROM received WHERE session_id=? ORDER BY rowid DESC LIMIT 100")?;
        let ids = q.query_map([session.to_string()], |r| r.get::<_, String>(0))?;
        ids.map(|id| Ok(Uuid::parse_str(&id?)?)).collect()
    }
    pub(super) fn queued_sessions(&self) -> anyhow::Result<Vec<Uuid>> {
        let mut q = self.0.prepare("SELECT session_id FROM queues")?;
        let ids = q.query_map([], |r| r.get::<_, String>(0))?;
        ids.map(|id| Ok(Uuid::parse_str(&id?)?)).collect()
    }
    pub(super) fn has_update_start(&self, id: Uuid) -> rusqlite::Result<bool> {
        self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM update_starts WHERE session_id=?)",
            [id.to_string()],
            |r| r.get(0),
        )
    }
}
impl Daemon {
    pub(super) fn snapshot(&self, session_id: Uuid) -> ServerMsg {
        let log = self.log.lock().unwrap();
        match log
            .queue(session_id)
            .and_then(|q| Ok((q, log.received(session_id)?)))
        {
            Ok((q, received)) => ServerMsg::Queue {
                session_id,
                items: q.0,
                received: Some(received),
            },
            Err(e) => ServerMsg::Error {
                message: e.to_string(),
            },
        }
    }
    pub(super) fn save(&self, id: Uuid, q: Queue) -> anyhow::Result<()> {
        let log = self.log.lock().unwrap();
        log.0.execute(
            "INSERT OR REPLACE INTO queues(session_id,items) VALUES (?,?)",
            params![id.to_string(), serde_json::to_string(&q)?],
        )?;
        let received = Some(log.received(id)?);
        let _ = self.tx.send(ServerMsg::Queue {
            session_id: id,
            items: q.0,
            received,
        });
        Ok(())
    }
    /// Drops what chats without Full access queued for a chat that has it, and tells their
    /// waiters. What a turn already holds cannot be taken back. The caller saves the queue.
    fn drop_limited(&self, id: Uuid, q: &mut Queue) -> bool {
        let dropped = !q.drop_no_full_access().is_empty();
        if dropped {
            self.chat_link
                .notify_waiters(id, chat_link::WaitSignal::AccessDenied);
        }
        dropped
    }
    /// Lägger in köade meddelanden i Claudes pågående tur. De står kvar i kön tills
    /// turen bekräftat att den läst dem (`delivered`).
    fn hand_over(&self, id: Uuid, run: &Run, q: &mut Queue) -> anyhow::Result<bool> {
        // Valdes plan-läge efter att turen startade får texten inte in i den, för
        // turen får ändra filer. Den väntar och startar en plan-tur. Samma sak när Full
        // access stängts av under en tur med det.
        let template = self.log.lock().unwrap().template(id)?;
        let full_setting = template.as_ref().is_some_and(|t| t.yolo);
        let hold = template.is_some_and(|t| {
            (run.mode != RunMode::Plan && t.mode == RunMode::Plan) || (run.yolo && !t.yolo)
        });
        if run.provider != sc_core::Provider::Claude || run.compact || hold {
            return Ok(false);
        }
        // Full access now, in this turn or in the chat's setting: nothing that a chat without
        // it queued may go in.
        let full = run.yolo || full_setting;
        let mut changed = full && self.drop_limited(id, q);
        for m in q.0.iter_mut().filter(|m| !m.sent) {
            if !run.handle.inject_queued(m.id, &m.text_during_work()) {
                break;
            }
            m.sent = true;
            changed = true;
        }
        Ok(changed)
    }
    /// Som `hand_over` för det som redan står i kö.
    pub(super) fn hand_over_queued(
        &self,
        runs: &HashMap<Uuid, Run>,
        id: Uuid,
    ) -> anyhow::Result<()> {
        let Some(run) = runs.get(&id) else {
            return Ok(());
        };
        let mut q = self.log.lock().unwrap().queue(id)?;
        if self.hand_over(id, run, &mut q)? {
            self.save(id, q)?;
        }
        Ok(())
    }
    /// Turen har läst meddelandet: nu lämnar det kön och syns i chatten.
    pub(super) fn delivered(
        &self,
        id: Uuid,
        provider: sc_core::Provider,
        key: Uuid,
    ) -> anyhow::Result<()> {
        let _runs = self.runs.lock().unwrap();
        let mut q = self.log.lock().unwrap().queue(id)?;
        let Some(m) = q.remove(key) else {
            return Ok(());
        };
        self.emit(id, provider, |seq| ServerMsg::Event {
            session_id: id,
            seq,
            at: sc_core::now(),
            event: AgentEvent::User {
                sender: Some(m.sender()),
                during_work: true,
                text: m.text,
            },
        });
        self.save(id, q)
    }
    /// Turen är slut. Det den inte bekräftat går med nästa.
    pub(super) fn unsend(&self, id: Uuid) -> anyhow::Result<bool> {
        let mut q = self.log.lock().unwrap().queue(id)?;
        let changed = q.reset_sent();
        if changed {
            self.save(id, q)?;
        }
        Ok(changed)
    }
    pub(super) fn defer_start(&self, run: &RunSpec) -> anyhow::Result<()> {
        let log = self.log.lock().unwrap();
        anyhow::ensure!(!log.is_deleted(run.session_id), "{DELETED}");
        // A hidden or side turn must retain its exact RunSpec and must not create
        // a visible session before it runs. Further messages go in the usual queue.
        if log.0.execute(
            "INSERT OR IGNORE INTO update_starts(session_id,spec) VALUES (?,?)",
            params![run.session_id.to_string(), serde_json::to_string(run)?],
        )? == 0
        {
            let mut queue = log.queue(run.session_id)?;
            queue.add(run.prompt.clone(), Source::User);
            drop(log);
            self.save(run.session_id, queue)?;
        }
        Ok(())
    }

    pub(super) fn resume_update_starts(
        self: &Arc<Self>,
        runs: &mut HashMap<Uuid, Run>,
    ) -> anyhow::Result<()> {
        let saved = {
            let log = self.log.lock().unwrap();
            let mut stmt = log
                .0
                .prepare("SELECT spec FROM update_starts ORDER BY rowid")?;
            stmt.query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for saved in saved {
            let run: RunSpec = serde_json::from_str(&saved)?;
            let id = run.session_id;
            let provider = run.provider;
            match self.start_locked(run, runs, None) {
                Ok(()) => self.hand_over_queued(runs, id)?,
                Err(e) => start_failed(self, id, provider, e),
            }
            self.log.lock().unwrap().0.execute(
                "DELETE FROM update_starts WHERE session_id=?",
                [id.to_string()],
            )?;
        }
        Ok(())
    }
    /// Anropas när tjänsten har startat. Förfallna väckningar körs först, sedan väntande
    /// kvotsäkerhetsnät och meddelanden som en död tur inte hann läsa.
    pub fn resume(self: &Arc<Self>) {
        if self.await_health_check(super::update::WATCHDOG) {
            return;
        }
        self.poll_wakeups();
        self.resume_pending_quota_safety_nets();
        let mut runs = self.runs.lock().unwrap();
        let updated = self
            .log
            .lock()
            .unwrap()
            .0
            .query_row("SELECT EXISTS(SELECT 1 FROM update_resume)", [], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap_or(false);
        if let Err(e) = self.resume_update_starts(&mut runs) {
            eprintln!("VM update: {e}");
            return;
        }
        let ids = self.log.lock().unwrap().queued_sessions();
        let resume = |runs: &mut HashMap<Uuid, Run>, id| -> anyhow::Result<()> {
            // En hjälpagents tur väcks inte efter en omstart; kön ligger kvar.
            let helper = self
                .store()
                .is_some_and(|s| matches!(s.task(id), Ok(Some(_))));
            if !runs.contains_key(&id) && (self.unsend(id)? && !helper || updated) {
                self.advance(runs, id, false)?;
            }
            Ok(())
        };
        if let Err(e) = ids.and_then(|ids| ids.into_iter().try_for_each(|id| resume(&mut runs, id)))
        {
            eprintln!("Queue: {e}");
        } else if updated {
            let _ = self
                .log
                .lock()
                .unwrap()
                .0
                .execute("DELETE FROM update_resume", []);
        }
        drop(runs);
        self.poll_task_reports();
    }
    /// Atomically enqueues a chat-to-chat message while the caller holds `self.runs`.
    pub(super) fn enqueue_chat_locked(
        &self,
        _runs: &HashMap<Uuid, Run>,
        session_id: Uuid,
        text: String,
        no_full_access: bool,
        sender: sc_core::Sender,
    ) -> anyhow::Result<Uuid> {
        let mut q = self.log.lock().unwrap().queue(session_id)?;
        let queue_id = q.add_from(text, sender);
        if no_full_access {
            q.mark_no_full_access(queue_id);
        }
        self.save(session_id, q)?;
        Ok(queue_id)
    }
    pub(super) fn change(self: &Arc<Self>, msg: ClientMsg) -> anyhow::Result<()> {
        let mut runs = self.runs.lock().unwrap();
        let id = match &msg {
            ClientMsg::QueueAdd { session_id, .. }
            | ClientMsg::QueueRemove { session_id, .. }
            | ClientMsg::QueueSendNow { session_id, .. } => *session_id,
            _ => return Ok(()),
        };
        if self.log.lock().unwrap().is_deleted(id) {
            return Ok(());
        }
        let mut q = self.log.lock().unwrap().queue(id)?;
        let force = matches!(msg, ClientMsg::QueueSendNow { .. });
        let key = match msg {
            ClientMsg::QueueRemove { id: key, .. } => {
                if q.recall(key)
                    && let Some(r) = runs.get_mut(&id)
                    && r.restart == Some(key)
                {
                    r.restart = None;
                }
                self.save(id, q)?;
                self.chat_link
                    .notify_waiters(id, chat_link::WaitSignal::QueueChanged);
                return Ok(());
            }
            ClientMsg::QueueAdd {
                text,
                source,
                id: chosen,
                attachments,
                ..
            } if !text.trim().is_empty() || !attachments.is_empty() => {
                let key = chosen.unwrap_or_else(Uuid::new_v4);
                if chosen.is_some() && self.log.lock().unwrap().was_received(key)? {
                    // Redan mottaget: svara med kön, så att klienten slutar skicka.
                    return self.save(id, q);
                }
                let text = if attachments.is_empty() {
                    text
                } else {
                    let saved = sc_core::attachments::save_attachments(id, &attachments)
                        .map_err(anyhow::Error::msg)?;
                    let list = saved
                        .iter()
                        .map(|p| format!("- {}", p.display()))
                        .collect::<Vec<_>>()
                        .join("\n");
                    if text.trim().is_empty() {
                        format!("[Attached image(s):\n{list}]")
                    } else {
                        format!("[Attached image(s):\n{list}]\n\n{text}")
                    }
                };
                q.add_with_id(key, text, source);
                if chosen.is_some() {
                    self.log.lock().unwrap().accept(id, key, &q)?;
                }
                if source == Source::User {
                    // Användarmeddelande avbokar väntande väckning och nollställer kvoträknaren.
                    self.user_intervened(id);
                }
                (source == Source::Side).then_some(key)
            }
            ClientMsg::QueueSendNow { id: key, .. } => {
                self.user_intervened(id);
                Some(key)
            }
            _ => return Ok(()),
        };
        if let Some(r) = runs.get_mut(&id) {
            let full = r.yolo
                || self
                    .log
                    .lock()
                    .unwrap()
                    .template(id)?
                    .is_some_and(|t| t.yolo);
            // What a chat without Full access queued is neither injected nor forced here.
            if let Some(key) = key
                && full
                && q.0
                    .iter()
                    .any(|m| m.id == key && m.no_full_access && !m.sent)
            {
                q.remove(key);
                if r.restart == Some(key) {
                    r.restart = None;
                }
                self.chat_link
                    .notify_waiters(id, chat_link::WaitSignal::AccessDenied);
                return self.save(id, q);
            }
            if r.provider == sc_core::Provider::Claude {
                self.hand_over(id, r, &mut q)?;
                if force
                    && let Some(key) = key
                    && q.0.iter().any(|m| m.id == key && !m.sent)
                {
                    q.force(key);
                }
            } else if force
                && let Some(key) = key
                && q.force(key)
            {
                r.restart = Some(key);
                r.handle.cancel();
            }
            return self.save(id, q);
        }
        if force && let Some(key) = key {
            let template_yolo = self
                .log
                .lock()
                .unwrap()
                .template(id)?
                .is_some_and(|t| t.yolo);
            if template_yolo && q.0.iter().any(|m| m.id == key && m.no_full_access) {
                q.remove(key);
                self.save(id, q)?;
                self.chat_link
                    .notify_waiters(id, chat_link::WaitSignal::AccessDenied);
                return Ok(());
            }
            if !q.force(key) {
                return Ok(());
            }
        }
        self.save(id, q)?;
        self.advance(&mut runs, id, force)
    }
    pub(super) fn advance(
        self: &Arc<Self>,
        runs: &mut HashMap<Uuid, Run>,
        id: Uuid,
        force: bool,
    ) -> anyhow::Result<()> {
        if self.updater.restarting() {
            if force {
                self.log.lock().unwrap().0.execute(
                    "UPDATE sessions SET paused=0 WHERE session_id=?",
                    [id.to_string()],
                )?;
            }
            return Ok(());
        }
        let (mut q, paused, spec) = {
            let log = self.log.lock().unwrap();
            let q = log.queue(id)?;
            if q.is_empty() {
                return Ok(());
            }
            let paused = log.is_paused(id)?;
            let spec = log.template(id)?;
            (q, paused, spec)
        };
        let Some(mut spec) = spec else {
            return Ok(());
        };
        if spec.yolo && self.drop_limited(id, &mut q) {
            self.save(id, q.clone())?;
        }
        if !force && paused {
            return Ok(());
        }
        let Some((_, m)) = q.take_sendable_for(true, spec.yolo) else {
            return Ok(());
        };
        let sender = m.sender();
        spec.prompt = m.text;
        let provider = spec.provider;
        let opts = StartOptions {
            sender: Some(sender),
            ..Default::default()
        };
        match self.start_locked_with(spec, runs, opts) {
            Ok(()) => {
                self.save(id, q)?;
                self.hand_over_queued(runs, id)
            }
            Err(e) => {
                start_failed(self, id, provider, format!("{e} Queued messages kept."));
                Ok(())
            }
        }
    }
}

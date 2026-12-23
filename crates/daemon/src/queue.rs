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
    pub(super) fn template(&self, id: Uuid) -> anyhow::Result<Option<RunSpec>> {
        let row = self
            .0
            .query_row(
                "SELECT template, conversation_id, workdir, provider, model, yolo
             FROM sessions WHERE session_id=?",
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
            }
        };
        spec.resume = resume.or(spec.resume);
        Ok(Some(spec))
    }
}
impl Daemon {
    pub(super) fn snapshot(&self, session_id: Uuid) -> ServerMsg {
        match self.log.lock().unwrap().queue(session_id) {
            Ok(q) => ServerMsg::Queue {
                session_id,
                items: q.0,
            },
            Err(e) => ServerMsg::Error {
                message: e.to_string(),
            },
        }
    }
    fn save(&self, id: Uuid, q: Queue) -> anyhow::Result<()> {
        self.log.lock().unwrap().0.execute(
            "INSERT OR REPLACE INTO queues(session_id,items) VALUES (?,?)",
            params![id.to_string(), serde_json::to_string(&q)?],
        )?;
        let _ = self.tx.send(ServerMsg::Queue {
            session_id: id,
            items: q.0,
        });
        Ok(())
    }
    pub(super) fn change(self: &Arc<Self>, msg: ClientMsg) -> anyhow::Result<()> {
        let mut runs = self.runs.lock().unwrap();
        let id = match &msg {
            ClientMsg::QueueAdd { session_id, .. }
            | ClientMsg::QueueRemove { session_id, .. }
            | ClientMsg::QueueSendNow { session_id, .. } => *session_id,
            _ => return Ok(()),
        };
        let mut q = self.log.lock().unwrap().queue(id)?;
        let force = matches!(msg, ClientMsg::QueueSendNow { .. });
        let key = match msg {
            ClientMsg::QueueRemove { id: key, .. } => {
                q.remove(key);
                if let Some(r) = runs.get_mut(&id)
                    && r.restart == Some(key)
                {
                    r.restart = None;
                }
                return self.save(id, q);
            }
            ClientMsg::QueueAdd { text, source, .. } if !text.trim().is_empty() => {
                let key = q.add(text, source);
                (source == Source::Side).then_some(key)
            }
            ClientMsg::QueueSendNow { id: key, .. } => Some(key),
            _ => return Ok(()),
        };
        if let Some(r) = runs.get_mut(&id) {
            // Valdes plan-läge efter att turen startade får texten inte in i den, för
            // turen får ändra filer. Den väntar och startar en plan-tur.
            let hold = r.mode != RunMode::Plan
                && self
                    .log
                    .lock()
                    .unwrap()
                    .template(id)?
                    .is_some_and(|t| t.mode == RunMode::Plan);
            if let Some(key) = key
                && let Some(m) = q.0.iter().find(|m| m.id == key)
            {
                if r.provider == sc_core::Provider::Claude {
                    if !hold && r.handle.inject(&m.text) {
                        self.emit(id, r.provider, |seq| ServerMsg::Event {
                            session_id: id,
                            seq,
                            at: sc_core::now(),
                            event: AgentEvent::User {
                                during_work: true,
                                text: m.text.clone(),
                            },
                        });
                        q.remove(key);
                    } else if force {
                        q.force(key);
                    }
                } else if force {
                    q.force(key);
                    r.restart = Some(key);
                    r.handle.cancel();
                }
            }
            return self.save(id, q);
        }
        if force
            && let Some(key) = key
            && !q.force(key)
        {
            return Ok(());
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
        let mut q = self.log.lock().unwrap().queue(id)?;
        let Some(m) = q.take_next() else {
            return Ok(());
        };
        let log = self.log.lock().unwrap();
        if !force
            && log
                .0
                .query_row(
                    "SELECT paused FROM sessions WHERE session_id=?",
                    [id.to_string()],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?
                .unwrap_or(false)
        {
            return Ok(());
        }
        let Some(mut spec) = log.template(id)? else {
            return Ok(());
        };
        drop(log);
        spec.prompt = m.text;
        let provider = spec.provider;
        match self.start_locked(spec, runs) {
            Ok(()) => self.save(id, q),
            Err(e) => {
                start_failed(self, id, provider, format!("{e} Queued messages kept."));
                Ok(())
            }
        }
    }
}

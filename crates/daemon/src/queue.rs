use super::*;
use rusqlite::OptionalExtension;
use sc_core::queue::{Queue, Source, injected};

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
    fn template(&self, id: Uuid) -> anyhow::Result<Option<RunSpec>> {
        let row:Option<(String,Option<String>)>=self.0.query_row("SELECT template, conversation_id FROM sessions WHERE session_id=? AND template IS NOT NULL",[id.to_string()],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((json, resume)) = row else {
            return Ok(None);
        };
        let mut spec: RunSpec = serde_json::from_str(&json)?;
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
        let (id, add, remove, force) = match msg {
            ClientMsg::QueueAdd {
                session_id,
                text,
                source,
            } if !text.trim().is_empty() => (session_id, Some((text, source)), None, None),
            ClientMsg::QueueRemove { session_id, id } => (session_id, None, Some(id), None),
            ClientMsg::QueueSendNow { session_id, id } => (session_id, None, None, Some(id)),
            _ => return Ok(()),
        };
        let mut q = self.log.lock().unwrap().queue(id)?;
        if let Some(key) = remove {
            q.remove(key);
            if let Some(r) = runs.get_mut(&id)
                && r.restart == Some(key)
            {
                r.restart = None;
            }
            return self.save(id, q);
        }
        let side = add.is_some_and(|(text, source)| {
            q.add(text, source);
            source == Source::Side
        });
        let key = force.or_else(|| side.then(|| q.0.last().unwrap().id));
        if let Some(r) = runs.get_mut(&id) {
            if let Some(key) = key
                && let Some(m) = q.0.iter().find(|m| m.id == key)
            {
                if r.provider == sc_core::Provider::Claude {
                    if r.handle.inject(&m.text) {
                        self.emit(id, r.provider, |seq| ServerMsg::Event {
                            session_id: id,
                            seq,
                            at: sc_core::now(),
                            event: AgentEvent::User {
                                text: injected(&m.text),
                            },
                        });
                        q.remove(key);
                    } else if force.is_some() {
                        q.force(key);
                    }
                } else if force.is_some() {
                    q.force(key);
                    r.restart = Some(key);
                    r.handle.cancel();
                }
            }
            return self.save(id, q);
        }
        if let Some(key) = force
            && !q.force(key)
        {
            return Ok(());
        }
        self.save(id, q)?;
        self.advance(&mut runs, id, force.is_some())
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

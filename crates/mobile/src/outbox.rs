//! Meddelanden till en VM-chats kö sparas i inställningarna tills daemonen visat att den
//! har dem. Reglerna finns i `sc_core::queue`.

use super::*;
use sc_core::queue::{Queue, QueuedMessage};

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Outgoing {
    /// Händelser efter det här numret kan visa att ett meddelande kom fram.
    after_seq: u64,
    pub(crate) queue: Queue,
}

impl App {
    /// Ger ett kömeddelande till VM:en ett id och sparar det. `None`: det väntar på sin tur
    /// bland dem som skickas igen.
    pub(super) fn keep_queued(&mut self, w: &Phone, msg: ClientMsg) -> Result<Option<ClientMsg>> {
        let ClientMsg::QueueAdd {
            session_id,
            text,
            source,
            ..
        } = msg
        else {
            return Ok(Some(msg));
        };
        let after_seq = self.chat.as_ref().map_or(0, |c| c.seq);
        let outgoing = self
            .settings
            .outbox
            .entry(session_id)
            .or_insert_with(|| Outgoing {
                after_seq,
                ..Default::default()
            });
        let id = outgoing.queue.add(text.clone(), source);
        self.settings.save(&self.path)?;
        if let Some(c) = &mut self.chat
            && c.info.session_id == session_id
        {
            c.queue = self.settings.outbox[&session_id]
                .queue
                .with_unsent(std::mem::take(&mut c.queue));
            show_queue(w, &c.queue);
        }
        if let Some(ids) = self.resend.get_mut(&session_id) {
            ids.push(id);
            return Ok(None);
        }
        Ok(Some(ClientMsg::QueueAdd {
            session_id,
            text,
            source,
            id: Some(id),
            attachments: Vec::new(),
        }))
    }

    /// Efter en ny anslutning: chattens kö hämtas först, så att det daemonen redan fått
    /// inte skickas igen.
    pub(super) fn prepare_resend(&mut self) {
        self.resend = self
            .settings
            .outbox
            .iter()
            .map(|(id, o)| (*id, o.queue.0.iter().map(|m| m.id).collect()))
            .collect();
        for (&session_id, outgoing) in &self.settings.outbox {
            self.send(ClientMsg::Attach {
                session_id,
                after_seq: outgoing.after_seq,
            });
        }
    }

    /// En kö från VM:en, även för en chat som inte är öppen.
    pub(super) fn vm_queue(
        &mut self,
        w: &Phone,
        session_id: Uuid,
        items: Vec<QueuedMessage>,
        received: Option<Vec<Uuid>>,
    ) -> Result<()> {
        if let Some(o) = self.settings.outbox.get_mut(&session_id)
            && o.queue.confirm_queue(&items, received.as_deref())
        {
            self.save_outbox(session_id)?;
        }
        // Utan svar på ett byte väntar meddelandena.
        if self.unsaved_settings(session_id) {
            if self.lacks_settings && self.resend.remove(&session_id).is_some() {
                w.set_problem(compose::NO_SETTINGS.into());
            }
        } else if let Some(ids) = self.resend.remove(&session_id)
            && let Some(o) = self.settings.outbox.get(&session_id)
        {
            for m in o.queue.0.iter().filter(|m| ids.contains(&m.id)) {
                self.send(ClientMsg::QueueAdd {
                    session_id,
                    text: m.text.clone(),
                    source: m.source,
                    id: Some(m.id),
                    attachments: Vec::new(),
                });
            }
        }
        if self.computers.current.is_none()
            && let Some(c) = &mut self.chat
            && c.info.session_id == session_id
        {
            if let Some(s) = &mut self.sending_state {
                s.acked = true;
            }
            c.queue = match self.settings.outbox.get(&session_id) {
                Some(o) => o.queue.with_unsent(items),
                None => items,
            };
            show_queue(w, &c.queue);
        }
        Ok(())
    }

    pub(super) fn confirm_sent(&mut self, msg: &ServerMsg) -> Result<()> {
        if let ServerMsg::Event {
            session_id,
            at,
            event: sc_core::AgentEvent::User { text, .. },
            ..
        } = msg
            && let Some(o) = self.settings.outbox.get_mut(session_id)
            && o.queue.confirm_user(text, *at)
        {
            self.save_outbox(*session_id)?;
        }
        Ok(())
    }

    /// Tar bort ett meddelande ur utkorgen och listan. `false` om det redan är överlämnat
    /// till agenten och inte går att ta tillbaka.
    pub(super) fn recall_queued(&mut self, w: &Phone, id: Uuid) -> Result<bool> {
        let Some(c) = &mut self.chat else {
            return Ok(true);
        };
        if c.queue.iter().any(|m| m.id == id && m.sent) {
            return Ok(false);
        }
        let session_id = c.info.session_id;
        if let Some(o) = self.settings.outbox.get_mut(&session_id)
            && o.queue.remove(id).is_some()
        {
            c.queue.retain(|m| m.id != id);
            show_queue(w, &c.queue);
            self.save_outbox(session_id)?;
        }
        Ok(true)
    }

    fn save_outbox(&mut self, session_id: Uuid) -> Result<()> {
        if self
            .settings
            .outbox
            .get(&session_id)
            .is_some_and(|o| o.queue.is_empty())
        {
            self.settings.outbox.remove(&session_id);
        }
        self.settings.save(&self.path)
    }
}

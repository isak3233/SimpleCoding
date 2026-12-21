use crate::{App, Phone, render};
use anyhow::Result;
use sc_core::{
    protocol::{ClientMsg, ServerMsg},
    summary,
};
use slint::ModelRc;
use uuid::Uuid;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Saved {
    text: String,
    updated: i64,
}

impl App {
    pub fn summarize(&mut self, w: &Phone) -> Result<()> {
        let Some(c) = &self.chat else { return Ok(()) };
        let s = &c.info;
        let id = s.session_id;
        w.set_summary_open(true);
        if w.get_online() && !self.summary_runs.contains_key(&id) {
            match summary::run(
                id,
                &s.title,
                s.provider,
                &s.workdir,
                c.activity(),
                self.tasks.get(&id).map(Vec::as_slice).unwrap_or_default(),
                s.running,
            ) {
                Ok(run) => {
                    self.summary_runs.insert(id, String::new());
                    self.send(ClientMsg::Start { run });
                }
                Err(message) => return self.save_summary(w, id, message.into()),
            }
        }
        self.show_summary(w, id);
        Ok(())
    }

    pub fn summary_event(&mut self, w: &Phone, id: Uuid, msg: ServerMsg) -> Result<()> {
        match msg {
            ServerMsg::Event { event, .. } => {
                if let Some(output) = self.summary_runs.get_mut(&id) {
                    summary::apply(output, &event);
                }
            }
            ServerMsg::Done { status, .. } => {
                let text = self
                    .summary_runs
                    .remove(&id)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("No summary ({}).", status.label()));
                self.save_summary(w, id, text)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn save_summary(&mut self, w: &Phone, id: Uuid, text: String) -> Result<()> {
        self.settings.summaries.insert(
            id,
            Saved {
                text,
                updated: sc_core::now(),
            },
        );
        if w.get_summary_open() && self.chat.as_ref().is_some_and(|c| c.info.session_id == id) {
            self.show_summary(w, id);
        }
        self.settings.save(&self.path)
    }

    fn show_summary(&self, w: &Phone, id: Uuid) {
        let saved = self.settings.summaries.get(&id);
        let busy = self.summary_runs.contains_key(&id);
        w.set_summary_busy(busy);
        w.set_summary_time(
            saved
                .map(|s| summary::age(s.updated))
                .unwrap_or_default()
                .into(),
        );
        let blocks = saved.map(|s| render::blocks(&s.text)).unwrap_or_default();
        w.set_summary_blocks(ModelRc::from(blocks.as_slice()));
        #[cfg(debug_assertions)]
        if !busy && !blocks.is_empty() {
            println!("e2e: summary shown {} blocks", blocks.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    #[test]
    fn settings_keep_summaries_separate_and_read_older_files() {
        let mut settings: Settings = serde_json::from_str(r#"{"leaders":{}}"#).unwrap();
        assert!(settings.summaries.is_empty());
        let chats = [Uuid::new_v4(), Uuid::new_v4()];
        for (id, text) in chats.into_iter().zip(["First", "Second"]) {
            settings.summaries.insert(
                id,
                Saved {
                    text: text.into(),
                    updated: 123,
                },
            );
        }
        let restored: Settings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(restored.summaries[&chats[0]].text, "First");
        assert_eq!(restored.summaries[&chats[1]].text, "Second");
        assert_eq!(restored.summaries[&chats[1]].updated, 123);
    }
}

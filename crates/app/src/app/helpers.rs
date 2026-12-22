//! Hjälpagenter i sidopanelen (fäll ut en chat och se agenterna den startat) och
//! "Summarize": en kort AI-sammanfattning av vad chatten gör och har gjort.

use super::*;
use crate::AgentEntry;
pub use sc_core::summary::summary_id;
use sc_core::summary::{self, log_entries};

fn activity(i: &chat::Item) -> summary::Activity<'_> {
    summary::Activity {
        role: i.msg.role,
        title: &i.msg.title,
        body: &i.msg.body,
        open: i.open,
    }
}

impl App {
    // ---- Hjälpagenter i sidopanelen ----

    /// Chattar som ska visas utfällda: valda av användaren, eller med körande hjälpagenter.
    pub(crate) fn expanded_tasks(&self) -> HashMap<Uuid, Vec<sc_core::Task>> {
        self.task_counts
            .iter()
            .filter(|(id, (total, running))| {
                *total > 0
                    && !self.collapsed_chats.contains(id)
                    && (self.expanded_chats.contains(id) || *running > 0)
            })
            .map(|(id, _)| (*id, self.store.tasks(*id).unwrap_or_default()))
            .collect()
    }

    pub fn toggle_chat_tasks(&mut self, id: Uuid) {
        let open = self.expanded_tasks().contains_key(&id);
        if open {
            self.expanded_chats.remove(&id);
            self.collapsed_chats.insert(id);
        } else {
            self.collapsed_chats.remove(&id);
            self.expanded_chats.insert(id);
        }
        self.refresh_sidebar();
    }

    /// Läser om antalet uppgifter och uppdaterar sidopanel och agentvy om något ändrats.
    pub(crate) fn poll_helpers(&mut self) {
        let counts = self.store.task_counts().unwrap_or_default();
        // Antal och antal körande ändras när en uppgift startar eller blir klar.
        if counts != self.task_counts {
            self.task_counts = counts;
            self.refresh_sidebar();
        }
        if self.window.get_agent_open() {
            self.show_agent();
        }
    }

    pub fn select_task(&mut self, id: Uuid) {
        self.agent_view = Some(id);
        if let Ok(Some(t)) = self.store.task(id)
            && self.current != Some(t.session_id)
        {
            self.select_chat(t.session_id);
        }
        self.window.set_agent_open(true);
        self.show_agent();
    }

    pub(crate) fn show_agent(&self) {
        let w = &self.window;
        let Some(t) = self
            .agent_view
            .and_then(|id| self.store.task(id).ok().flatten())
        else {
            w.set_agent_open(false);
            return;
        };
        let model = t.model.clone().unwrap_or_else(|| "default model".into());
        w.set_agent_title(format!("{} helper", t.provider.label()).into());
        w.set_agent_status(t.status.id().into());
        w.set_agent_subtitle(
            format!(
                "{} · {model}{}",
                t.status.label(),
                t.worktree
                    .as_deref()
                    .map(|wt| format!(" · worktree {wt}"))
                    .unwrap_or_default()
            )
            .into(),
        );
        w.set_agent_prompt(ui::blocks(&t.prompt).as_slice().into());
        let entries: Vec<AgentEntry> = log_entries(&t.log)
            .into_iter()
            .map(|(kind, text)| AgentEntry {
                kind: kind.to_lowercase().into(),
                blocks: if kind == "Text" {
                    ui::blocks(&text).as_slice().into()
                } else {
                    Default::default()
                },
                text: text.into(),
            })
            .collect();
        w.set_agent_entries(ModelRc::new(VecModel::from(entries)));
        w.set_agent_result(
            if t.status == RunStatus::Running {
                Vec::new()
            } else {
                ui::blocks(&t.result)
            }
            .as_slice()
            .into(),
        );
    }

    // ---- Sammanfattning ----

    pub fn summarize(&mut self) {
        let Some(id) = self.current else { return };
        let w = &self.window;
        w.set_summary_open(true);
        self.show_summary();
        if self.summary_runs.contains_key(&id) {
            return;
        }
        let Some(session) = self.session(id).cloned() else {
            return;
        };
        let running = self.runs.contains_key(&id);
        let tasks = self.store.tasks(id).unwrap_or_default();
        let spec = match summary::run(
            id,
            &session.title,
            session.leader,
            &session.workdir,
            self.transcript(id).items.iter().map(activity),
            &tasks,
            running,
        ) {
            Ok(spec) => spec,
            Err(message) => {
                self.summaries.insert(id, (message.into(), now_label()));
                self.show_summary();
                return;
            }
        };
        match self.start_spec(&session.target, spec, false) {
            Ok(ctl) => {
                self.summary_runs.insert(
                    id,
                    SideRun {
                        ctl,
                        text: String::new(),
                        denied: false,
                    },
                );
            }
            Err(e) => {
                self.summaries
                    .insert(id, (format!("Could not summarize: {e}"), now_label()));
            }
        }
        self.show_summary();
    }

    pub(crate) fn show_summary(&self) {
        let w = &self.window;
        let Some(id) = self.current else {
            w.set_summary_open(false);
            return;
        };
        w.set_summary_busy(self.summary_runs.contains_key(&id));
        let (text, at) = self.summaries.get(&id).cloned().unwrap_or_default();
        w.set_summary_blocks(ui::blocks(&text).as_slice().into());
        w.set_summary_time(age(&at).into());
    }

    pub(crate) fn on_summary_output(&mut self, main: Uuid, out: RunOutput) {
        match out {
            RunOutput::Event(AgentEvent::Usage {
                input_tokens,
                output_tokens,
                cost_usd,
            }) => {
                if let Some(s) = self.session(main) {
                    let _ = self.store.add_usage(
                        main,
                        s.leader,
                        "summary",
                        input_tokens,
                        output_tokens,
                        cost_usd,
                    );
                }
            }
            RunOutput::Event(event) => {
                if let Some(r) = self.summary_runs.get_mut(&main) {
                    summary::apply(&mut r.text, &event);
                }
            }
            RunOutput::Exit(status) => {
                let text = self
                    .summary_runs
                    .remove(&main)
                    .map(|r| r.text)
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| format!("No summary ({}).", status.label()));
                self.summaries.insert(main, (text, now_label()));
                if self.current == Some(main) {
                    self.show_summary();
                }
            }
        }
    }
}

/// "Updated 14:05" i lokal tid är svårt utan tidszonsbibliotek; visa hur länge sedan i stället.
fn now_label() -> String {
    format!("@{}", sc_core::now())
}

/// Text för när sammanfattningen gjordes.
pub fn age(label: &str) -> String {
    let Some(at) = label.strip_prefix('@').and_then(|s| s.parse::<i64>().ok()) else {
        return String::new();
    };
    summary::age(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_log_becomes_entries() {
        let mut log = String::new();
        sc_mcp::push_log(&mut log, "Text", "I will read the file.\nThen fix it.");
        sc_mcp::push_log(&mut log, "Tool", "Read {\"file_path\":\"a.rs\"}");
        sc_mcp::push_log(&mut log, "Error", "boom");
        log.push_str("Tool: Shell cargo test\n");
        let e = log_entries(&log);
        assert_eq!(
            e,
            [
                ("Text".into(), "I will read the file.\nThen fix it.".into()),
                ("Tool".into(), "Read {\"file_path\":\"a.rs\"}".into()),
                ("Error".into(), "boom".into()),
                ("Tool".into(), "Shell cargo test".into()),
            ]
        );
    }

    #[test]
    fn digest_mentions_helpers_and_ids_differ() {
        let project = sc_core::Project::new("/p", sc_core::Target::Local);
        let session = Session::new(&project, Provider::Claude);
        let mut t = chat::Transcript::new(session.id);
        t.add(Role::User, "", "Fix the login bug");
        let task = sc_core::Task {
            id: Uuid::new_v4(),
            session_id: session.id,
            provider: Provider::Codex,
            model: None,
            prompt: "Write tests".into(),
            workdir: "/p".into(),
            worktree: None,
            status: RunStatus::Running,
            result: String::new(),
            log: "Tool: Shell cargo test\n".into(),
            created_at: 0,
            updated_at: 0,
        };
        let d = summary::run(
            session.id,
            &session.title,
            session.leader,
            &session.workdir,
            t.items.iter().map(activity),
            &[task],
            true,
        )
        .unwrap()
        .prompt;
        assert!(d.contains("User: Fix the login bug"));
        assert!(
            d.contains("Codex (running): task \"Write tests\"; latest: Tool: Shell cargo test")
        );
        assert_ne!(summary_id(session.id), sc_core::side::side_id(session.id));
        assert_eq!(age("x"), "");
        assert_eq!(age(&now_label()), "Updated just now");
    }
}

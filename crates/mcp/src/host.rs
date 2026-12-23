//! Det appen och daemonen delar när de kör hjälpagenter: uppgiftsraden följer körningens
//! händelser, så att ledaren, sidopanelen och telefonen ser samma sak.

use sc_adapters::process::RunOutput;
use sc_core::protocol::RunSpec;
use sc_core::{AgentEvent, ApprovalAnswer, RunStatus, Task};
use sc_store::Store;
use std::time::{Duration, Instant};
use uuid::Uuid;

use crate::{first_line, push_log, with_time_limit};

/// En pågående tur i en hjälpagents chat.
pub struct HelperTurn {
    task: Task,
    /// Senaste textblocket, som blir resultatet.
    text: String,
    logged: bool,
    /// Bara ledarens turer har en tidsgräns.
    limit: Option<(Instant, Duration)>,
    timed_out: bool,
    /// Varför värden stoppade turen.
    reason: Option<&'static str>,
    /// Ledaren startade turen: den stoppas med ledaren och frågar aldrig användaren.
    pub from_leader: bool,
}

/// Svaret på en fråga om lov under ledarens tur. Utan det kan hjälpagenten inget mer än
/// förut, då den inte kunde fråga alls.
pub fn refusal(id: String) -> ApprovalAnswer {
    let mut answer = ApprovalAnswer::new(id, false, false);
    answer.message = Some("This helper cannot ask for approval.".into());
    answer
}

/// Körningen för en beställd hjälpagent: en vanlig chattur med uppgiftens id.
pub fn run_spec(task_id: Uuid, mut spec: RunSpec) -> RunSpec {
    spec.session_id = task_id;
    spec.hidden = false;
    spec.delegation = false;
    spec
}

/// Det första meddelandet när konversationen inte kan återupptas: uppgiften och svaret.
pub fn with_task(task: &Task, text: &str) -> String {
    if text.contains(&task.prompt) {
        return text.to_string();
    }
    let result: String = task.result.chars().take(4000).collect();
    format!(
        "You were earlier given this task:\n{}\n\nYour result was:\n{result}\n\n{text}",
        task.prompt
    )
}

impl HelperTurn {
    fn new(task: Task, limit: Option<Duration>) -> HelperTurn {
        HelperTurn {
            from_leader: limit.is_some(),
            limit: limit.map(|d| (Instant::now() + d, d)),
            task,
            text: String::new(),
            logged: false,
            timed_out: false,
            reason: None,
        }
    }

    /// Ledarens beställning. `None` om uppgiften redan är avslutad.
    pub fn delegated(store: &Store, id: Uuid, limit: Duration) -> Option<HelperTurn> {
        let task = store.task(id).ok().flatten()?;
        (task.status == RunStatus::Running).then(|| HelperTurn::new(task, Some(limit)))
    }

    /// Användaren skriver i en avslutad hjälpagents chat: uppgiften kör igen.
    pub fn follow_up(store: &Store, id: Uuid) -> sc_store::Result<Option<HelperTurn>> {
        let Some(mut task) = store.task(id)? else {
            return Ok(None);
        };
        task.status = RunStatus::Running;
        task.result.clear();
        task.updated_at = sc_core::now_millis().max(task.updated_at + 1);
        store.upsert_task(&task)?;
        Ok(Some(HelperTurn::new(task, None)))
    }

    pub fn task_id(&self) -> Uuid {
        self.task.id
    }

    pub fn leader(&self) -> Uuid {
        self.task.session_id
    }

    /// Sant en gång, när tiden just tagit slut.
    pub fn expired(&mut self) -> bool {
        let over = !self.timed_out && self.limit.is_some_and(|(at, _)| Instant::now() >= at);
        self.timed_out |= over;
        over
    }

    /// Värden stoppar turen; `reason` blir resultatet om inget annat finns.
    pub fn stopping(&mut self, reason: &'static str) {
        self.reason = Some(reason);
    }

    pub fn apply(&mut self, store: &Store, out: &RunOutput) {
        let t = &mut self.task;
        let save = match out {
            RunOutput::Event(AgentEvent::TextDelta { text }) => {
                self.text.push_str(text);
                false
            }
            RunOutput::Event(AgentEvent::Text { text })
                if text != sc_adapters::UNTRUSTED_NOTICE =>
            {
                push_log(&mut t.log, "Text", text);
                self.text.clone_from(text);
                self.logged = true;
                true
            }
            RunOutput::Event(AgentEvent::ToolCall { name, input, .. }) => {
                // agy strömmar bara delar; logga texten innan verktyget.
                if !self.logged && !self.text.trim().is_empty() {
                    push_log(&mut t.log, "Text", &self.text);
                }
                push_log(
                    &mut t.log,
                    "Tool",
                    &format!("{name} {}", first_line(input)),
                );
                self.text.clear();
                self.logged = false;
                true
            }
            RunOutput::Event(AgentEvent::ToolResult {
                output,
                is_error: true,
                ..
            }) => {
                push_log(&mut t.log, "Failed", &first_line(output));
                true
            }
            RunOutput::Event(AgentEvent::Error { message, .. }) => {
                push_log(&mut t.log, "Error", &first_line(message));
                if t.result.is_empty() {
                    t.result.clone_from(message);
                }
                true
            }
            RunOutput::Event(_) | RunOutput::Delivered(_) => false,
            RunOutput::Exit(status) => {
                t.status = *status;
                let answer = self.text.trim();
                if !answer.is_empty() {
                    t.result = answer.to_string();
                }
                if *status == RunStatus::Cancelled && self.timed_out {
                    let worktree = t.worktree.as_deref().map(worktree_path);
                    let limit = self.limit.map(|(_, d)| d).unwrap_or_default();
                    t.result = with_time_limit(limit, worktree, &t.result);
                } else if t.result.is_empty() {
                    t.result = self.reason.map_or_else(
                        || format!("(no response, status {})", status.id()),
                        str::to_string,
                    );
                }
                true
            }
        };
        if save {
            t.updated_at = sc_core::now_millis().max(t.updated_at + 1);
            let _ = if t.status == RunStatus::Running {
                store.save_task_progress(t)
            } else {
                store.upsert_task(t)
            };
        }
    }
}

/// Mappen ur `Task::worktree` ("<sökväg> (branch <gren>)").
pub fn worktree_path(worktree: &str) -> &str {
    worktree.split(" (branch").next().unwrap_or(worktree)
}

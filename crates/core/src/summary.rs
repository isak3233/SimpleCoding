//! Shared chat summaries for desktop and mobile.
use crate::{AgentEvent, Provider, Role, Sender, Task, protocol::RunSpec, side};
use std::fmt::Write as _;
use uuid::Uuid;

/// Id för sammanfattningskörningen, härlett ur chattens (skilt från sidoagentens).
pub fn summary_id(main: Uuid) -> Uuid {
    Uuid::from_u128(main.as_u128() ^ 0x5011_0000_0000_0000_0000_0000_0000_a11e)
}

/// En post i en hjälpagents logg (se `sc_mcp::push_log`): (typ, text).
pub fn log_entries(log: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in log.lines() {
        if let Some(rest) = line.strip_prefix("  ")
            && let Some(last) = out.last_mut()
        {
            last.1.push('\n');
            last.1.push_str(rest);
            continue;
        }
        let (kind, text) = match line.split_once(": ") {
            Some((k, t)) if ["Text", "Tool", "Error", "Failed"].contains(&k) => (k, t),
            _ => ("Tool", line),
        };
        out.push((kind.to_string(), text.to_string()));
    }
    out
}

/// En hjälpagent utan sparat förlopp, som händelser ur uppgiftsraden: uppdraget, loggen
/// och resultatet.
///
/// Uppdraget skrevs av ledarens agent, aldrig av användaren. `leader`: ledarens agent och
/// chattitel, om de är kända.
pub fn replay(task: &Task, leader: Option<(Provider, &str)>) -> Vec<AgentEvent> {
    let sender = match leader {
        Some((agent, title)) => Sender::chat(agent, title),
        None => Sender::Chat {
            agent: None,
            title: String::new(),
        },
    };
    let mut out = vec![AgentEvent::User {
        sender: Some(sender),
        during_work: false,
        text: task.prompt.clone(),
    }];
    let mut last = String::new();
    for (i, (kind, text)) in log_entries(&task.log).into_iter().enumerate() {
        out.push(match kind.as_str() {
            "Text" => {
                last.clone_from(&text);
                AgentEvent::Text { text }
            }
            "Tool" => {
                let (name, input) = text.split_once(' ').unwrap_or((&text, ""));
                AgentEvent::ToolCall {
                    id: format!("log-{i}"),
                    name: name.into(),
                    input: input.into(),
                }
            }
            _ => AgentEvent::Error {
                quota: false,
                message: text,
            },
        });
    }
    if !task.result.is_empty() && task.result.trim() != last.trim() {
        out.push(AgentEvent::Text {
            text: task.result.clone(),
        });
    }
    out
}

fn short(text: &str, max: usize) -> String {
    let t: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        format!("{t}…")
    } else {
        t
    }
}

pub struct Activity<'a> {
    pub role: Role,
    pub title: &'a str,
    pub body: &'a str,
    pub open: bool,
}

pub fn run<'a>(
    id: Uuid,
    title: &str,
    provider: Provider,
    workdir: &str,
    items: impl ExactSizeIterator<Item = Activity<'a>>,
    tasks: &[Task],
    running: bool,
) -> Result<RunSpec, &'static str> {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "Chat: {}\nAgent: {}\nState: {}\n",
        title,
        provider.label(),
        if running { "working right now" } else { "idle" }
    );
    let _ = writeln!(s, "Recent activity (oldest first):");
    let start = items.len().saturating_sub(50);
    let mut active = false;
    for (index, m) in items.enumerate() {
        active |= matches!(m.role, Role::User | Role::Assistant);
        if index < start {
            continue;
        }
        let line = match m.role {
            Role::User => format!("User: {}", short(m.body.trim(), 600)),
            Role::Assistant => format!("Agent: {}", short(m.body.trim(), 600)),
            Role::Tool => format!(
                "Tool {}{}: {}",
                m.title,
                if m.open { " (running)" } else { "" },
                short(m.body.lines().next().unwrap_or_default(), 160)
            ),
            Role::Error => format!("Error: {}", short(m.body.trim(), 300)),
            Role::Info => continue,
        };
        let _ = writeln!(s, "- {line}");
    }
    if !active {
        return Err("Nothing has happened in this chat yet.");
    }
    if !tasks.is_empty() {
        let _ = writeln!(s, "\nHelper agents started by the agent:");
        for t in tasks {
            let last: Vec<String> = log_entries(&t.log)
                .into_iter()
                .rev()
                .take(4)
                .map(|(k, v)| format!("{k}: {}", short(v.lines().next().unwrap_or_default(), 120)))
                .collect();
            let _ = writeln!(
                s,
                "- {} ({}): task \"{}\"; latest: {}; result: {}",
                t.provider.label(),
                t.status.label(),
                short(t.prompt.trim(), 300),
                last.join(" | "),
                short(t.result.trim(), 300)
            );
        }
    }
    Ok(RunSpec {
        continue_on_reset: None,
        session_id: summary_id(id),
        provider,
        model: match provider {
            Provider::Claude => Some("haiku".into()),
            p => side::model(p),
        },
        workdir: workdir.into(),
        prompt: format!("{SUMMARY_PROMPT}\n\n{s}"),
        resume: None,
        yolo: false,
        delegation: false,
        effort: Some("low".into()),
        instructions: None,
        edits_only: false,
        hidden: true,
        mode: Default::default(),
        images: Vec::new(),
        attachments: Vec::new(),
        account: None,
    })
}

pub const SUMMARY_PROMPT: &str = "Summarize for the user what the AI agent in this chat is doing \
right now and what it has done so far, based only on the activity log below. Use short Markdown \
bullet points under these headings: **Goal**, **Done**, **Now**, **Helper agents** (skip if \
none) and **Next / blocked**. At most 200 words. Do not use any tools. Write in the language the \
user writes in.";

pub fn apply(output: &mut String, event: &AgentEvent) {
    match event {
        AgentEvent::TextDelta { text } => output.push_str(text),
        AgentEvent::Text { text } => output.clone_from(text),
        AgentEvent::ToolCall { .. } => output.clear(),
        AgentEvent::Error { message, .. } => *output = format!("Could not summarize: {message}"),
        _ => {}
    }
}

pub fn age(at: i64) -> String {
    let secs = (crate::now() - at).max(0);
    match secs {
        0..60 => "Updated just now".into(),
        60..3600 => format!("Updated {} min ago", secs / 60),
        _ => format!("Updated {} h ago", secs / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_run_requires_conversation_activity() {
        let item = Activity {
            role: Role::Info,
            title: "",
            body: "Completed",
            open: false,
        };
        let build = |item| {
            run(
                Uuid::nil(),
                "Chat",
                Provider::Claude,
                "/repo",
                [item].into_iter(),
                &[],
                true,
            )
        };
        assert_eq!(
            build(item).unwrap_err(),
            "Nothing has happened in this chat yet."
        );
        let spec = build(Activity {
            role: Role::User,
            title: "",
            body: "Fix search",
            open: false,
        })
        .unwrap();
        assert_eq!(spec.session_id, summary_id(Uuid::nil()));
        assert!(spec.hidden && !spec.edits_only && !spec.yolo && !spec.delegation);
        assert_eq!(spec.model.as_deref(), Some("haiku"));
        assert_eq!(spec.effort.as_deref(), Some("low"));
        assert!(spec.prompt.contains("State: working right now"));
        assert!(spec.prompt.contains("User: Fix search"));
        let mut legacy = serde_json::to_value(spec).unwrap();
        legacy.as_object_mut().unwrap().remove("hidden");
        assert!(!serde_json::from_value::<RunSpec>(legacy).unwrap().hidden);
    }

    #[test]
    fn stream_replaces_drafts_and_reports_errors() {
        let mut output = String::new();
        for part in ["some", " text"] {
            apply(&mut output, &AgentEvent::TextDelta { text: part.into() });
        }
        assert_eq!(output, "some text");
        apply(
            &mut output,
            &AgentEvent::Text {
                text: "final".into(),
            },
        );
        assert_eq!(output, "final");
        apply(
            &mut output,
            &AgentEvent::ToolCall {
                id: "1".into(),
                name: "Read".into(),
                input: String::new(),
            },
        );
        assert!(output.is_empty());
        apply(
            &mut output,
            &AgentEvent::Error {
                message: "offline".into(),
                quota: false,
            },
        );
        assert_eq!(output, "Could not summarize: offline");
    }
}

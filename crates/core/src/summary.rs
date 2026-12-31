//! Helper agent logs replayed as chat events, and the id of the summary runs that older
//! phones start.
use crate::{AgentEvent, Provider, Sender, Task};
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_lines_become_entries() {
        let log = "Text: one\n  two\nTool: Read a.rs\nsomething else\n";
        assert_eq!(
            log_entries(log),
            [
                ("Text".into(), "one\ntwo".into()),
                ("Tool".into(), "Read a.rs".into()),
                ("Tool".into(), "something else".into()),
            ]
        );
    }
}

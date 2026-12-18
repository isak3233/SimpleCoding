//! Tolkar för respektive CLI:s JSON-rader. Okända rader ignoreras, så att nya
//! CLI-versioner med fler händelsetyper inte stör.

use sc_core::event::looks_like_quota_error;
use sc_core::{AgentEvent, EventParser};
use serde_json::Value;

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn u64_of(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

/// Gör verktygsresultat till text: sträng, lista av textblock eller annan JSON.
fn content_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|p| match p.get("text") {
                Some(t) => str_of(t),
                None => p.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn error(message: impl Into<String>) -> AgentEvent {
    let message = message.into();
    AgentEvent::Error {
        quota: looks_like_quota_error(&message),
        message,
    }
}

/// `claude -p --output-format stream-json --verbose --include-partial-messages`
#[derive(Default)]
pub struct ClaudeParser {
    started: bool,
}

impl EventParser for ClaudeParser {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![AgentEvent::Log { line: line.into() }];
        };
        // Händelser från Claudes egna underagenter (Task-verktyget) visas inte som chattext.
        let from_subagent = !v["parent_tool_use_id"].is_null();
        let mut out = Vec::new();
        match v["type"].as_str().unwrap_or_default() {
            "system" if v["subtype"] == "init" => {
                if !self.started {
                    self.started = true;
                    out.push(AgentEvent::Started {
                        conversation_id: str_of(&v["session_id"]),
                    });
                }
            }
            "stream_event" if !from_subagent => {
                let e = &v["event"];
                if e["type"] == "content_block_delta" && e["delta"]["type"] == "text_delta" {
                    out.push(AgentEvent::TextDelta {
                        text: str_of(&e["delta"]["text"]),
                    });
                }
            }
            "assistant" if !from_subagent => {
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str().unwrap_or_default() {
                        "text" => out.push(AgentEvent::Text {
                            text: str_of(&block["text"]),
                        }),
                        "tool_use" => out.push(AgentEvent::ToolCall {
                            id: str_of(&block["id"]),
                            name: str_of(&block["name"]),
                            input: block["input"].to_string(),
                        }),
                        _ => {}
                    }
                }
            }
            "user" if !from_subagent => {
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_result" {
                        out.push(AgentEvent::ToolResult {
                            id: str_of(&block["tool_use_id"]),
                            output: content_text(&block["content"]),
                            is_error: block["is_error"].as_bool().unwrap_or(false),
                        });
                    }
                }
            }
            "result" => {
                let u = &v["usage"];
                out.push(AgentEvent::Usage {
                    input_tokens: u64_of(&u["input_tokens"])
                        + u64_of(&u["cache_creation_input_tokens"])
                        + u64_of(&u["cache_read_input_tokens"]),
                    output_tokens: u64_of(&u["output_tokens"]),
                    cost_usd: v["total_cost_usd"].as_f64(),
                });
                let is_error = v["is_error"].as_bool().unwrap_or(false)
                    || v["subtype"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("error"));
                if is_error {
                    let mut message = str_of(&v["result"]);
                    if message.is_empty() {
                        message = content_text(&v["errors"]);
                    }
                    if message.is_empty() {
                        message = format!("Claude avslutade med {}", str_of(&v["subtype"]));
                    }
                    out.push(error(message));
                }
                out.push(AgentEvent::Finished { ok: !is_error });
            }
            _ => {}
        }
        out
    }
}

/// `codex exec --json`. Formatet är taget från Codex dokumentation och inte
/// verifierat mot en inloggad Codex här.
#[derive(Default)]
pub struct CodexParser;

impl EventParser for CodexParser {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![AgentEvent::Log { line: line.into() }];
        };
        let mut out = Vec::new();
        let item = &v["item"];
        let id = str_of(&item["id"]);
        match v["type"].as_str().unwrap_or_default() {
            "thread.started" => out.push(AgentEvent::Started {
                conversation_id: str_of(&v["thread_id"]),
            }),
            "item.started" => match item["type"].as_str().unwrap_or_default() {
                "command_execution" => out.push(AgentEvent::ToolCall {
                    id,
                    name: "Shell".into(),
                    input: str_of(&item["command"]),
                }),
                "mcp_tool_call" => out.push(AgentEvent::ToolCall {
                    id,
                    name: format!("{}.{}", str_of(&item["server"]), str_of(&item["tool"])),
                    input: item["arguments"].to_string(),
                }),
                _ => {}
            },
            "item.completed" => match item["type"].as_str().unwrap_or_default() {
                "agent_message" => out.push(AgentEvent::Text {
                    text: str_of(&item["text"]),
                }),
                "command_execution" => out.push(AgentEvent::ToolResult {
                    id,
                    output: str_of(&item["aggregated_output"]),
                    is_error: item["exit_code"].as_i64().is_some_and(|c| c != 0)
                        || item["status"] == "failed",
                }),
                "mcp_tool_call" => out.push(AgentEvent::ToolResult {
                    id,
                    output: content_text(&item["result"]["content"]),
                    is_error: item["status"] == "failed",
                }),
                "file_change" => {
                    let files: Vec<String> = item["changes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|c| format!("{} {}", str_of(&c["kind"]), str_of(&c["path"])))
                        .collect();
                    out.push(AgentEvent::ToolCall {
                        id: id.clone(),
                        name: "Ändrade filer".into(),
                        input: files.join("\n"),
                    });
                    out.push(AgentEvent::ToolResult {
                        id,
                        output: String::new(),
                        is_error: item["status"] == "failed",
                    });
                }
                "web_search" => out.push(AgentEvent::ToolCall {
                    id,
                    name: "Webbsökning".into(),
                    input: str_of(&item["query"]),
                }),
                "error" => out.push(error(str_of(&item["message"]))),
                _ => {}
            },
            "turn.completed" => {
                let u = &v["usage"];
                out.push(AgentEvent::Usage {
                    input_tokens: u64_of(&u["input_tokens"]),
                    output_tokens: u64_of(&u["output_tokens"]),
                    cost_usd: None,
                });
                out.push(AgentEvent::Finished { ok: true });
            }
            "turn.failed" => {
                out.push(error(str_of(&v["error"]["message"])));
                out.push(AgentEvent::Finished { ok: false });
            }
            "error" => out.push(error(str_of(&v["message"]))),
            _ => {}
        }
        out
    }
}

/// `agy --output-format stream-json` (agy 1.6.0).
#[derive(Default)]
pub struct AgyParser {
    /// Steg vars verktygsanrop redan skickats.
    announced: Vec<u64>,
}

impl EventParser for AgyParser {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![AgentEvent::Log { line: line.into() }];
        };
        let mut out = Vec::new();
        match v["event"].as_str().unwrap_or_default() {
            "init" => out.push(AgentEvent::Started {
                conversation_id: str_of(&v["conversation_id"]),
            }),
            "step_update" => {
                let s = &v["step_update"];
                let step = u64_of(&s["step_index"]);
                let state = s["state"].as_str().unwrap_or_default();
                match s["step_type"].as_str().unwrap_or_default() {
                    "agent_response" => {
                        let text = str_of(&s["text_delta"]);
                        if !text.is_empty() {
                            out.push(AgentEvent::TextDelta { text });
                        }
                    }
                    "tool" => {
                        let id = format!("step-{step}");
                        if !self.announced.contains(&step) {
                            self.announced.push(step);
                            out.push(AgentEvent::ToolCall {
                                id: id.clone(),
                                name: str_of(&s["tool_name"]),
                                input: s["tool_info"]["parameters"].to_string(),
                            });
                        }
                        if state != "ACTIVE" {
                            out.push(AgentEvent::ToolResult {
                                id,
                                output: content_text(&s["tool_info"]["output"]),
                                is_error: state == "ERROR" || state == "FAILED",
                            });
                        }
                    }
                    _ => {}
                }
            }
            "result" => {
                let r = &v["result"];
                let u = &r["usage"];
                out.push(AgentEvent::Usage {
                    input_tokens: u64_of(&u["input_tokens"]) + u64_of(&u["cache_read_tokens"]),
                    output_tokens: u64_of(&u["output_tokens"]),
                    cost_usd: None,
                });
                let ok = r["status"] == "SUCCESS";
                if !ok {
                    let mut message = str_of(&r["error"]);
                    if message.is_empty() {
                        message = format!("agy avslutade med {}", str_of(&r["status"]));
                    }
                    out.push(error(message));
                }
                out.push(AgentEvent::Finished { ok });
            }
            _ => {}
        }
        out
    }

    /// agy skriver felet både i `result` och på stderr; stderr blir bara logg.
    fn parse_stderr(&mut self, line: &str) -> Vec<AgentEvent> {
        vec![AgentEvent::Log { line: line.into() }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_all(parser: &mut dyn EventParser, lines: &str) -> Vec<AgentEvent> {
        lines
            .lines()
            .filter(|l| !l.trim().is_empty())
            .flat_map(|l| parser.parse_line(l))
            .collect()
    }

    /// Förkortad verklig utdata från Claude Code 2.1.329.
    const CLAUDE: &str = r#"
{"type":"system","subtype":"init","cwd":"/tmp/x","session_id":"aaa66c6e","tools":["Read"]}
{"type":"system","subtype":"status","status":"requesting","session_id":"aaa66c6e"}
{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_01","name":"Read","input":{}}},"parent_tool_use_id":null}
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_01","name":"Read","input":{"file_path":"/tmp/x/fil.txt"}}]},"parent_tool_use_id":null}
{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_01","type":"tool_result","content":"1\thej\n"}]},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"thinking_delta","thinking":""}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Innehållet "}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"är hej"}},"parent_tool_use_id":null}
{"type":"assistant","message":{"content":[{"type":"text","text":"Innehållet är hej"}]},"parent_tool_use_id":null}
{"type":"assistant","message":{"content":[{"type":"text","text":"från underagent"}]},"parent_tool_use_id":"toolu_99"}
{"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}}
{"type":"result","subtype":"success","is_error":false,"result":"Innehållet är hej","session_id":"aaa66c6e","total_cost_usd":0.003,"usage":{"input_tokens":4,"cache_creation_input_tokens":10,"cache_read_input_tokens":20,"output_tokens":254}}
"#;

    #[test]
    fn claude_stream_becomes_common_events() {
        let events = parse_all(&mut ClaudeParser::default(), CLAUDE);
        assert_eq!(
            events,
            vec![
                AgentEvent::Started {
                    conversation_id: "aaa66c6e".into()
                },
                AgentEvent::ToolCall {
                    id: "toolu_01".into(),
                    name: "Read".into(),
                    input: r#"{"file_path":"/tmp/x/fil.txt"}"#.into()
                },
                AgentEvent::ToolResult {
                    id: "toolu_01".into(),
                    output: "1\thej\n".into(),
                    is_error: false
                },
                AgentEvent::TextDelta {
                    text: "Innehållet ".into()
                },
                AgentEvent::TextDelta {
                    text: "är hej".into()
                },
                AgentEvent::Text {
                    text: "Innehållet är hej".into()
                },
                AgentEvent::Usage {
                    input_tokens: 34,
                    output_tokens: 254,
                    cost_usd: Some(0.003)
                },
                AgentEvent::Finished { ok: true },
            ]
        );
    }

    #[test]
    fn claude_error_result_is_an_error_event() {
        let events = parse_all(
            &mut ClaudeParser::default(),
            r#"{"type":"result","subtype":"success","is_error":true,"result":"Claude AI usage limit reached|1797611400","usage":{}}"#,
        );
        assert!(events.contains(&AgentEvent::Error {
            message: "Claude AI usage limit reached|1797611400".into(),
            quota: true
        }));
        assert_eq!(events.last(), Some(&AgentEvent::Finished { ok: false }));
    }

    /// Verklig utdata från agy 1.6.0 (förkortad).
    const AGY: &str = r#"
{"event":"init","conversation_id":"169a6f64","init":{"cwd":"/tmp/x","tools":["read_file"]}}
{"event":"step_update","step_update":{"conversation_id":"169a6f64","step_index":0,"state":"DONE","step_type":"user_input"}}
{"event":"step_update","step_update":{"conversation_id":"169a6f64","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/tmp/x/fil.txt"}}}}
{"event":"step_update","step_update":{"conversation_id":"169a6f64","step_index":2,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/tmp/x/fil.txt"},"output":"1 lines, 4 bytes"}}}
{"event":"step_update","step_update":{"conversation_id":"169a6f64","step_index":3,"state":"ACTIVE","step_type":"agent_response","text_delta":"Innehållet är `hej`"}}
{"event":"step_update","step_update":{"conversation_id":"169a6f64","step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"\n"}}
{"event":"result","result":{"conversation_id":"169a6f64","status":"SUCCESS","response":"Innehållet är `hej`\n","usage":{"input_tokens":15757,"output_tokens":136,"cache_read_tokens":15023}}}
"#;

    #[test]
    fn agy_stream_becomes_common_events() {
        let events = parse_all(&mut AgyParser::default(), AGY);
        assert_eq!(
            events[0],
            AgentEvent::Started {
                conversation_id: "169a6f64".into()
            }
        );
        assert_eq!(
            events[1],
            AgentEvent::ToolCall {
                id: "step-2".into(),
                name: "read_file".into(),
                input: r#"{"Path":"/tmp/x/fil.txt"}"#.into()
            }
        );
        assert_eq!(
            events[2],
            AgentEvent::ToolResult {
                id: "step-2".into(),
                output: "1 lines, 4 bytes".into(),
                is_error: false
            }
        );
        let text: String = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TextDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Innehållet är `hej`\n");
        assert_eq!(events.last(), Some(&AgentEvent::Finished { ok: true }));
    }

    #[test]
    fn agy_quota_error_is_flagged() {
        let events = parse_all(
            &mut AgyParser::default(),
            r#"{"event":"result","result":{"status":"ERROR","response":"","error":"Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 41h10m7s.","usage":{}}}"#,
        );
        assert!(matches!(events[1], AgentEvent::Error { quota: true, .. }));
        assert_eq!(events[2], AgentEvent::Finished { ok: false });
    }

    const CODEX: &str = r#"
{"type":"thread.started","thread_id":"0199a213-81c0"}
{"type":"turn.started"}
{"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"**Tänker**"}}
{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"bash -lc ls","aggregated_output":"","exit_code":null,"status":"in_progress"}}
{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"bash -lc ls","aggregated_output":"fil.txt\n","exit_code":0,"status":"completed"}}
{"type":"item.completed","item":{"id":"item_2","type":"agent_message","text":"Klart."}}
{"type":"turn.completed","usage":{"input_tokens":24763,"cached_input_tokens":24448,"output_tokens":122}}
"#;

    #[test]
    fn codex_stream_becomes_common_events() {
        let events = parse_all(&mut CodexParser, CODEX);
        assert_eq!(
            events,
            vec![
                AgentEvent::Started {
                    conversation_id: "0199a213-81c0".into()
                },
                AgentEvent::ToolCall {
                    id: "item_1".into(),
                    name: "Shell".into(),
                    input: "bash -lc ls".into()
                },
                AgentEvent::ToolResult {
                    id: "item_1".into(),
                    output: "fil.txt\n".into(),
                    is_error: false
                },
                AgentEvent::Text {
                    text: "Klart.".into()
                },
                AgentEvent::Usage {
                    input_tokens: 24763,
                    output_tokens: 122,
                    cost_usd: None
                },
                AgentEvent::Finished { ok: true },
            ]
        );
    }

    #[test]
    fn codex_failed_turn_is_an_error() {
        let events = parse_all(
            &mut CodexParser,
            r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit."}}"#,
        );
        assert!(matches!(events[0], AgentEvent::Error { quota: true, .. }));
    }

    #[test]
    fn non_json_lines_are_logged() {
        assert_eq!(
            ClaudeParser::default().parse_line("hej"),
            vec![AgentEvent::Log { line: "hej".into() }]
        );
    }
}

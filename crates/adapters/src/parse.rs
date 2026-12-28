//! Tolkar för respektive CLI:s JSON-rader. Okända rader ignoreras, så att nya
//! CLI-versioner med fler händelsetyper inte stör.

use sc_core::approval::EXIT_PLAN_MODE;
use sc_core::event::looks_like_quota_error;
use sc_core::{AgentEvent, EventParser, LimitWindow};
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

type ModelUse = (String, Option<String>);

/// Från Claude 5 är texten i ett `thinking`-block skriven till användaren. Äldre modeller
/// lägger sitt tänkande där.
fn narrates_in_thinking(model: &str) -> bool {
    model
        .split('-')
        .find_map(|part| part.parse::<u32>().ok())
        .is_some_and(|major| major >= 5)
}

/// En händelse när modell eller nivå blivit känd eller ändrats.
fn model_change(
    reported: &mut Option<ModelUse>,
    model: &str,
    effort: Option<&str>,
) -> Option<AgentEvent> {
    let model = model.trim();
    if model.is_empty() || model == "<synthetic>" {
        return None;
    }
    let now = (model.to_string(), effort.map(str::to_string));
    if reported.as_ref() == Some(&now) {
        return None;
    }
    *reported = Some(now.clone());
    Some(AgentEvent::Model {
        model: now.0,
        effort: now.1,
    })
}

/// Id för `get_settings`-frågan som köraren skickar i en strömmad körning.
pub(crate) const SETTINGS_REQUEST: &str = "sc-settings";

/// Rader som styr stdin i en strömmad körning. De blir inga händelser.
pub(crate) enum Mark {
    /// `system/init`: en tur börjar.
    Init,
    /// Ekot av ett meddelande från stdin, när CLI:t läser det (`--replay-user-messages`).
    Replay(uuid::Uuid),
}

pub(crate) fn claude_mark(line: &str) -> Option<Mark> {
    if !line.contains("\"isReplay\"") && !line.contains("\"init\"") {
        return None;
    }
    let v = serde_json::from_str::<Value>(line).ok()?;
    match v["type"].as_str()? {
        "system" if v["subtype"] == "init" => Some(Mark::Init),
        "user" if v["isReplay"] == true => v["uuid"].as_str()?.parse().ok().map(Mark::Replay),
        _ => None,
    }
}

/// `claude -p --output-format stream-json --verbose --include-partial-messages`
#[derive(Default)]
pub struct ClaudeParser {
    session_id: uuid::Uuid,
    started: bool,
    /// Ur `init`. Inte alltid den modell som används (t.ex. haiku i plan-läge).
    model: String,
    context: u64,
    /// `--input-format stream-json`: inställningarna går att fråga efter.
    stream: bool,
    /// Ur svaret på `get_settings`.
    applied: String,
    /// `message.model` från huvudagenten: sanningen.
    answered: String,
    effort: Option<String>,
    reported: Option<ModelUse>,
    /// Kostnaden hittills. `total_cost_usd` räknar hela processen, även tidigare turer.
    cost: f64,
    /// Det avvisade kvotfönstret, tills ett nytt besked eller turens slut.
    rejected: Option<Value>,
    /// Turens kvotfel är redan visat, så `result` visar det inte en gång till.
    quota_shown: bool,
}

impl ClaudeParser {
    pub(crate) fn for_session(session_id: uuid::Uuid) -> Self {
        Self {
            session_id,
            stream: true,
            ..Default::default()
        }
    }

    /// Utan ström finns inget att fråga: nivån är den begärda.
    pub(crate) fn with_effort(effort: Option<String>) -> Self {
        Self {
            effort,
            ..Default::default()
        }
    }

    fn model_event(&mut self) -> Option<AgentEvent> {
        let model = [&self.answered, &self.applied, &self.model]
            .into_iter()
            .take(if self.stream { 2 } else { 3 })
            .find(|m| !m.is_empty())?;
        model_change(&mut self.reported, model, self.effort.as_deref())
    }
}

/// Planens första rad, utan rubriktecken.
fn plan_title(plan: &str) -> String {
    plan.lines()
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| !l.is_empty())
        .unwrap_or("Plan")
        .chars()
        .take(80)
        .collect()
}

/// Namn på kvotfönster ur fönstrets längd.
fn window_name(key: &str) -> String {
    match key {
        "five_hour" | "5h" => "5 hours".into(),
        "seven_day" | "weekly" => "Week".into(),
        "seven_day_opus" => "Week (Opus)".into(),
        "seven_day_sonnet" => "Week (Sonnet)".into(),
        other => other.replace('_', " "),
    }
}

fn scope_name(v: &Value) -> Option<&str> {
    match v {
        Value::String(s) => Some(s.trim()).filter(|s| !s.is_empty()),
        Value::Object(map) => ["display_name", "displayName", "label", "name", "title"]
            .iter()
            .find_map(|k| map.get(*k)?.as_str().map(str::trim))
            .filter(|s| !s.is_empty()),
        _ => None,
    }
}

fn title_case(s: &str) -> String {
    let mut out = String::new();
    for (i, word) in s.split('_').filter(|w| !w.is_empty()).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

fn claude_report_window_name(item: &Value) -> String {
    let kind = item["kind"].as_str().unwrap_or_default();
    let group = item["group"].as_str().unwrap_or_default();
    let scope = scope_name(&item["scope"]);
    match kind {
        "session" => match scope {
            Some(s) => format!("5 hours ({s})"),
            None => "5 hours".into(),
        },
        "weekly_all" => match scope {
            Some(s) => format!("Week ({s})"),
            None => "Week".into(),
        },
        other => {
            if let Some(rest) = other.strip_prefix("weekly_") {
                let suffix = scope
                    .map(str::to_string)
                    .unwrap_or_else(|| title_case(rest));
                format!("Week ({suffix})")
            } else if group == "weekly" {
                match scope {
                    Some(s) => format!("Week ({s})"),
                    None if other.is_empty() => "Week".into(),
                    None => format!("Week ({})", title_case(other)),
                }
            } else if group == "session" {
                match scope {
                    Some(s) => format!("5 hours ({s})"),
                    None => "5 hours".into(),
                }
            } else {
                match scope {
                    Some(s) => s.into(),
                    None => title_case(other),
                }
            }
        }
    }
}

/// `usage_report` från `claude -p --output-format stream-json --verbose /usage`.
/// Returnerar `None` om ingen rad innehåller `usage_report` (äldre Claude Code).
pub fn claude_usage_report(text: &str) -> Option<Vec<LimitWindow>> {
    let report = text.lines().rev().find_map(|line| {
        if !line.contains("\"usage_report\"") {
            return None;
        }
        let v = serde_json::from_str::<Value>(line).ok()?;
        let report = v.get("usage_report")?;
        report.is_object().then(|| report.clone())
    })?;
    Some(claude_limit_list(&report["rate_limits"]["limits"]))
}

/// Claudes usage-API har samma lista som CLI:ns `/usage`.
pub fn claude_api(text: &str) -> Vec<LimitWindow> {
    let v: Value = serde_json::from_str(text).unwrap_or_default();
    claude_limit_list(&v["limits"])
}

/// ChatGPT:s usage-API för Codex.
pub fn codex_api(text: &str) -> Vec<LimitWindow> {
    let v: Value = serde_json::from_str(text).unwrap_or_default();
    ["primary_window", "secondary_window"]
        .iter()
        .filter_map(|key| {
            let w = &v["rate_limit"][*key];
            Some(LimitWindow {
                name: codex_window_name(w["limit_window_seconds"].as_u64()? / 60),
                used_percent: w["used_percent"].as_f64()?.clamp(0.0, 100.0),
                resets_at: w["reset_at"].as_i64(),
            })
        })
        .collect()
}

fn claude_limit_list(limits: &Value) -> Vec<LimitWindow> {
    let mut out: Vec<LimitWindow> = limits
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let percent = item["percent"].as_f64()?;
            let name = claude_report_window_name(item);
            if name.is_empty() {
                return None;
            }
            Some(LimitWindow {
                name,
                used_percent: percent.clamp(0.0, 100.0),
                resets_at: item["resets_at"]
                    .as_str()
                    .and_then(unix_from_rfc3339)
                    .or_else(|| item["resets_at"].as_i64()),
            })
        })
        .collect();
    out.sort_by_key(|w| match w.name.as_str() {
        "5 hours" => 0,
        "Week" => 1,
        s if s.starts_with("5 hours") => 2,
        s if s.starts_with("Week") => 3,
        _ => 4,
    });
    out
}

/// `rate_limit_event` från Claude Code: `unifiedWindows.<namn>.utilization` (0–1).
fn claude_limits(info: &Value) -> Vec<LimitWindow> {
    let mut out: Vec<LimitWindow> = info["unifiedWindows"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, w)| {
            Some(LimitWindow {
                name: window_name(key),
                used_percent: (w["utilization"].as_f64()? * 100.0).clamp(0.0, 100.0),
                resets_at: w["resetsAt"].as_i64(),
            })
        })
        .collect();
    out.sort_by_key(|w| w.name != "5 hours");
    out
}

/// Kvotfönstren när `info` avvisar förfrågan: det avvisade räknas som helt slut, med exakt
/// den återställningstid Claude anger. Övriga får inte se slut ut, för då väntar vi på dem.
fn rejected_limits(info: &Value) -> Vec<LimitWindow> {
    let mut windows = claude_limits(info);
    let name = info["rateLimitType"].as_str().map(window_name);
    let known = name
        .as_ref()
        .and_then(|n| windows.iter().position(|w| w.name == *n));
    let resets_at = info["resetsAt"]
        .as_i64()
        .or_else(|| known.and_then(|i| windows[i].resets_at));
    if name.is_none() && resets_at.is_none() {
        return windows;
    }
    for w in &mut windows {
        if w.used_percent < 100.0 {
            w.used_percent = w.used_percent.min(sc_core::wakeup::EXHAUSTED_PERCENT - 0.1);
        }
    }
    let window = LimitWindow {
        name: name.unwrap_or_else(|| "Limit".into()),
        used_percent: 100.0,
        resets_at,
    };
    match known {
        Some(i) => windows[i] = window,
        None => windows.push(window),
    }
    windows
}

/// Ett 429 som går över av sig självt, inte en slut kvot.
fn transient_error(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.starts_with("api error")
        || ["temporarily", "overloaded", "not your usage limit"]
            .iter()
            .any(|needle| lower.contains(needle))
}

impl ClaudeParser {
    /// Claude svarar på slut kvot med ett eget `assistant`-meddelande. Det visas som fel,
    /// inte som ett svar.
    fn quota_message(&mut self, v: &Value) -> Option<Vec<AgentEvent>> {
        let error = v["error"].as_str();
        let api_error = v["apiError"].as_str();
        if error.is_none() && api_error.is_none() {
            return None;
        }
        let text = v["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let limits = &v["quotaLimits"];
        let rejected = limits["status"] == "rejected";
        let quota = api_error == Some("usage_limit_reached")
            || rejected
            || (error == Some("rate_limit")
                && (self.rejected.is_some() || !transient_error(&text)));
        if !quota {
            return None;
        }
        let mut out = Vec::new();
        if rejected {
            self.rejected = Some(limits.clone());
        }
        if let Some(info) = &self.rejected {
            let windows = rejected_limits(info);
            if !windows.is_empty() {
                out.push(AgentEvent::Limits { windows });
            }
        }
        self.quota_shown = true;
        out.push(AgentEvent::Error {
            quota: true,
            message: if text.trim().is_empty() {
                "Claude's usage limit is reached.".into()
            } else {
                text
            },
        });
        Some(out)
    }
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
            "control_request" if v["request"]["subtype"] == "can_use_tool" => {
                let r = &v["request"];
                let input = &r["input"];
                if let (Some(id), Some(tool), Some(_)) = (
                    v["request_id"].as_str(),
                    r["tool_name"].as_str(),
                    input.as_object(),
                ) {
                    let input_json = input.to_string();
                    let summary = if tool == EXIT_PLAN_MODE {
                        plan_title(input["plan"].as_str().unwrap_or_default())
                    } else {
                        [
                            "command",
                            "file_path",
                            "path",
                            "notebook_path",
                            "query",
                            "url",
                        ]
                        .iter()
                        .find_map(|k| input[*k].as_str())
                        .unwrap_or(&input_json)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                    };
                    out.push(AgentEvent::ApprovalRequested {
                        request: sc_core::ApprovalRequest {
                            id: id.into(),
                            session_id: self.session_id,
                            tool: tool.into(),
                            summary,
                            input_json,
                            created_at: sc_core::now(),
                        },
                    });
                }
            }
            "system" if v["subtype"] == "init" => {
                self.model = str_of(&v["model"]);
                if !self.started {
                    self.started = true;
                    out.push(AgentEvent::Started {
                        conversation_id: str_of(&v["session_id"]),
                    });
                }
                if !self.stream {
                    out.extend(self.model_event());
                }
            }
            "control_response" if v["response"]["request_id"] == SETTINGS_REQUEST => {
                // En äldre CLI svarar med fel; då räcker `message.model`.
                let applied = &v["response"]["response"]["applied"];
                if let Some(model) = applied["model"].as_str() {
                    self.applied = model.into();
                    self.effort = applied["effort"].as_str().map(str::to_string);
                    out.extend(self.model_event());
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
                if let Some(events) = self.quota_message(&v) {
                    out.extend(events);
                    return out;
                }
                if let Some(model) = v["message"]["model"].as_str()
                    && model != "<synthetic>"
                {
                    self.answered = model.into();
                    out.extend(self.model_event());
                }
                let u = &v["message"]["usage"];
                let used = u64_of(&u["input_tokens"])
                    + u64_of(&u["cache_creation_input_tokens"])
                    + u64_of(&u["cache_read_input_tokens"])
                    + u64_of(&u["output_tokens"]);
                if used > 0 && used != self.context {
                    self.context = used;
                    out.push(AgentEvent::Context { used, window: 0 });
                }
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str().unwrap_or_default() {
                        "text" => out.push(AgentEvent::Text {
                            text: str_of(&block["text"]),
                        }),
                        // En längre text mellan två verktygsanrop, t.ex. svaret på en fråga
                        // under arbetet, kommer sammanfattad så här. Själva tänkandet är tomt.
                        "thinking" if narrates_in_thinking(&self.answered) => {
                            let text = str_of(&block["thinking"]).trim().to_string();
                            if !text.is_empty() {
                                out.push(AgentEvent::Text { text });
                            }
                        }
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
            "rate_limit_event" => {
                let info = &v["rate_limit_info"];
                self.rejected = (info["status"] == "rejected").then(|| info.clone());
                let windows = if self.rejected.is_some() {
                    rejected_limits(info)
                } else {
                    claude_limits(info)
                };
                if !windows.is_empty() {
                    out.push(AgentEvent::Limits { windows });
                }
            }
            "result" => {
                let u = &v["usage"];
                let cost_usd = v["total_cost_usd"].as_f64().map(|total| {
                    let turn = (total - self.cost).max(0.0);
                    self.cost = total;
                    turn
                });
                out.push(AgentEvent::Usage {
                    input_tokens: u64_of(&u["input_tokens"])
                        + u64_of(&u["cache_creation_input_tokens"])
                        + u64_of(&u["cache_read_input_tokens"]),
                    output_tokens: u64_of(&u["output_tokens"]),
                    cost_usd,
                });
                let models = &v["modelUsage"];
                let window = models[self.model.as_str()]["contextWindow"]
                    .as_u64()
                    .or_else(|| {
                        models
                            .as_object()
                            .into_iter()
                            .flatten()
                            .filter_map(|(_, m)| m["contextWindow"].as_u64())
                            .max()
                    })
                    .unwrap_or(0);
                if self.context > 0 {
                    out.push(AgentEvent::Context {
                        used: self.context,
                        window,
                    });
                }
                let is_error = v["is_error"].as_bool().unwrap_or(false)
                    || v["subtype"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("error"));
                let shown = std::mem::take(&mut self.quota_shown);
                let rejected = self.rejected.take().is_some();
                if is_error && !shown {
                    let mut message = str_of(&v["result"]);
                    if message.is_empty() {
                        message = content_text(&v["errors"]);
                    }
                    if message.is_empty() {
                        message = format!("Claude exited with {}", str_of(&v["subtype"]));
                    }
                    out.push(AgentEvent::Error {
                        quota: rejected || looks_like_quota_error(&message),
                        message,
                    });
                }
                out.push(AgentEvent::Finished {
                    ok: !is_error && !shown,
                });
            }
            _ => {}
        }
        out
    }
}

/// `codex exec --json`. Kontext och kvot finns inte i JSON-strömmen, så de läses ur
/// Codex egen sessionsfil (`~/.codex/sessions/…/rollout-…-<tråd>.jsonl`) efter varje tur.
#[derive(Default)]
pub struct CodexParser {
    thread: String,
    reported: Option<ModelUse>,
}

/// Modell och nivå ur sista `turn_context`-raden. Nivån saknas när den inte valts.
fn codex_turn_context(text: &str) -> Option<ModelUse> {
    let v = text
        .lines()
        .rev()
        .filter(|l| l.contains("\"turn_context\""))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["type"] == "turn_context")?;
    let model = v["payload"]["model"].as_str()?;
    let effort = v["payload"]["effort"].as_str().map(str::to_string);
    Some((model.into(), effort))
}

/// Sessionsfilen för en tråd. Letar bara i de senaste dagarnas mappar.
fn codex_rollout(thread: &str) -> Option<std::path::PathBuf> {
    fn newest(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut v: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        v.sort();
        v.reverse();
        v
    }
    if thread.is_empty() {
        return None;
    }
    let root = sc_core::models::codex_home()?.join("sessions");
    let days = newest(&root)
        .into_iter()
        .take(2)
        .flat_map(|y| newest(&y).into_iter().take(2))
        .flat_map(|m| newest(&m).into_iter().take(3))
        .take(3);
    for day in days {
        for entry in std::fs::read_dir(day).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(&format!("{thread}.jsonl")) {
                return Some(entry.path());
            }
        }
    }
    None
}

fn codex_window_name(minutes: u64) -> String {
    match minutes {
        300 => "5 hours".into(),
        10080 => "Week".into(),
        m if m > 0 && m % 1440 == 0 => format!("{} days", m / 1440),
        m if m >= 60 => format!("{} hours", m / 60),
        m => format!("{m} min"),
    }
}

fn codex_session_windows(rate_limits: &Value) -> Vec<LimitWindow> {
    ["primary", "secondary"]
        .iter()
        .filter_map(|k| {
            let w = &rate_limits[*k];
            let minutes = w["window_minutes"].as_u64()?;
            Some(LimitWindow {
                name: codex_window_name(minutes),
                used_percent: w["used_percent"].as_f64()?.clamp(0.0, 100.0),
                resets_at: w["resets_at"].as_i64(),
            })
        })
        .collect()
}

/// Tolkar en JSON-RPC-rad från `codex app-server`. Returnerar `None` för andra rader än svar `id: 2`.
pub fn codex_app_server_line(line: &str) -> Option<Result<Vec<LimitWindow>, String>> {
    let v = serde_json::from_str::<Value>(line).ok()?;
    if v["id"].as_i64() != Some(2) {
        return None;
    }
    if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
        let msg = err["message"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Could not read quota from Codex.");
        return Some(Err(msg.into()));
    }
    let rl = if v["result"]["rateLimits"].is_object() {
        &v["result"]["rateLimits"]
    } else {
        &v["result"]["rateLimitsByLimitId"]["codex"]
    };
    let windows: Vec<LimitWindow> = ["primary", "secondary"]
        .iter()
        .filter_map(|k| {
            let w = &rl[*k];
            let minutes = w["windowDurationMins"].as_u64()?;
            Some(LimitWindow {
                name: codex_window_name(minutes),
                used_percent: w["usedPercent"].as_f64()?.clamp(0.0, 100.0),
                resets_at: w["resetsAt"].as_i64(),
            })
        })
        .collect();
    if windows.is_empty() {
        Some(Err("Could not read quota from Codex.".into()))
    } else {
        Some(Ok(windows))
    }
}

/// Tolkar utdata från `codex app-server` och hämtar svaret på `account/rateLimits/read` (`id: 2`).
pub fn codex_app_server_limits(text: &str) -> Result<Vec<LimitWindow>, String> {
    text.lines()
        .find_map(codex_app_server_line)
        .unwrap_or_else(|| Err("Could not read quota from Codex.".into()))
}

/// Sista icke-tomma `token_count`-kvoten i en eller flera sessionsrader (för reservvägen).
/// Fönster vars `resets_at` passerat `now` blir 0 % utan återställningstid.
pub fn codex_session_limits(text: &str, now: i64) -> Option<(Vec<LimitWindow>, Option<i64>)> {
    for line in text.lines().rev() {
        if !line.contains("\"token_count\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let p = if v["payload"].is_object() {
            &v["payload"]
        } else {
            &v
        };
        if p["type"].as_str() != Some("token_count") {
            continue;
        }
        let mut windows = codex_session_windows(&p["rate_limits"]);
        if windows.is_empty() {
            continue;
        }
        for w in &mut windows {
            if w.resets_at.is_some_and(|r| r <= now) {
                w.used_percent = 0.0;
                w.resets_at = None;
            }
        }
        let at = v["timestamp"]
            .as_str()
            .and_then(unix_from_rfc3339)
            .or_else(|| p["timestamp"].as_str().and_then(unix_from_rfc3339));
        return Some((windows, at));
    }
    None
}

/// Senaste Codex-kvoten på den här datorn (reservväg ur de 10 nyaste sessionsfilerna).
pub fn codex_latest_limits(now: i64) -> Option<(Vec<LimitWindow>, i64)> {
    let root = sc_core::models::codex_home()?.join("sessions");
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    let mut dirs = vec![root];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file()
                && entry.file_name().to_string_lossy().starts_with("rollout-")
                && path.extension().is_some_and(|ext| ext == "jsonl")
                && let Ok(modified) = entry.metadata().and_then(|m| m.modified())
            {
                files.push((modified, path));
            }
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (modified, path) in files.into_iter().take(10) {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if let Some((windows, ts)) = codex_session_limits(&text, now) {
            let at = ts.unwrap_or_else(|| {
                modified
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(now)
            });
            return Some((windows, at));
        }
    }
    None
}

/// `agy usage --json`: grupper med fönster och hur stor del som återstår.
pub fn agy_usage(text: &str) -> Vec<LimitWindow> {
    let Some(v) = text
        .lines()
        .find_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for g in v["command"]["data"]["groups"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let group = str_of(&g["name"])
            .replace(" models", "")
            .replace(" Models", "");
        for b in g["buckets"].as_array().into_iter().flatten() {
            if b["disabled"].as_bool() == Some(true) {
                continue;
            }
            let Some(left) = b["remaining_fraction"].as_f64() else {
                continue;
            };
            out.push(LimitWindow {
                name: format!("{group} · {}", window_name(&str_of(&b["window"]))),
                used_percent: ((1.0 - left) * 100.0).clamp(0.0, 100.0),
                resets_at: b["reset_time"].as_str().and_then(unix_from_rfc3339),
            });
        }
    }
    out
}

/// RFC 3339 (`2026-12-20T08:00:06Z`, `+01:00`, `-05:30`, med ev. bråksekunder) → Unix-sekunder.
pub fn unix_from_rfc3339(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date, rest) = s.split_once('T').or_else(|| s.split_once('t'))?;
    let (time_part, offset_secs) = if let Some(t) = rest.strip_suffix(['Z', 'z']) {
        (t, 0i64)
    } else if let Some(pos) = rest.rfind(['+', '-']) {
        let (t, off) = rest.split_at(pos);
        let sign = if off.starts_with('-') { -1i64 } else { 1i64 };
        let off = &off[1..];
        let (oh, om) = if let Some((h, m)) = off.split_once(':') {
            (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?)
        } else if off.len() == 4 {
            (off[..2].parse::<i64>().ok()?, off[2..].parse::<i64>().ok()?)
        } else {
            return None;
        };
        if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
            return None;
        }
        (t, sign * (oh * 3600 + om * 60))
    } else {
        (rest, 0i64)
    };
    let mut d = date.split('-').map(|x| x.parse::<i64>());
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    if d.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let (time_whole, frac) = match time_part.split_once('.') {
        Some((whole, frac)) => (whole, Some(frac)),
        None => (time_part, None),
    };
    if let Some(frac) = frac
        && (frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let mut t = time_whole.split(':').map(|x| x.parse::<i64>());
    let (h, min, sec) = (
        t.next()?.ok()?,
        t.next()?.ok()?,
        t.next().unwrap_or(Ok(0)).ok()?,
    );
    if t.next().is_some()
        || !(0..=23).contains(&h)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    // Dagar sedan 1970-01-01 (Howard Hinnants algoritm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + min * 60 + sec - offset_secs)
}

/// Kontext och kvot ur sista `token_count`-raden i en Codex-sessionsfil.
pub fn codex_token_count(text: &str) -> Vec<AgentEvent> {
    let Some(v) = text
        .lines()
        .rev()
        .filter(|l| l.contains("\"token_count\""))
        .find_map(|l| serde_json::from_str::<Value>(l).ok())
    else {
        return Vec::new();
    };
    let p = if v["payload"].is_object() {
        &v["payload"]
    } else {
        &v
    };
    let mut out = Vec::new();
    let info = &p["info"];
    let used = u64_of(&info["last_token_usage"]["total_tokens"]);
    if used > 0 {
        out.push(AgentEvent::Context {
            used,
            window: u64_of(&info["model_context_window"]),
        });
    }
    let windows = codex_session_windows(&p["rate_limits"]);
    if !windows.is_empty() {
        out.push(AgentEvent::Limits { windows });
    }
    out
}

impl EventParser for CodexParser {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![AgentEvent::Log { line: line.into() }];
        };
        let mut out = Vec::new();
        let item = &v["item"];
        let id = str_of(&item["id"]);
        match v["type"].as_str().unwrap_or_default() {
            "thread.started" => {
                self.thread = str_of(&v["thread_id"]);
                out.push(AgentEvent::Started {
                    conversation_id: self.thread.clone(),
                })
            }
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
                        name: "Changed files".into(),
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
                    name: "Web search".into(),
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
                if let Some(text) =
                    codex_rollout(&self.thread).and_then(|p| std::fs::read_to_string(p).ok())
                {
                    out.extend(codex_token_count(&text));
                    if let Some((model, effort)) = codex_turn_context(&text) {
                        let effort =
                            effort.or_else(|| sc_core::models::codex_default_effort(&model));
                        out.extend(model_change(&mut self.reported, &model, effort.as_deref()));
                    }
                }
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

/// `--log-file`. Filen tas bort när tolken försvinner.
struct LogFile(std::path::PathBuf);

impl Drop for LogFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `agy --output-format stream-json` (agy 1.6.0).
#[derive(Default)]
pub struct AgyParser {
    /// Steg vars verktygsanrop redan skickats.
    announced: Vec<u64>,
    /// Steg där `exit_plan_mode` redan skickats som chattext.
    plan_steps: Vec<u64>,
    /// Steg där `update_steps` redan hanterats.
    step_updates: Vec<u64>,
    /// Senaste `(title, status)`-ögonblicksbilden från `update_steps`.
    last_step_statuses: Vec<(String, String)>,
    /// Ackumulerade `text_delta` från pågående `agent_response`.
    streaming_text: String,
    /// Om någon icke-tom text redan strömmats under turen.
    emitted_text: bool,
    /// Senaste enskilda LLM-stegets kontextstorlek från `step_update.usage`.
    context: u64,
    /// Unika `step_index` för `agent_response`-steg i turen.
    agent_steps: Vec<u64>,
    /// Valda av användaren, och därför exakta.
    picked_model: Option<String>,
    picked_effort: Option<String>,
    log: Option<LogFile>,
    /// Ur loggen.
    logged: Option<ModelUse>,
    /// Senaste steget som loggen lästes för.
    read_at: Option<u64>,
    reported: Option<ModelUse>,
}

/// `Gemini Neon (High)` → modellen och nivån. Annat inom parentes hör till namnet.
fn split_agy_label(label: &str) -> ModelUse {
    if let Some((model, rest)) = label.rsplit_once(" (")
        && let Some(effort) = rest.strip_suffix(')')
    {
        let effort = effort.to_ascii_lowercase();
        if ["minimal", "low", "medium", "high", "xhigh", "max"].contains(&effort.as_str()) {
            return (model.into(), Some(effort));
        }
    }
    (label.into(), None)
}

/// Modellen agy:s bakgrund startades med, ur `--log-file`.
fn agy_log_model(log: &str) -> Option<ModelUse> {
    const MARK: &str = "Propagating selected model override to backend: label=\"";
    log.lines().rev().find_map(|line| {
        let (_, rest) = line.split_once(MARK)?;
        let (label, _) = rest.split_once('"')?;
        (!label.trim().is_empty()).then(|| split_agy_label(label.trim()))
    })
}

impl AgyParser {
    pub(crate) fn new(
        picked_model: Option<String>,
        picked_effort: Option<String>,
        log: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            picked_model,
            picked_effort,
            log: log.map(LogFile),
            ..Default::default()
        }
    }

    fn model_event(&mut self) -> Option<AgentEvent> {
        let logged = self.logged.as_ref();
        let model = self
            .picked_model
            .as_deref()
            .or_else(|| logged.map(|l| l.0.as_str()))?;
        let effort = self
            .picked_effort
            .as_deref()
            .or_else(|| logged.and_then(|l| l.1.as_deref()));
        model_change(&mut self.reported, model, effort)
    }

    fn read_log(&mut self) {
        if self.logged.is_none()
            && let Some(log) = &self.log
            && let Ok(bytes) = std::fs::read(&log.0)
        {
            self.logged = agy_log_model(&String::from_utf8_lossy(&bytes));
        }
    }

    fn flush_streaming(&mut self, out: &mut Vec<AgentEvent>) {
        if !self.streaming_text.is_empty() {
            let text = std::mem::take(&mut self.streaming_text);
            if !text.trim().is_empty() {
                out.push(AgentEvent::Text { text });
            }
        }
    }
}

impl EventParser for AgyParser {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![AgentEvent::Log { line: line.into() }];
        };
        let mut out = Vec::new();
        match v["event"].as_str().unwrap_or_default() {
            "init" => {
                out.push(AgentEvent::Started {
                    conversation_id: str_of(&v["conversation_id"]),
                });
                if self.picked_model.is_none()
                    && self.logged.is_none()
                    && let Some(model) = v["init"]["model"]
                        .as_str()
                        .map(str::trim)
                        .filter(|m| !m.is_empty())
                {
                    let (base, eff) = sc_core::models::split_agy_model_id(model);
                    self.logged = Some((base.to_string(), eff.map(str::to_string)));
                }
                out.extend(self.model_event());
            }
            "step_update" => {
                let s = &v["step_update"];
                let step = u64_of(&s["step_index"]);
                let state = s["state"].as_str().unwrap_or_default();
                if self.read_at != Some(step) {
                    self.read_at = Some(step);
                    self.read_log();
                    out.extend(self.model_event());
                }
                match s["step_type"].as_str().unwrap_or_default() {
                    "agent_response" => {
                        if !self.agent_steps.contains(&step) {
                            self.agent_steps.push(step);
                        }
                        let u = &s["usage"];
                        let used = u64_of(&u["input_tokens"])
                            + u64_of(&u["cache_read_tokens"])
                            + u64_of(&u["output_tokens"]);
                        if used > 0 && used != self.context {
                            self.context = used;
                            out.push(AgentEvent::Context { used, window: 0 });
                        }
                        let text = str_of(&s["text_delta"]);
                        if !text.is_empty() {
                            self.emitted_text = true;
                            self.streaming_text.push_str(&text);
                            out.push(AgentEvent::TextDelta { text });
                        }
                    }
                    "tool" => {
                        let tool_name = str_of(&s["tool_name"]);
                        if tool_name == "exit_plan_mode" || tool_name == EXIT_PLAN_MODE {
                            if let Some(plan) = s["tool_info"]["parameters"]["plan"]
                                .as_str()
                                .map(str::trim)
                                .filter(|p| !p.is_empty())
                                && !self.plan_steps.contains(&step)
                            {
                                self.plan_steps.push(step);
                                self.flush_streaming(&mut out);
                                self.emitted_text = true;
                                out.push(AgentEvent::Text {
                                    text: plan.to_string(),
                                });
                            }
                        } else if tool_name == "update_steps" {
                            if !self.step_updates.contains(&step) {
                                self.step_updates.push(step);
                                if let Some(steps) =
                                    s["tool_info"]["parameters"]["steps"].as_array()
                                {
                                    let mut next_steps = Vec::with_capacity(steps.len());
                                    let mut lines = Vec::new();
                                    for entry in steps {
                                        let title =
                                            entry["title"].as_str().unwrap_or_default().trim();
                                        if title.is_empty() {
                                            continue;
                                        }
                                        let status = entry["status"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .trim()
                                            .to_ascii_lowercase();
                                        let prev = self
                                            .last_step_statuses
                                            .iter()
                                            .find(|(t, _)| t == title)
                                            .map(|(_, st)| st.as_str());
                                        match status.as_str() {
                                            "done" if prev != Some("done") => {
                                                lines.push(format!("✓ {title}"));
                                            }
                                            "failed" if prev != Some("failed") => {
                                                lines.push(format!("✗ {title}"));
                                            }
                                            "in_progress" if prev != Some("in_progress") => {
                                                lines.push(format!("→ {title}"));
                                            }
                                            _ => {}
                                        }
                                        next_steps.push((title.to_string(), status));
                                    }
                                    self.last_step_statuses = next_steps;
                                    if !lines.is_empty() {
                                        self.flush_streaming(&mut out);
                                        out.push(AgentEvent::Text {
                                            text: lines.join("\n"),
                                        });
                                    }
                                }
                            }
                        } else {
                            let id = format!("step-{step}");
                            if !self.announced.contains(&step) {
                                self.announced.push(step);
                                self.streaming_text.clear();
                                out.push(AgentEvent::ToolCall {
                                    id: id.clone(),
                                    name: tool_name,
                                    input: s["tool_info"]["parameters"].to_string(),
                                });
                            }
                            if state != "ACTIVE" {
                                let mut output = content_text(&s["tool_info"]["output"]);
                                if output.trim().is_empty() {
                                    let err = &s["tool_info"]["error"];
                                    let msg = content_text(&err["message"]);
                                    if !msg.trim().is_empty() {
                                        output = msg;
                                    } else if !err.is_null() {
                                        output = content_text(err);
                                    }
                                }
                                out.push(AgentEvent::ToolResult {
                                    id,
                                    output,
                                    is_error: state == "ERROR" || state == "FAILED",
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
            "result" => {
                self.read_log();
                out.extend(self.model_event());
                let r = &v["result"];
                if !self.emitted_text
                    && let Some(resp) = r["response"]
                        .as_str()
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                {
                    self.emitted_text = true;
                    out.push(AgentEvent::Text {
                        text: resp.to_string(),
                    });
                }
                let u = &r["usage"];
                out.push(AgentEvent::Usage {
                    input_tokens: u64_of(&u["input_tokens"]) + u64_of(&u["cache_read_tokens"]),
                    output_tokens: u64_of(&u["output_tokens"]),
                    cost_usd: None,
                });
                // `result.usage` är summan över alla LLM-steg i turen; använd den bara
                // som reserv när inget steg rapporterat egen usage och turen har högst ett steg.
                if self.context == 0 && self.agent_steps.len() <= 1 {
                    let used = u64_of(&u["input_tokens"])
                        + u64_of(&u["cache_read_tokens"])
                        + u64_of(&u["output_tokens"]);
                    if used > 0 {
                        out.push(AgentEvent::Context { used, window: 0 });
                    }
                }
                let ok = r["status"] == "SUCCESS";
                if !ok {
                    let mut message = str_of(&r["error"]);
                    if message.is_empty() {
                        message = format!("agy exited with {}", str_of(&r["status"]));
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

    fn claude(lines: &[&str]) -> Vec<AgentEvent> {
        let mut parser = ClaudeParser::default();
        lines
            .iter()
            .flat_map(|line| parser.parse_line(line))
            .collect()
    }

    fn errors(events: &[AgentEvent]) -> Vec<(bool, &str)> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Error { quota, message } => Some((*quota, message.as_str())),
                _ => None,
            })
            .collect()
    }

    fn last_limits(events: &[AgentEvent]) -> &[LimitWindow] {
        events
            .iter()
            .rev()
            .find_map(|e| match e {
                AgentEvent::Limits { windows } => Some(windows.as_slice()),
                _ => None,
            })
            .unwrap_or_default()
    }

    const HIT: &str = "You've hit your 5-hour limit · resets 2:20am (Europe/Stockholm)";

    #[test]
    fn a_usage_limit_answer_is_one_quota_error_with_the_exact_reset() {
        let assistant = format!(
            r#"{{"type":"assistant","message":{{"model":"<synthetic>","content":[{{"type":"text","text":"{HIT}"}}]}},"error":"rate_limit","apiError":"usage_limit_reached","apiErrorStatus":429,"quotaLimits":{{"status":"rejected","resetsAt":1798149600,"rateLimitType":"five_hour"}}}}"#
        );
        let result =
            format!(r#"{{"type":"result","subtype":"success","is_error":true,"result":"{HIT}"}}"#);
        let events = claude(&[&assistant, &result]);
        assert_eq!(errors(&events), [(true, HIT)]);
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Text { .. })));
        assert_eq!(events.last(), Some(&AgentEvent::Finished { ok: false }));
        assert_eq!(
            last_limits(&events),
            [LimitWindow {
                name: "5 hours".into(),
                used_percent: 100.0,
                resets_at: Some(1_798_149_600),
            }]
        );
        // Utan `result` (processen dog) finns felet ändå.
        assert_eq!(errors(&claude(&[&assistant])), [(true, HIT)]);
    }

    #[test]
    fn a_rejected_window_makes_the_error_result_a_quota_error() {
        let rejected = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1798149600,"rateLimitType":"five_hour","unifiedWindows":{"five_hour":{"utilization":0.99,"resetsAt":1798149000},"seven_day":{"utilization":0.97,"resetsAt":1798500000}}}}"#;
        let result = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Request failed"}"#;
        let events = claude(&[rejected, result]);
        assert_eq!(errors(&events), [(true, "Request failed")]);
        let windows = last_limits(&events);
        assert_eq!(
            (windows[0].used_percent, windows[0].resets_at),
            (100.0, Some(1_798_149_600))
        );
        let now = 1_798_140_000;
        assert_eq!(
            sc_core::wakeup::quota_resume_at(windows, now),
            Some((1_798_149_600, 1_798_149_660)),
            "a nearly full week must not delay the five hour reset"
        );
    }

    #[test]
    fn a_passing_429_is_not_quota() {
        for text in [
            "API Error: 529 Overloaded",
            "API Error: Server is temporarily limiting requests (not your usage limit) · Rate limited",
        ] {
            let assistant = format!(
                r#"{{"type":"assistant","message":{{"model":"<synthetic>","content":[{{"type":"text","text":"{text}"}}]}},"error":"rate_limit","apiErrorStatus":429}}"#
            );
            let result = format!(
                r#"{{"type":"result","subtype":"success","is_error":true,"result":"{text}"}}"#
            );
            let allowed = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}}"#;
            let events = claude(&[allowed, &assistant, &result]);
            assert_eq!(errors(&events), [(false, text)]);
        }
    }

    #[test]
    fn claude_cost_is_counted_once_per_turn() {
        let mut p = ClaudeParser::default();
        let mut cost = |total: f64| {
            let line = format!(r#"{{"type":"result","total_cost_usd":{total},"usage":{{}}}}"#);
            p.parse_line(&line)
                .into_iter()
                .find_map(|e| match e {
                    AgentEvent::Usage { cost_usd, .. } => cost_usd,
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(cost(0.5), 0.5);
        assert_eq!(cost(0.75), 0.25);
    }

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

    #[test]
    fn agy_exit_plan_mode_becomes_chat_text_not_a_tool_call() {
        let stream = r#"
{"event":"init","conversation_id":"c1","init":{"model":"gemini-pro-orchestrator-neon"}}
{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"exit_plan_mode","tool_info":{"name":"exit_plan_mode","parameters":{"plan":"1. Check files\n2. Reply clearly"}}}}
{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"exit_plan_mode","tool_info":{"name":"exit_plan_mode","parameters":{"plan":"1. Check files\n2. Reply clearly"},"output":"Plan mode is off."}}}
{"event":"result","result":{"status":"SUCCESS","response":"Fallback response","usage":{"input_tokens":10,"output_tokens":5}}}
"#;
        let events = parse_all(&mut AgyParser::default(), stream);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AgentEvent::Model { model, effort } if model == "gemini-pro-orchestrator-neon" && effort.is_none()))
                .count(),
            1,
            "{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    AgentEvent::ToolCall { .. } | AgentEvent::ToolResult { .. }
                ))
                .count(),
            0,
            "{events:?}"
        );
        let texts: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["1. Check files\n2. Reply clearly"]);
    }

    #[test]
    fn agy_tool_error_message_is_extracted_when_output_is_missing() {
        let stream = r#"{"event":"step_update","step_update":{"step_index":3,"state":"ERROR","step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"ls"},"error":{"type":"TOOL_ERROR","message":"permission check failed"}}}}"#;
        let events = parse_all(&mut AgyParser::default(), stream);
        assert_eq!(
            events[1],
            AgentEvent::ToolResult {
                id: "step-3".into(),
                output: "permission check failed".into(),
                is_error: true,
            }
        );
    }

    #[test]
    fn agy_result_response_fallback_emits_text_when_no_deltas_streamed() {
        let stream = r#"
{"event":"init","conversation_id":"c2","init":{"model":"gemini-4-neon-low"}}
{"event":"result","result":{"status":"SUCCESS","response":"Here is the answer.","usage":{"input_tokens":10,"output_tokens":5}}}
"#;
        let events = parse_all(&mut AgyParser::default(), stream);
        assert!(events.contains(&AgentEvent::Model {
            model: "gemini-4-neon".into(),
            effort: Some("low".into()),
        }));
        assert!(events.contains(&AgentEvent::Text {
            text: "Here is the answer.".into(),
        }));
    }

    #[test]
    fn agy_update_steps_emits_progress_text_and_not_tool_calls() {
        let stream = r#"
{"event":"step_update","step_update":{"step_index":1,"state":"ACTIVE","step_type":"tool","tool_name":"update_steps","tool_info":{"parameters":{"steps":[{"title":"Read files","status":"in_progress"},{"title":"Edit parser","status":"pending"}]}}}}
{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"tool","tool_name":"update_steps","tool_info":{"parameters":{"steps":[{"title":"Read files","status":"in_progress"},{"title":"Edit parser","status":"pending"}]},"output":"ok"}}}
{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"update_steps","tool_info":{"parameters":{"steps":[{"title":"Read files","status":"done"},{"title":"Edit parser","status":"in_progress"}]}}}}
{"event":"step_update","step_update":{"step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"update_steps","tool_info":{"parameters":{"steps":[{"title":"Read files","status":"done"},{"title":"Edit parser","status":"in_progress"}]}}}}
{"event":"step_update","step_update":{"step_index":4,"state":"DONE","step_type":"tool","tool_name":"update_steps","tool_info":{"parameters":{"steps":[{"title":"Read files","status":"done"},{"title":"Edit parser","status":"done"}]}}}}
{"event":"result","result":{"status":"SUCCESS","response":"All done.","usage":{"input_tokens":10,"output_tokens":5}}}
"#;
        let events = parse_all(&mut AgyParser::default(), stream);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    AgentEvent::ToolCall { .. } | AgentEvent::ToolResult { .. }
                ))
                .count(),
            0,
            "{events:?}"
        );
        let texts: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            texts,
            [
                "→ Read files",
                "✓ Read files\n→ Edit parser",
                "✓ Edit parser",
                "All done."
            ]
        );
    }

    #[test]
    fn agy_synthetic_text_flushes_open_streaming_deltas_without_overwriting() {
        let stream = r#"
{"event":"step_update","step_update":{"step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"Checking..."}}
{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"exit_plan_mode","tool_info":{"parameters":{"plan":"Step 1\nStep 2"}}}}
{"event":"result","result":{"status":"SUCCESS","response":"Fallback","usage":{}}}
"#;
        let events = parse_all(&mut AgyParser::default(), stream);
        let texts: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["Checking...", "Step 1\nStep 2"]);
    }

    #[test]
    fn agy_context_uses_last_step_usage_not_cumulative_result() {
        let stream = r#"
{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","duration_seconds":3.4,"usage":{"input_tokens":13740,"output_tokens":106,"cache_read_tokens":0}}}
{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"agent_response","duration_seconds":9.6,"usage":{"input_tokens":2553,"output_tokens":113,"cache_read_tokens":11683}}}
{"event":"result","result":{"status":"SUCCESS","response":"Done","usage":{"input_tokens":16293,"output_tokens":219,"cache_read_tokens":11683}}}
"#;
        let events = parse_all(&mut AgyParser::default(), stream);
        let contexts: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::Context { .. }))
            .cloned()
            .collect();
        assert_eq!(
            contexts,
            vec![
                AgentEvent::Context {
                    used: 13846,
                    window: 0
                },
                AgentEvent::Context {
                    used: 14349,
                    window: 0
                },
            ]
        );
        assert!(events.contains(&AgentEvent::Usage {
            input_tokens: 27976,
            output_tokens: 219,
            cost_usd: None,
        }));

        // Multi-step stream without per-step usage must NOT emit cumulative result.usage as Context.
        let no_step_usage_multi = r#"
{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"Step 1"}}
{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"Step 2"}}
{"event":"result","result":{"status":"SUCCESS","response":"Done","usage":{"input_tokens":50000,"output_tokens":1000,"cache_read_tokens":100000}}}
"#;
        let events = parse_all(&mut AgyParser::default(), no_step_usage_multi);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::Context { .. })),
            "{events:?}"
        );

        // Single-step stream without per-step usage falls back to result.usage.
        let no_step_usage_single = r#"
{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"Hi"}}
{"event":"result","result":{"status":"SUCCESS","response":"Hi","usage":{"input_tokens":1000,"output_tokens":50,"cache_read_tokens":2000}}}
"#;
        let events = parse_all(&mut AgyParser::default(), no_step_usage_single);
        assert!(events.contains(&AgentEvent::Context {
            used: 3050,
            window: 0,
        }));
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
        let events = parse_all(&mut CodexParser::default(), CODEX);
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
            &mut CodexParser::default(),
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

    fn models(events: &[AgentEvent]) -> Vec<(&str, Option<&str>)> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Model { model, effort } => Some((model.as_str(), effort.as_deref())),
                _ => None,
            })
            .collect()
    }

    const SETTINGS: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"sc-settings","response":{"applied":{"model":"claude-haiku-5-5","effort":"medium"}}}}"#;

    #[test]
    fn text_between_tool_calls_is_shown_but_not_reasoning() {
        let texts = |model: &str, thinking: &str| -> Vec<AgentEvent> {
            let line = serde_json::json!({"type":"assistant","message":{"model":model,
                "content":[{"type":"thinking","thinking":thinking,"signature":"x"}]}});
            ClaudeParser::default()
                .parse_line(&line.to_string())
                .into_iter()
                .filter(|e| matches!(e, AgentEvent::Text { .. }))
                .collect()
        };
        let answer = [AgentEvent::Text {
            text: "SQLite needs no server.".into(),
        }];
        let written = "SQLite needs no server.\n\n";
        assert_eq!(texts("claude-opus-5-6", written), answer);
        assert_eq!(texts("claude-sonnet-5-6[1m]", written), answer);
        assert_eq!(texts("claude-opus-5-6", ""), []);
        assert_eq!(texts("claude-sonnet-4-5", written), []);
        assert_eq!(texts("claude-3-5-sonnet", written), []);
    }

    #[test]
    fn claude_reports_the_model_that_answers_not_the_one_in_init() {
        let mut p = ClaudeParser::for_session(uuid::Uuid::nil());
        let lines = [
            r#"{"type":"system","subtype":"init","session_id":"s","model":"claude-haiku-5-5"}"#,
            SETTINGS,
            // A subagent's model is not the chat's.
            r#"{"type":"assistant","parent_tool_use_id":"t1","message":{"model":"claude-opus-5-6","content":[]}}"#,
            r#"{"type":"assistant","parent_tool_use_id":null,"message":{"model":"claude-sonnet-5-6","content":[]}}"#,
            r#"{"type":"assistant","message":{"model":"<synthetic>","content":[]}}"#,
            r#"{"type":"assistant","message":{"model":"claude-sonnet-5-6","content":[]}}"#,
            SETTINGS,
        ];
        let events = parse_all(&mut p, &lines.join("\n"));
        assert_eq!(
            models(&events),
            [
                ("claude-haiku-5-5", Some("medium")),
                ("claude-sonnet-5-6", Some("medium"))
            ]
        );
    }

    #[test]
    fn claude_without_a_stream_reports_init_and_the_requested_effort() {
        let mut p = ClaudeParser::with_effort(Some("low".into()));
        let events = parse_all(
            &mut p,
            r#"{"type":"system","subtype":"init","session_id":"s","model":"claude-haiku-5-5"}
{"type":"assistant","message":{"model":"claude-haiku-5-5","content":[]}}"#,
        );
        assert_eq!(models(&events), [("claude-haiku-5-5", Some("low"))]);
        // Effort can be null, and an old CLI may not answer at all.
        let mut p = ClaudeParser::for_session(uuid::Uuid::nil());
        let events = parse_all(
            &mut p,
            r#"{"type":"control_response","response":{"subtype":"error","request_id":"sc-settings","error":"no"}}
{"type":"control_response","response":{"subtype":"success","request_id":"sc-settings","response":{"applied":{"model":"m","effort":null}}}}"#,
        );
        assert_eq!(models(&events), [("m", None)]);
    }

    #[test]
    fn a_plan_is_summarized_by_its_first_line() {
        let line = serde_json::json!({"type":"control_request","request_id":"p",
            "request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode",
            "input":{"plan":"\n## Add a file\n\nMore","planFilePath":"/p.md"}}});
        let events = ClaudeParser::default().parse_line(&line.to_string());
        let [AgentEvent::ApprovalRequested { request }] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert!(request.is_plan());
        assert_eq!(request.summary, "Add a file");
        assert_eq!(request.shown().summary, "## Add a file\n\nMore");
        assert_eq!(plan_title(""), "Plan");
    }

    #[test]
    fn codex_model_comes_from_the_last_turn_context() {
        let rollout = r#"{"type":"turn_context","payload":{"model":"old","effort":"high"}}
{"type":"turn_context","payload":{"model":"gpt-6.3-astra","effort":"low"}}
{"type":"event_msg","payload":{"type":"other","text":"\"turn_context\""}}"#;
        assert_eq!(
            codex_turn_context(rollout),
            Some(("gpt-6.3-astra".into(), Some("low".into())))
        );
        assert_eq!(
            codex_turn_context(r#"{"type":"turn_context","payload":{"model":"m"}}"#),
            Some(("m".into(), None))
        );
        assert_eq!(codex_turn_context("{}"), None);
    }

    #[test]
    fn agy_model_comes_from_the_log_unless_picked() {
        const LINE: &str = "I1223 main.go:1] Propagating selected model override to backend: \
                            label=\"Gemini Neon (High)\"";
        assert_eq!(
            agy_log_model(&format!("noise\n{LINE}\n")),
            Some(("Gemini Neon".into(), Some("high".into())))
        );
        assert_eq!(agy_log_model("Propagating something else"), None);
        assert_eq!(
            split_agy_label("Claude Sonnet (Thinking)"),
            ("Claude Sonnet (Thinking)".into(), None)
        );

        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("agy.log");
        let init = r#"{"event":"init","conversation_id":"c"}"#;
        let step = r#"{"event":"step_update","step_update":{"step_index":1,"step_type":"x"}}"#;
        let result = r#"{"event":"result","result":{"status":"SUCCESS"}}"#;
        let run = |model: Option<&str>, effort: Option<&str>, line: &str| {
            std::fs::write(&log, line).unwrap();
            let mut p = AgyParser::new(
                model.map(Into::into),
                effort.map(Into::into),
                Some(log.clone()),
            );
            let events = parse_all(&mut p, &[init, step, result].join("\n"));
            drop(p);
            assert!(!log.exists());
            events
        };
        let events = run(None, None, LINE);
        assert_eq!(models(&events), [("Gemini Neon", Some("high"))]);
        assert_eq!(
            models(&run(Some("m"), None, LINE)),
            [("m", None), ("m", Some("high"))]
        );
        assert_eq!(
            models(&run(Some("m"), Some("low"), LINE)),
            [("m", Some("low"))]
        );
        assert_eq!(models(&run(None, Some("low"), "changed format")), []);
        assert_eq!(models(&run(None, None, "")), []);
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    #[test]
    fn claude_reports_context_and_limits() {
        let mut p = ClaudeParser::default();
        let lines = [
            r#"{"type":"system","subtype":"init","session_id":"s","model":"claude-haiku-5-5"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"ok"}],"usage":{"input_tokens":2,"cache_creation_input_tokens":100,"cache_read_input_tokens":900,"output_tokens":4}},"parent_tool_use_id":null}"#,
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","unifiedWindows":{"seven_day":{"utilization":0.32,"resetsAt":1798059600},"five_hour":{"utilization":0.31,"resetsAt":1797744600}}}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"usage":{},"modelUsage":{"claude-haiku-5-5":{"contextWindow":1000000}}}"#,
        ];
        let events: Vec<_> = lines.iter().flat_map(|l| p.parse_line(l)).collect();
        assert!(events.contains(&AgentEvent::Context {
            used: 1006,
            window: 0
        }));
        assert!(events.contains(&AgentEvent::Context {
            used: 1006,
            window: 1_000_000
        }));
        let limits = events
            .iter()
            .find_map(|e| match e {
                AgentEvent::Limits { windows } => Some(windows.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(limits[0].name, "5 hours");
        assert!((limits[0].used_percent - 31.0).abs() < 0.01);
        assert_eq!(limits[1].name, "Week");
    }

    #[test]
    fn agy_usage_becomes_windows() {
        let text = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0,"reset_time":"2026-12-20T08:00:06Z"},{"window":"5h","disabled":true,"remaining_fraction":0.99}]},{"name":"Claude and GPT models","buckets":[{"window":"weekly","remaining_fraction":0.43},{"window":"5h","remaining_fraction":1}]}]}}}"#;
        let w = agy_usage(text);
        assert_eq!(w.len(), 3);
        assert_eq!(w[0].name, "Gemini · Week");
        assert_eq!(w[0].used_percent, 100.0);
        assert_eq!(w[0].resets_at, Some(1_797_753_606));
        assert_eq!(w[1].name, "Claude and GPT · Week");
        assert_eq!(w[2].name, "Claude and GPT · 5 hours");
        assert_eq!(unix_from_rfc3339("1970-01-01T00:00:00Z"), Some(0));
    }

    #[test]
    fn codex_session_file_gives_context_and_limits() {
        let text = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":111230},"model_context_window":258400},"rate_limits":{"primary":{"used_percent":57.0,"window_minutes":300,"resets_at":1797664718},"secondary":{"used_percent":28.0,"window_minutes":10080,"resets_at":1798157557}}}}"#;
        let events = codex_token_count(text);
        assert_eq!(
            events[0],
            AgentEvent::Context {
                used: 111230,
                window: 258400
            }
        );
        match &events[1] {
            AgentEvent::Limits { windows } => {
                assert_eq!(windows[0].name, "5 hours");
                assert_eq!(windows[1].name, "Week");
                assert_eq!(windows[1].used_percent, 28.0);
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn rfc3339_handles_offsets_and_fractional_seconds() {
        let base = unix_from_rfc3339("2026-12-22T04:40:00Z").unwrap();
        assert_eq!(unix_from_rfc3339("2026-12-22T04:40:00+00:00"), Some(base));
        assert_eq!(unix_from_rfc3339("2026-12-22T05:40:00+01:00"), Some(base));
        assert_eq!(unix_from_rfc3339("2026-12-21T23:10:00-05:30"), Some(base));
        assert_eq!(unix_from_rfc3339("2026-12-22T04:40:00.824Z"), Some(base));
        assert_eq!(
            unix_from_rfc3339("2026-12-22T05:40:00.123456+01:00"),
            Some(base)
        );
        assert_eq!(unix_from_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_from_rfc3339("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(unix_from_rfc3339("not-a-timestamp"), None);
        assert_eq!(unix_from_rfc3339("2026-12-22T04:40:00.abcZ"), None);
    }

    #[test]
    fn claude_usage_report_parses_limits_scopes_and_order() {
        let stream = r#"{"type":"system","subtype":"init","session_id":"s1"}
{"type":"assistant","message":{"content":[{"type":"text","text":"usage"}]},"usage_report":{"session":{},"rate_limits":{"limits":[{"kind":"weekly_opus","group":"weekly","percent":12,"resets_at":"2026-12-23T21:00:00+00:00","scope":null},{"kind":"weekly_all","group":"weekly","percent":67,"resets_at":"2026-12-23T21:00:00+00:00","scope":null},{"kind":"weekly_model","group":"weekly","percent":9,"resets_at":null,"scope":{"display_name":"Sonnet"}},{"kind":"weekly_custom","group":"weekly","percent":5,"resets_at":null,"scope":"Haiku"},{"kind":"session","group":"session","percent":43,"resets_at":"2026-12-22T04:40:00+00:00","scope":null}]}}}
{"type":"result","subtype":"success","is_error":false}"#;
        let w = claude_usage_report(stream).unwrap();
        assert_eq!(w.len(), 5);
        assert_eq!(w[0].name, "5 hours");
        assert_eq!(w[0].used_percent, 43.0);
        assert_eq!(
            w[0].resets_at,
            unix_from_rfc3339("2026-12-22T04:40:00+00:00")
        );
        assert_eq!(w[1].name, "Week");
        assert_eq!(w[1].used_percent, 67.0);
        assert_eq!(w[2].name, "Week (Opus)");
        assert_eq!(w[3].name, "Week (Sonnet)");
        assert_eq!(w[4].name, "Week (Haiku)");

        let old_stream = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"}]}}
{"type":"result","subtype":"success","is_error":false}"#;
        assert_eq!(claude_usage_report(old_stream), None);
    }

    #[test]
    fn provider_apis_become_windows() {
        let w = claude_api(
            r#"{"five_hour":{"utilization":16.0},"tangelo":null,"limits":[{"kind":"session","group":"session","percent":16,"resets_at":"2026-12-26T06:30:00+00:00","scope":null},{"kind":"weekly_all","group":"weekly","percent":63,"resets_at":null,"scope":null}]}"#,
        );
        assert_eq!(w.len(), 2);
        assert_eq!((w[0].name.as_str(), w[0].used_percent), ("5 hours", 16.0));
        assert!(w[0].resets_at.is_some());
        assert_eq!((w[1].name.as_str(), w[1].resets_at), ("Week", None));

        let w = codex_api(
            r#"{"rate_limit":{"primary_window":{"used_percent":0,"limit_window_seconds":18000,"reset_at":1798254344},"secondary_window":{"used_percent":100,"limit_window_seconds":604800,"reset_at":1798331801}}}"#,
        );
        assert_eq!(w[0].name, "5 hours");
        assert_eq!((w[1].name.as_str(), w[1].used_percent), ("Week", 100.0));
        assert_eq!(w[1].resets_at, Some(1_798_331_801));

        for parse in [claude_api, codex_api] {
            assert!(parse("<html>").is_empty());
            assert!(parse(r#"{"error":{}}"#).is_empty());
        }
    }

    #[test]
    fn codex_app_server_parses_reply_nulls_and_errors() {
        let ok_stream = r#"{"id":1,"result":{"userAgent":"simplecoding"}}
{"method":"configWarning","params":{}}
{"id":2,"result":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":0,"windowDurationMins":300,"resetsAt":1797925874},"secondary":{"usedPercent":100,"windowDurationMins":10080,"resetsAt":1798331801}}}}
"#;
        let w = codex_app_server_limits(ok_stream).unwrap();
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].name, "5 hours");
        assert_eq!(w[0].used_percent, 0.0);
        assert_eq!(w[0].resets_at, Some(1_797_925_874));
        assert_eq!(w[1].name, "Week");
        assert_eq!(w[1].used_percent, 100.0);
        assert_eq!(w[1].resets_at, Some(1_798_331_801));

        let partial = r#"{"id":2,"result":{"rateLimits":{"primary":null,"secondary":{"usedPercent":45,"windowDurationMins":10080,"resetsAt":1798331801}}}}"#;
        let w = codex_app_server_limits(partial).unwrap();
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].name, "Week");

        let both_null = r#"{"id":2,"result":{"rateLimits":{"primary":null,"secondary":null}}}"#;
        assert!(codex_app_server_limits(both_null).is_err());

        let err = r#"{"id":2,"error":{"code":-32000,"message":"Not signed in"}}"#;
        assert_eq!(codex_app_server_limits(err).unwrap_err(), "Not signed in");
    }

    #[test]
    fn codex_session_fallback_skips_nulls_and_expires_passed_windows() {
        let text = concat!(
            r#"{"timestamp":"2026-12-21T21:15:15.824Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":57.0,"window_minutes":300,"resets_at":1000},"secondary":{"used_percent":28.0,"window_minutes":10080,"resets_at":5000}}}}"#,
            "\n",
            r#"{"timestamp":"2026-12-22T02:56:10.333Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":null,"secondary":null}}}"#,
            "\n"
        );
        let (windows, at) = codex_session_limits(text, 2000).unwrap();
        assert_eq!(at, unix_from_rfc3339("2026-12-21T21:15:15.824Z"));
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].name, "5 hours");
        assert_eq!(windows[0].used_percent, 0.0);
        assert_eq!(windows[0].resets_at, None);
        assert_eq!(windows[1].name, "Week");
        assert_eq!(windows[1].used_percent, 28.0);
        assert_eq!(windows[1].resets_at, Some(5000));
    }
}

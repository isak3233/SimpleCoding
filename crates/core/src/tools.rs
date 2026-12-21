//! Shared view-layer grouping and summary labels for consecutive tool calls.

use std::ops::Range;

/// Minimal view of a chat item needed for grouping consecutive tool calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    pub is_tool: bool,
    pub name: &'a str,
    pub body: &'a str,
    pub open: bool,
    pub failed: bool,
}

/// A grouped display row derived from a flat chat transcript without changing storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Single(usize),
    ToolRun(ToolRun),
}

/// A collapsed/expandable run of one or more consecutive tool calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRun {
    /// Range of indices in the underlying flat transcript.
    pub range: Range<usize>,
    /// True while the agent is actively executing an open tool call at the end of the chat.
    pub running: bool,
    /// Number of tool calls in this run.
    pub count: usize,
    /// Number of failed tool calls in this run.
    pub failed: usize,
    /// Step count label, e.g. `"1 step"` or `"12 steps"`.
    pub step_label: String,
    /// Main label: current open call while running (`"Bash · cargo test"`), or finished
    /// summary (`"12 steps · Bash 8, Read 3, Edit 1"` / `"1 step · Read · src/chat.rs"`).
    pub summary: String,
    /// Error badge text when `failed > 0`, e.g. `"1 failed"`, otherwise empty.
    pub failed_label: String,
}

/// Strips status suffixes (` (failed)`, ` · Failed`, ` · Done`) from a stored tool title
/// and returns `(clean_name, failed)`.
pub fn parse_name(raw: &str) -> (&str, bool) {
    let trimmed = raw.trim();
    if let Some(name) = trimmed.strip_suffix(" (failed)") {
        return (non_empty(name), true);
    }
    if let Some(name) = trimmed.strip_suffix(" · Failed") {
        return (non_empty(name), true);
    }
    if let Some(name) = trimmed.strip_suffix(" · Done") {
        return (non_empty(name), false);
    }
    if trimmed == "Failed" {
        return ("Failed", true);
    }
    (non_empty(trimmed), false)
}

fn non_empty(name: &str) -> &str {
    let t = name.trim();
    if t.is_empty() { "Tool" } else { t }
}

/// Extracts a concise single-line summary from a tool call body (skipping markdown code
/// fences like ```` ```sh ```` used by desktop's `describe_tool_input`).
pub fn one_line_summary(body: &str) -> String {
    let line = body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("```"))
        .unwrap_or_default();
    truncate_chars(line, 100)
}

fn truncate_chars(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let short: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{short}…")
    } else {
        short
    }
}

/// `"1 step"` or `"{n} steps"`.
pub fn step_label(count: usize) -> String {
    if count == 1 {
        "1 step".into()
    } else {
        format!("{count} steps")
    }
}

/// Groups consecutive tool calls between non-tool messages into `Row::ToolRun` entries.
/// `chat_running` indicates whether the chat currently has an active agent turn.
pub fn group(items: &[Entry<'_>], chat_running: bool) -> Vec<Row> {
    let mut rows = Vec::with_capacity(items.len());
    let mut i = 0;
    while i < items.len() {
        if !items[i].is_tool {
            rows.push(Row::Single(i));
            i += 1;
            continue;
        }
        let start = i;
        while i < items.len() && items[i].is_tool {
            i += 1;
        }
        let is_latest = i == items.len();
        rows.push(Row::ToolRun(summarize_run(
            start..i,
            &items[start..i],
            chat_running && is_latest,
        )));
    }
    rows
}

fn summarize_run(range: Range<usize>, slice: &[Entry<'_>], active_tail: bool) -> ToolRun {
    let count = slice.len();
    let steps = step_label(count);
    let mut failed = 0usize;
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for entry in slice {
        let (name, suffix_failed) = parse_name(entry.name);
        if entry.failed || suffix_failed {
            failed += 1;
        }
        if let Some((_, c)) = counts.iter_mut().find(|(n, _)| *n == name) {
            *c += 1;
        } else {
            counts.push((name, 1));
        }
    }
    let failed_label = if failed > 0 {
        format!("{failed} failed")
    } else {
        String::new()
    };

    if active_tail && let Some(current) = slice.iter().rev().find(|e| e.open) {
        let (name, _) = parse_name(current.name);
        let detail = one_line_summary(current.body);
        let summary = if detail.is_empty() {
            name.to_string()
        } else {
            format!("{name} · {detail}")
        };
        return ToolRun {
            range,
            running: true,
            count,
            failed,
            step_label: steps,
            summary,
            failed_label,
        };
    }

    let summary = if count == 1 {
        let (name, _) = parse_name(slice[0].name);
        let detail = one_line_summary(slice[0].body);
        if detail.is_empty() {
            format!("{steps} · {name}")
        } else {
            format!("{steps} · {name} · {detail}")
        }
    } else {
        // Stable sort by count descending (ties keep first-seen order).
        counts.sort_by_key(|a| std::cmp::Reverse(a.1));
        let breakdown: Vec<String> = counts.iter().map(|(n, c)| format!("{n} {c}")).collect();
        format!("{steps} · {}", breakdown.join(", "))
    };

    ToolRun {
        range,
        running: false,
        count,
        failed,
        step_label: steps,
        summary,
        failed_label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text() -> Entry<'static> {
        Entry {
            is_tool: false,
            name: "",
            body: "hello",
            open: false,
            failed: false,
        }
    }

    fn tool(name: &'static str, body: &'static str, open: bool, failed: bool) -> Entry<'static> {
        Entry {
            is_tool: true,
            name,
            body,
            open,
            failed,
        }
    }

    #[test]
    fn running_tail_shows_latest_open_call_and_step_count() {
        let items = vec![
            text(),
            tool("Read", "src/main.rs", false, false),
            tool("Bash", "```sh\ncargo test\n```", true, false),
        ];
        let rows = group(&items, true);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], Row::Single(0));
        let Row::ToolRun(run) = &rows[1] else {
            panic!("expected tool run");
        };
        assert_eq!(run.range, 1..3);
        assert!(run.running);
        assert_eq!(run.count, 2);
        assert_eq!(run.step_label, "2 steps");
        assert_eq!(run.summary, "Bash · cargo test");
        assert_eq!(run.failed, 0);
        assert_eq!(run.failed_label, "");
    }

    #[test]
    fn finished_run_summarizes_counts_and_marks_failures() {
        let mut items = Vec::new();
        for _ in 0..8 {
            items.push(tool("Bash", "```sh\nls\n```", false, false));
        }
        items[3] = tool("Bash (failed)", "```sh\nfalse\n```", false, false);
        for _ in 0..3 {
            items.push(tool("Read · Done", "a.rs", false, false));
        }
        items.push(tool(
            "Edit",
            "src/lib.rs\n```diff\n-a\n+b\n```",
            false,
            false,
        ));
        let rows = group(&items, false);
        assert_eq!(rows.len(), 1);
        let Row::ToolRun(run) = &rows[0] else {
            panic!();
        };
        assert!(!run.running);
        assert_eq!(run.count, 12);
        assert_eq!(run.step_label, "12 steps");
        assert_eq!(run.summary, "12 steps · Bash 8, Read 3, Edit 1");
        assert_eq!(run.failed, 1);
        assert_eq!(run.failed_label, "1 failed");
    }

    #[test]
    fn single_tool_call_uses_singular_step() {
        let running = group(&[tool("Bash", "cargo test", true, false)], true);
        let Row::ToolRun(r) = &running[0] else {
            panic!();
        };
        assert!(r.running);
        assert_eq!(r.step_label, "1 step");
        assert_eq!(r.summary, "Bash · cargo test");

        let finished = group(&[tool("Read", "src/chat.rs", false, false)], false);
        let Row::ToolRun(f) = &finished[0] else {
            panic!();
        };
        assert!(!f.running);
        assert_eq!(f.step_label, "1 step");
        assert_eq!(f.summary, "1 step · Read · src/chat.rs");
        assert_eq!(f.failed_label, "");

        let failed = group(&[tool("Bash · Failed", "cargo test", false, true)], false);
        let Row::ToolRun(e) = &failed[0] else {
            panic!();
        };
        assert_eq!(e.step_label, "1 step");
        assert_eq!(e.summary, "1 step · Bash · cargo test");
        assert_eq!(e.failed, 1);
        assert_eq!(e.failed_label, "1 failed");
    }

    #[test]
    fn text_messages_split_tool_runs_and_only_latest_can_be_running() {
        let items = vec![
            text(),
            tool("Read", "a.rs", true, false), // stale open before a text message
            tool("Edit", "a.rs", false, false),
            text(),
            tool("Bash", "cargo check", true, false),
        ];
        let rows = group(&items, true);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0], Row::Single(0));
        let Row::ToolRun(first) = &rows[1] else {
            panic!();
        };
        assert_eq!(first.range, 1..3);
        assert!(!first.running, "earlier run must not show as running");
        assert_eq!(first.summary, "2 steps · Read 1, Edit 1");

        assert_eq!(rows[2], Row::Single(3));
        let Row::ToolRun(second) = &rows[3] else {
            panic!();
        };
        assert_eq!(second.range, 4..5);
        assert!(second.running);
        assert_eq!(second.summary, "Bash · cargo check");
    }

    #[test]
    fn parses_names_and_one_line_summaries() {
        assert_eq!(parse_name("Bash (failed)"), ("Bash", true));
        assert_eq!(parse_name("Read · Failed"), ("Read", true));
        assert_eq!(parse_name("Read · Done"), ("Read", false));
        assert_eq!(parse_name("Edit"), ("Edit", false));
        assert_eq!(parse_name(""), ("Tool", false));

        assert_eq!(one_line_summary("```sh\ncargo test\n```"), "cargo test");
        assert_eq!(
            one_line_summary("src/chat.rs\n```diff\n-a\n+b\n```"),
            "src/chat.rs"
        );
        assert_eq!(one_line_summary("first\nsecond"), "first");
        let long = "x".repeat(120);
        let short = one_line_summary(&long);
        assert_eq!(short.chars().count(), 101);
        assert!(short.ends_with('…'));
    }

    #[test]
    fn running_run_still_reports_earlier_failures() {
        let items = vec![
            tool("Bash (failed)", "cargo test", false, true),
            tool("Edit", "src/lib.rs", false, false),
            tool("Bash", "cargo test", true, false),
        ];
        let rows = group(&items, true);
        let Row::ToolRun(run) = &rows[0] else {
            panic!();
        };
        assert!(run.running);
        assert_eq!(run.step_label, "3 steps");
        assert_eq!(run.summary, "Bash · cargo test");
        assert_eq!(run.failed, 1);
        assert_eq!(run.failed_label, "1 failed");
    }
}

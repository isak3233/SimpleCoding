//! GitHub Actions: körningar, jobb och steg så som vyn visar dem.

use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: u64,
    pub workflow: String,
    pub title: String,
    pub branch: String,
    pub event: String,
    pub status: String,
    pub conclusion: String,
    pub created_at: String,
    pub started_at: String,
    pub updated_at: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub name: String,
    pub status: String,
    pub conclusion: String,
    pub started_at: String,
    pub completed_at: String,
    pub url: String,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub number: u32,
    pub name: String,
    pub status: String,
    pub conclusion: String,
}

/// Varför körningarna inte kan visas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Problem {
    NotInstalled,
    NotSignedIn,
    NoRemote,
    NoWorkflows,
    Offline,
    Other { message: String },
}

impl Problem {
    pub fn message(&self, on_vm: bool) -> String {
        let place = if on_vm { " on the VM" } else { "" };
        match self {
            Problem::NotInstalled => format!(
                "GitHub's command line tool (gh) is not installed{place}. \
                 Install it from https://cli.github.com, then press Refresh."
            ),
            Problem::NotSignedIn => format!(
                "gh is not signed in{place}. Run \"gh auth login\" in a terminal{place}, \
                 then press Refresh."
            ),
            Problem::NoRemote => {
                "This folder has no GitHub remote, so there are no workflow runs to show.".into()
            }
            Problem::NoWorkflows => "This repository has no GitHub Actions workflows.".into(),
            Problem::Offline => format!(
                "Could not reach GitHub{place}. Check the network connection, then press Refresh."
            ),
            Problem::Other { message } => message.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum Request {
    List,
    Jobs {
        run_id: u64,
    },
    /// Loggen för de misslyckade stegen i ett jobb.
    Log {
        run_id: u64,
        job_id: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum Reply {
    List {
        runs: Vec<Run>,
    },
    Jobs {
        run_id: u64,
        jobs: Vec<Job>,
    },
    Log {
        run_id: u64,
        job_id: u64,
        text: String,
        truncated: bool,
    },
    Failed {
        request: Request,
        problem: Problem,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Running,
    Waiting,
    Failed,
    Success,
    Cancelled,
    Skipped,
}

impl State {
    pub fn id(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Waiting => "waiting",
            State::Failed => "failed",
            State::Success => "success",
            State::Cancelled => "cancelled",
            State::Skipped => "skipped",
        }
    }

    /// Kan ändras utan att användaren gör något.
    pub fn is_active(self) -> bool {
        matches!(self, State::Running | State::Waiting)
    }
}

pub fn state(status: &str, conclusion: &str) -> State {
    match (status, conclusion) {
        ("in_progress", _) => State::Running,
        ("completed", "success" | "neutral") => State::Success,
        ("completed", "skipped") => State::Skipped,
        ("completed", "cancelled" | "stale") => State::Cancelled,
        ("completed", "failure" | "timed_out" | "startup_failure" | "action_required") => {
            State::Failed
        }
        ("completed", _) => State::Cancelled,
        _ => State::Waiting,
    }
}

/// Statusen i ord.
pub fn state_word(status: &str, conclusion: &str) -> &'static str {
    match (state(status, conclusion), conclusion) {
        (State::Failed, "timed_out") => "Timed out",
        (State::Failed, "action_required") => "Needs action",
        (State::Failed, "startup_failure") => "Did not start",
        (State::Failed, _) => "Failed",
        (State::Running, _) => "Running",
        (State::Waiting, _) => "Queued",
        (State::Success, _) => "Passed",
        (State::Cancelled, _) => "Cancelled",
        (State::Skipped, _) => "Skipped",
    }
}

/// Pågående och köade först, sedan nyast först.
pub fn sort_runs(runs: &mut [Run]) {
    runs.sort_by(|a, b| {
        let group = |r: &Run| match state(&r.status, &r.conclusion) {
            State::Running => 0,
            State::Waiting => 1,
            _ => 2,
        };
        group(a)
            .cmp(&group(b))
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| b.id.cmp(&a.id))
    });
}

/// Bara GitHubs egna adresser till en körning öppnas i webbläsaren; svaret kan komma
/// från en VM.
pub fn is_run_url(url: &str) -> bool {
    let Some((host, path)) = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    let enterprise = host.strip_suffix(".ghe.com").is_some_and(|name| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    });
    (host == "github.com" || enterprise)
        && path.contains("/actions/runs/")
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\\'))
}

/// Unix-sekunder. gh skriver år 1 för något som inte har hänt än.
fn seconds(time: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(time)
        .ok()
        .filter(|t| t.year() > 2000)
        .map(|t| t.timestamp())
}

fn span(secs: i64) -> String {
    match secs.max(0) {
        s @ 0..60 => format!("{s}s"),
        s @ 60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        s => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// Hur länge något har pågått; `end` saknas medan det pågår.
pub fn duration(start: &str, end: Option<&str>, now: i64) -> String {
    let Some(start) = seconds(start) else {
        return String::new();
    };
    match end {
        Some(end) => seconds(end).map(|end| span(end - start)),
        None => Some(span(now - start)),
    }
    .unwrap_or_default()
}

pub fn age(time: &str, now: i64) -> String {
    let Some(at) = seconds(time) else {
        return String::new();
    };
    match (now - at).max(0) {
        0..60 => "just now".into(),
        s @ 60..3600 => format!("{} min ago", s / 60),
        s @ 3600..86_400 => format!("{} h ago", s / 3600),
        86_400..172_800 => "yesterday".into(),
        s @ 172_800..2_592_000 => format!("{} days ago", s / 86_400),
        _ => DateTime::<Utc>::from_timestamp_secs(at)
            .map(|d| d.format("%-d %b %Y").to_string())
            .unwrap_or_default(),
    }
}

/// Tar bort terminalens färgkoder och andra styrtecken.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                if chars.next_if_eq(&'[').is_some() {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
            }
            '\t' => out.push_str("    "),
            '\u{feff}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// `gh run view --log-failed` skriver "jobb, tabb, steg, tabb, tid text" på varje rad.
/// Behåller texten och sätter stegets namn som rubrik.
pub fn clean_log(raw: &str) -> String {
    let mut out = String::new();
    let mut step = "";
    for line in raw.lines() {
        let mut parts = line.splitn(3, '\t');
        let text = match (parts.next(), parts.next(), parts.next()) {
            (Some(_), Some(name), Some(rest)) => {
                if name != step {
                    step = name;
                    if name != "UNKNOWN STEP" {
                        out.push_str(&format!("── {} ──\n", plain(name)));
                    }
                }
                let rest = rest.trim_start_matches('\u{feff}');
                match rest.split_once(' ') {
                    Some((time, text)) if seconds(time).is_some() => text,
                    _ if seconds(rest).is_some() => "",
                    _ => rest,
                }
            }
            _ => line,
        };
        out.push_str(&plain(text));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: u64, status: &str, created: &str) -> Run {
        Run {
            id,
            status: status.into(),
            conclusion: if status == "completed" {
                "success".into()
            } else {
                String::new()
            },
            created_at: created.into(),
            ..Default::default()
        }
    }

    #[test]
    fn active_runs_come_first_then_the_newest() {
        let mut runs = [
            run(1, "completed", "2026-01-03T00:00:00Z"),
            run(2, "queued", "2026-01-01T00:00:00Z"),
            run(3, "completed", "2026-01-04T00:00:00Z"),
            run(4, "in_progress", "2026-01-02T00:00:00Z"),
        ];
        sort_runs(&mut runs);
        assert_eq!(runs.map(|r| r.id), [4, 2, 3, 1]);
    }

    #[test]
    fn only_github_run_addresses_are_opened() {
        for url in [
            "https://github.com/o/r/actions/runs/1",
            "https://github.com/o/r/actions/runs/1/job/2",
            "https://acme.ghe.com/o/r/actions/runs/1",
        ] {
            assert!(is_run_url(url), "{url}");
        }
        for url in [
            "",
            "http://github.com/o/r/actions/runs/1",
            "file:///c:/x.exe",
            "https://github.com",
            "https://github.com/o/r",
            "https://github.com.evil.example/o/r/actions/runs/1",
            "https://github.com@evil.example/o/r/actions/runs/1",
            "https://evil.example/github.com/o/r/actions/runs/1",
            "https://.ghe.com/o/r/actions/runs/1",
            "https://github.com/o/r/actions/runs/1 --flag",
        ] {
            assert!(!is_run_url(url), "{url}");
        }
    }

    #[test]
    fn states_and_words() {
        for (status, conclusion, expected, word) in [
            ("in_progress", "", State::Running, "Running"),
            ("queued", "", State::Waiting, "Queued"),
            ("waiting", "", State::Waiting, "Queued"),
            ("completed", "success", State::Success, "Passed"),
            ("completed", "failure", State::Failed, "Failed"),
            ("completed", "timed_out", State::Failed, "Timed out"),
            ("completed", "cancelled", State::Cancelled, "Cancelled"),
            ("completed", "skipped", State::Skipped, "Skipped"),
        ] {
            assert_eq!(state(status, conclusion), expected, "{status} {conclusion}");
            assert_eq!(state_word(status, conclusion), word);
        }
        assert!(State::Waiting.is_active() && !State::Failed.is_active());
    }

    #[test]
    fn durations_and_ages() {
        let start = "2026-01-02T10:00:00Z";
        let now = seconds(start).unwrap() + 7200;
        assert_eq!(duration(start, Some("2026-01-02T10:00:45Z"), now), "45s");
        assert_eq!(duration(start, Some("2026-01-02T10:03:05Z"), now), "3m 05s");
        assert_eq!(duration(start, None, now), "2h 00m");
        assert_eq!(duration("0001-01-01T00:00:00Z", None, now), "");
        assert_eq!(duration(start, Some("0001-01-01T00:00:00Z"), now), "");
        assert_eq!(age(start, now), "2 h ago");
        assert_eq!(age(start, now + 86_400), "yesterday");
        assert_eq!(age(start, now + 90 * 86_400), "2 Jan 2026");
        assert_eq!(age("", now), "");
    }

    #[test]
    fn the_log_loses_job_names_times_and_colours() {
        let raw = "build\tRun tests\t\u{feff}2026-01-02T10:00:00.1234567Z \u{1b}[36;1mcargo test\u{1b}[0m\n\
                   build\tRun tests\t2026-01-02T10:00:01Z error: it failed\n\
                   build\tPack\t2026-01-02T10:00:02Z\n\
                   a line without columns\n";
        assert_eq!(
            clean_log(raw),
            "── Run tests ──\ncargo test\nerror: it failed\n── Pack ──\n\na line without columns\n"
        );
    }

    #[test]
    fn requests_and_replies_survive_the_wire() {
        let reply = Reply::Failed {
            request: Request::Log {
                run_id: 5,
                job_id: 7,
            },
            problem: Problem::Offline,
        };
        let text = serde_json::to_string(&reply).unwrap();
        assert_eq!(serde_json::from_str::<Reply>(&text).unwrap(), reply);
        assert!(Problem::NotInstalled.message(true).contains("on the VM"));
        // En äldre daemon känns igen på att den inte kan det här namnet.
        let ask = crate::protocol::ClientMsg::GitHubActions {
            workdir: "/repo".into(),
            request: Request::List,
        };
        let text = serde_json::to_string(&ask).unwrap();
        assert!(text.contains(r#""type":"github_actions""#), "{text}");
    }
}

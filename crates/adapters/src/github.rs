//! Läser GitHub Actions med `gh`. Argumenten ges som lista, aldrig genom ett skal.

use crate::discover::Program;
use sc_core::actions::{Job, Problem, Reply, Request, Run, Step};
use serde_json::Value;
use std::io::Read;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const LIST_TIMEOUT: Duration = Duration::from_secs(30);
const LOG_TIMEOUT: Duration = Duration::from_secs(60);
const RUN_LIMIT: &str = "30";
const MAX_JSON: usize = 8_000_000;
/// Slutet av loggen är det som visar felet.
const MAX_LOG_BYTES: usize = 60_000;
const MAX_LOG_LINES: usize = 400;

pub fn handle(workdir: &Path, request: Request) -> Reply {
    let result = match crate::discover::find("gh") {
        None => Err(Problem::NotInstalled),
        Some(gh) => match request {
            Request::List => list(&gh, workdir),
            Request::Jobs { run_id } => jobs(&gh, workdir, run_id),
            Request::Log { run_id, job_id } => log(&gh, workdir, run_id, job_id),
        },
    };
    result.unwrap_or_else(|problem| Reply::Failed { request, problem })
}

fn list(gh: &Program, workdir: &Path) -> Result<Reply, Problem> {
    let out = json(
        gh,
        workdir,
        &[
            "run",
            "list",
            "--limit",
            RUN_LIMIT,
            "--json",
            "databaseId,workflowName,displayTitle,headBranch,event,status,conclusion,\
             createdAt,startedAt,updatedAt,url",
        ],
    )?;
    let mut runs = parse_runs(&out);
    // Tomt kan betyda att det inte finns några arbetsflöden alls. Kan frågan inte ställas
    // (en äldre gh) visas bara att det inte finns några körningar.
    if runs.is_empty()
        && let Ok(workflows) = json(gh, workdir, &["workflow", "list", "--json", "name"])
        && workflows.as_array().is_some_and(Vec::is_empty)
    {
        return Err(Problem::NoWorkflows);
    }
    sc_core::actions::sort_runs(&mut runs);
    Ok(Reply::List { runs })
}

fn jobs(gh: &Program, workdir: &Path, run_id: u64) -> Result<Reply, Problem> {
    let id = run_id.to_string();
    let out = json(gh, workdir, &["run", "view", &id, "--json", "jobs"])?;
    Ok(Reply::Jobs {
        run_id,
        jobs: parse_jobs(&out),
    })
}

fn log(gh: &Program, workdir: &Path, run_id: u64, job_id: u64) -> Result<Reply, Problem> {
    let job = job_id.to_string();
    // Rubriker och tider tas bort efteråt, så mer än det som visas sparas.
    let (raw, cut) = run_gh(
        gh,
        workdir,
        &["run", "view", "--job", &job, "--log-failed"],
        LOG_TIMEOUT,
        4 * MAX_LOG_BYTES,
    )?;
    let (text, more) = tail(&sc_core::actions::clean_log(&raw));
    Ok(Reply::Log {
        run_id,
        job_id,
        text,
        truncated: cut || more,
    })
}

fn tail(text: &str) -> (String, bool) {
    let lines: Vec<&str> = text.lines().collect();
    let mut bytes = 0;
    let mut first = lines.len();
    while first > 0 && lines.len() - first < MAX_LOG_LINES {
        bytes += lines[first - 1].len() + 1;
        if bytes > MAX_LOG_BYTES {
            break;
        }
        first -= 1;
    }
    let mut out = lines[first..].join("\n");
    // En enda jättelång rad: visa slutet av den.
    if out.is_empty()
        && let Some(last) = lines.last()
    {
        let mut start = last.len().saturating_sub(MAX_LOG_BYTES);
        while !last.is_char_boundary(start) {
            start += 1;
        }
        out = last[start..].to_string();
    }
    (out, first > 0)
}

fn json(gh: &Program, workdir: &Path, args: &[&str]) -> Result<Value, Problem> {
    let (out, cut) = run_gh(gh, workdir, args, LIST_TIMEOUT, MAX_JSON)?;
    serde_json::from_str(&out)
        .ok()
        .filter(|_| !cut)
        .ok_or_else(|| Problem::Other {
            message: "gh gave an answer SimpleCoding could not read. Try updating gh.".into(),
        })
}

/// Läser allt men behåller bara de sista `keep` byten, så att gh aldrig blockeras.
fn last_bytes(mut source: impl Read, keep: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut cut = false;
    let mut chunk = [0u8; 16 * 1024];
    loop {
        match source.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => kept.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        if kept.len() > 2 * keep {
            kept.drain(..kept.len() - keep);
            cut = true;
        }
    }
    if kept.len() > keep {
        kept.drain(..kept.len() - keep);
        cut = true;
    }
    (kept, cut)
}

fn run_gh(
    gh: &Program,
    workdir: &Path,
    args: &[&str],
    timeout: Duration,
    keep: usize,
) -> Result<(String, bool), Problem> {
    let other = |e: std::io::Error| Problem::Other {
        message: format!("Could not run gh: {e}"),
    };
    if !workdir.is_dir() {
        return Err(Problem::Other {
            message: "The project folder does not exist.".into(),
        });
    }
    let mut cmd = Command::new(&gh.path);
    cmd.args(&gh.prefix_args)
        .args(args)
        .current_dir(workdir)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_SPINNER_DISABLED", "1")
        .env("GH_PAGER", "")
        .env("NO_COLOR", "1")
        // Mappen bestämmer vilket repo som visas, inte en variabel i miljön.
        .env_remove("GH_REPO")
        .env_remove("GH_FORCE_TTY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::process::clean_env(&mut cmd);
    crate::process::hide_console(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Problem::NotInstalled
        } else {
            other(e)
        }
    })?;
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    let out = std::thread::spawn(move || last_bytes(stdout, keep));
    let err = std::thread::spawn(move || last_bytes(stderr, 4_000));
    let start = Instant::now();
    let status: ExitStatus = loop {
        match child.try_wait().map_err(other)? {
            Some(status) => break status,
            None if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(30)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Problem::Offline);
            }
        }
    };
    let (out, cut) = out.join().unwrap_or_default();
    let (err, _) = err.join().unwrap_or_default();
    if !status.success() {
        return Err(classify(status.code(), &String::from_utf8_lossy(&err)));
    }
    Ok((String::from_utf8_lossy(&out).into_owned(), cut))
}

/// Vad gh:s felutskrift betyder för användaren.
fn classify(code: Option<i32>, stderr: &str) -> Problem {
    let text = stderr.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
    if has(&[
        "no git remotes",
        "known github host",
        "not a git repository",
    ]) {
        Problem::NoRemote
    } else if has(&[
        "error connecting",
        "could not resolve host",
        "dial tcp",
        "check your internet connection",
        "i/o timeout",
        "tls handshake timeout",
        "network is unreachable",
    ]) {
        Problem::Offline
    } else if code == Some(4) || has(&["gh auth login", "http 401", "authentication required"]) {
        Problem::NotSignedIn
    } else {
        let first = stderr.lines().map(str::trim).find(|l| !l.is_empty());
        Problem::Other {
            message: match first {
                Some(line) => format!("gh: {}", line.chars().take(300).collect::<String>()),
                None => "gh failed without saying why.".into(),
            },
        }
    }
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn parse_runs(value: &Value) -> Vec<Run> {
    items(value)
        .filter_map(|r| {
            Some(Run {
                id: r["databaseId"].as_u64()?,
                workflow: text(r, "workflowName"),
                title: text(r, "displayTitle"),
                branch: text(r, "headBranch"),
                event: text(r, "event"),
                status: text(r, "status"),
                conclusion: text(r, "conclusion"),
                created_at: text(r, "createdAt"),
                started_at: text(r, "startedAt"),
                updated_at: text(r, "updatedAt"),
                url: text(r, "url"),
            })
        })
        .collect()
}

fn parse_jobs(value: &Value) -> Vec<Job> {
    items(&value["jobs"])
        .filter_map(|j| {
            Some(Job {
                id: j["databaseId"].as_u64()?,
                name: text(j, "name"),
                status: text(j, "status"),
                conclusion: text(j, "conclusion"),
                started_at: text(j, "startedAt"),
                completed_at: text(j, "completedAt"),
                url: text(j, "url"),
                steps: items(&j["steps"])
                    .map(|s| Step {
                        number: s["number"].as_u64().unwrap_or(0) as u32,
                        name: text(s, "name"),
                        status: text(s, "status"),
                        conclusion: text(s, "conclusion"),
                    })
                    .collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_told_apart() {
        let cases = [
            (
                "none of the git remotes configured for this repository point to a known GitHub host.",
                1,
                Problem::NoRemote,
            ),
            ("no git remotes found", 1, Problem::NoRemote),
            (
                "failed to run git: fatal: not a git repository (or any of the parent directories): .git",
                1,
                Problem::NoRemote,
            ),
            (
                "To get started with GitHub CLI, please run:  gh auth login",
                4,
                Problem::NotSignedIn,
            ),
            ("HTTP 401: Bad credentials", 1, Problem::NotSignedIn),
            (
                "error connecting to api.github.com\ncheck your internet connection",
                1,
                Problem::Offline,
            ),
        ];
        for (stderr, code, expected) in cases {
            assert_eq!(classify(Some(code), stderr), expected, "{stderr}");
        }
        assert_eq!(
            classify(
                Some(1),
                "\nrun 5 is still in progress; logs will be available\nmore"
            ),
            Problem::Other {
                message: "gh: run 5 is still in progress; logs will be available".into()
            }
        );
    }

    #[test]
    fn reads_gh_json() {
        let runs = parse_runs(&serde_json::json!([
            {"databaseId": 52843700533u64, "workflowName": "CI", "displayTitle": "Fix",
             "headBranch": "main", "event": "push", "status": "in_progress", "conclusion": "",
             "createdAt": "2026-01-01T00:00:00Z", "url": "https://github.com/o/r/actions/runs/1"},
            {"workflowName": "no id"}
        ]));
        assert_eq!(runs.len(), 1);
        assert_eq!((runs[0].id, runs[0].workflow.as_str()), (52843700533, "CI"));
        let jobs = parse_jobs(&serde_json::json!({"jobs": [
            {"databaseId": 7, "name": "build", "status": "completed", "conclusion": "failure",
             "steps": [{"number": 1, "name": "Set up job", "status": "completed",
                        "conclusion": "success"}]}
        ]}));
        assert_eq!(jobs[0].steps[0].name, "Set up job");
        assert_eq!(jobs[0].conclusion, "failure");
    }

    #[test]
    fn a_long_log_keeps_its_end() {
        let many: String = (0..1000).map(|i| format!("line {i}\n")).collect();
        let (text, cut) = tail(&many);
        assert!(cut);
        assert_eq!(text.lines().count(), MAX_LOG_LINES);
        assert!(text.starts_with("line 600\n") && text.ends_with("line 999"));
        assert_eq!(tail("a\nb\n"), ("a\nb".into(), false));
        let (long, cut) = tail(&"å".repeat(MAX_LOG_BYTES));
        assert!(cut && long.len() <= MAX_LOG_BYTES && !long.is_empty());

        let (kept, cut) = last_bytes(&[1u8; 100_000][..], 10);
        assert!(cut && kept.len() == 10);
    }

    #[test]
    fn a_missing_folder_is_reported() {
        let gh = Program {
            path: "gh".into(),
            prefix_args: Vec::new(),
        };
        let missing = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        assert!(matches!(
            run_gh(&gh, &missing, &["--version"], LIST_TIMEOUT, 100),
            Err(Problem::Other { .. })
        ));
    }
}

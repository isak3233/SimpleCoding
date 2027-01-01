use crate::{discover, parse};
use sc_core::{LimitWindow, Provider as P};
use std::io::{BufRead, BufReader, Write};
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const CODEX_APP_SERVER_TIMEOUT: Duration = Duration::from_secs(18);

/// En leverantörs kvotavläsning med tidpunkt (Unix-sekunder) och resultat.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub provider: P,
    /// Unix-sekunder då värdena gällde.
    pub at: i64,
    pub result: Result<Vec<LimitWindow>, String>,
}

pub fn not_installed(provider: P, now: i64) -> Reading {
    Reading {
        provider,
        at: now,
        result: Err(format!("{} is not installed.", provider.label())),
    }
}

pub fn claude_reading(text: &str, now: i64) -> Reading {
    let result = if text.trim().is_empty() {
        Err("Could not read quota from Claude Code.".into())
    } else {
        match parse::claude_usage_report(text) {
            Some(windows) if !windows.is_empty() => Ok(windows),
            Some(_) => Err("Could not read quota from Claude Code.".into()),
            None => Err("Update Claude Code to see its quota here.".into()),
        }
    };
    Reading {
        provider: P::Claude,
        at: now,
        result,
    }
}

pub fn agy_reading(text: &str, now: i64) -> Reading {
    let windows = parse::agy_usage(text);
    let result = if windows.is_empty() {
        Err("Could not read quota from Antigravity.".into())
    } else {
        Ok(windows)
    };
    Reading {
        provider: P::Antigravity,
        at: now,
        result,
    }
}

/// Tolkar Codex: först svaret från `app-server`, annars reservvägen från sessionsrader.
pub fn codex_reading(app_server_out: &str, fallback_out: &str, now: i64) -> Reading {
    match parse::codex_app_server_limits(app_server_out) {
        Ok(windows) if !windows.is_empty() => Reading {
            provider: P::Codex,
            at: now,
            result: Ok(windows),
        },
        _ => match parse::codex_session_limits(fallback_out, now) {
            Some((windows, ts)) if !windows.is_empty() => Reading {
                provider: P::Codex,
                at: ts.unwrap_or(now),
                result: Ok(windows),
            },
            _ => Reading {
                provider: P::Codex,
                at: now,
                result: Err("Could not read quota from Codex.".into()),
            },
        },
    }
}

/// Läser kvot från alla tre leverantörerna parallellt utan att förbruka kvot.
pub fn probe_local() -> Vec<Reading> {
    let mut readings = Vec::new();
    probe(&P::ALL, |reading| readings.push(reading));
    readings.sort_by_key(|r| P::ALL.iter().position(|p| *p == r.provider));
    readings
}

/// Läser de önskade leverantörerna parallellt. `found` får varje svar så fort det är klart.
pub fn probe(providers: &[P], found: impl FnMut(Reading)) {
    probe_with(providers, probe_one, found);
}

pub fn probe_one(provider: P) -> Reading {
    match provider {
        P::Claude => probe_claude(),
        P::Codex => probe_codex(),
        P::Antigravity => probe_agy(),
    }
}

/// Whether there is any way to ask for an account's quota. Antigravity has no API to ask, and
/// on macOS Claude keeps the login in the Keychain instead of the account's folder.
fn can_query(provider: P, dir: &Path, macos: bool) -> bool {
    match provider {
        P::Claude => !macos || dir.join(".credentials.json").is_file(),
        P::Codex => true,
        P::Antigravity => false,
    }
}

pub fn queryable(provider: P, account: &str) -> bool {
    sc_core::config::account_dir(&sc_core::data_dir(), provider, account)
        .is_some_and(|dir| can_query(provider, &dir, cfg!(target_os = "macos")))
}

/// Extra konton har bara leverantörens API att fråga, och bara på den här datorn.
pub fn read_account(provider: P, account: &str) -> Reading {
    let dir = sc_core::config::account_dir(&sc_core::data_dir(), provider, account);
    let windows = dir.and_then(|dir| match provider {
        P::Claude => crate::usage_api::claude_in(Some(&dir)),
        P::Codex => crate::usage_api::codex_in(Some(&dir)),
        P::Antigravity => None,
    });
    match windows {
        Some(windows) => Reading {
            provider,
            at: sc_core::now(),
            result: Ok(windows),
        },
        None => failed(provider, sc_core::now()),
    }
}

/// Som [`probe`], med valfri läsare (för tester). En läsare som kraschar ger ett felsvar.
pub fn probe_with(
    providers: &[P],
    read: impl Fn(P) -> Reading + Sync,
    mut found: impl FnMut(Reading),
) {
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|scope| {
        let read = &read;
        for &provider in providers {
            let tx = tx.clone();
            scope.spawn(move || {
                let reading = std::panic::catch_unwind(AssertUnwindSafe(|| read(provider)))
                    .unwrap_or_else(|_| failed(provider, sc_core::now()));
                let _ = tx.send(reading);
            });
        }
        drop(tx);
        for reading in rx {
            found(reading);
        }
    });
}

/// Felsvaret när inget gick att läsa.
pub fn failed(provider: P, now: i64) -> Reading {
    Reading {
        provider,
        at: now,
        result: Err(format!("Could not read quota from {}.", provider.label())),
    }
}

fn probe_claude() -> Reading {
    let Some(claude) = discover::find("claude") else {
        return not_installed(P::Claude, sc_core::now());
    };
    // API:et svarar på en halv sekund, CLI:n är reservväg.
    if let Some(windows) = crate::usage_api::claude() {
        return Reading {
            provider: P::Claude,
            at: sc_core::now(),
            result: Ok(windows),
        };
    }
    let Ok(dir) = tempfile::tempdir() else {
        return Reading {
            provider: P::Claude,
            at: sc_core::now(),
            result: Err("Could not read quota from Claude Code.".into()),
        };
    };
    let mut cmd = Command::new(&claude.path);
    crate::process::clean_env(&mut cmd)
        .args(&claude.prefix_args)
        .args([
            "-p",
            // Mappen är tom, men Claude läser även `.mcp.json` i föräldrar som /tmp.
            "--setting-sources=user",
            "--strict-mcp-config",
            "--no-session-persistence",
            "--output-format",
            "stream-json",
            "--verbose",
            "/usage",
        ])
        .current_dir(dir.path());
    crate::process::hide_console(&mut cmd);
    let Some(text) = discover::run_with_timeout(&mut cmd, PROBE_TIMEOUT) else {
        return Reading {
            provider: P::Claude,
            at: sc_core::now(),
            result: Err("Could not read quota from Claude Code.".into()),
        };
    };
    claude_reading(&text, sc_core::now())
}

fn probe_codex() -> Reading {
    let Some(codex) = discover::find("codex") else {
        return not_installed(P::Codex, sc_core::now());
    };
    if let Some(windows) = crate::usage_api::codex() {
        return Reading {
            provider: P::Codex,
            at: sc_core::now(),
            result: Ok(windows),
        };
    }
    if let Ok(windows) = codex_app_server(&codex, CODEX_APP_SERVER_TIMEOUT)
        && !windows.is_empty()
    {
        return Reading {
            provider: P::Codex,
            at: sc_core::now(),
            result: Ok(windows),
        };
    }
    let now = sc_core::now();
    match parse::codex_latest_limits(now) {
        Some((windows, at)) if !windows.is_empty() => Reading {
            provider: P::Codex,
            at,
            result: Ok(windows),
        },
        _ => Reading {
            provider: P::Codex,
            at: now,
            result: Err("Could not read quota from Codex.".into()),
        },
    }
}

fn codex_app_server(
    codex: &discover::Program,
    timeout: Duration,
) -> Result<Vec<LimitWindow>, String> {
    let deadline = Instant::now() + timeout;
    let mut cmd = Command::new(&codex.path);
    crate::process::clean_env(&mut cmd)
        .args(&codex.prefix_args)
        .arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::process::hide_console(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|_| "Could not read quota from Codex.".to_string())?;
    let mut stdin = child.stdin.take();
    let (tx, rx) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    let init = serde_json::json!({
        "id": 1,
        "method": "initialize",
        "params": {
            "clientInfo": {
                "name": "simplecoding",
                "title": "SimpleCoding",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }
    });
    let payload = format!(
        "{init}\n{{\"method\":\"initialized\"}}\n{{\"id\":2,\"method\":\"account/rateLimits/read\"}}\n"
    );
    if let Some(pipe) = stdin.as_mut() {
        let _ = pipe.write_all(payload.as_bytes());
        let _ = pipe.flush();
    }
    let mut result = Err("Could not read quota from Codex.".to_string());
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(line) => {
                if let Some(res) = parse::codex_app_server_line(&line) {
                    result = res;
                    break;
                }
            }
            Err(_) => break,
        }
    }
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn probe_agy() -> Reading {
    let Some(agy) = discover::find("agy") else {
        return not_installed(P::Antigravity, sc_core::now());
    };
    let Some(text) = discover::output(&agy, &["usage", "--json"], PROBE_TIMEOUT.as_secs()) else {
        return Reading {
            provider: P::Antigravity,
            at: sc_core::now(),
            result: Err("Could not read quota from Antigravity.".into()),
        };
    };
    agy_reading(&text, sc_core::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_that_cannot_be_asked_is_not_tried() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!can_query(P::Antigravity, dir.path(), false));
        assert!(can_query(P::Codex, dir.path(), true));
        assert!(can_query(P::Claude, dir.path(), false));
        assert!(!can_query(P::Claude, dir.path(), true));
        std::fs::write(dir.path().join(".credentials.json"), "{}").unwrap();
        assert!(can_query(P::Claude, dir.path(), true));
    }
}

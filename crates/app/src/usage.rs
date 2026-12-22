//! Kvot och kontext: senaste kvotfönster per leverantör och dator, kontextanvändning per
//! chat, och panelen "Usage" (Ctrl+U eller /usage).

use crate::app::{App, post};
use crate::{LimitBar, TokenRow, UsageRow, vm_setup};
use sc_adapters::usage::{self as adapter_usage, Reading};
use sc_core::config::RemoteTarget;
use sc_core::{LimitWindow, Provider as P, Target};
use serde::{Deserialize, Serialize};
use slint::{ModelRc, VecModel};
use uuid::Uuid;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Saved {
    pub windows: Vec<LimitWindow>,
    /// När de lästes (ms).
    pub at: i64,
}

fn limits_key(p: P, target: &Target) -> String {
    format!("limits:{}:{}", p.id(), target.key())
}

pub fn save_limits(app: &App, p: P, target: &Target, windows: Vec<LimitWindow>) {
    save_limits_at(app, p, target, windows, sc_core::now_millis());
}

pub fn save_limits_at(app: &App, p: P, target: &Target, windows: Vec<LimitWindow>, at_ms: i64) {
    if windows.is_empty() {
        return;
    }
    if let Some(existing) = limits(app, p, target)
        && at_ms / 1000 < existing.at / 1000
    {
        return;
    }
    let saved = Saved { windows, at: at_ms };
    if let Ok(json) = serde_json::to_string(&saved) {
        let _ = app.store.set_meta(&limits_key(p, target), &json);
    }
}

pub fn limits(app: &App, p: P, target: &Target) -> Option<Saved> {
    let json = app.store.meta(&limits_key(p, target)).ok()??;
    serde_json::from_str(&json).ok()
}

fn context_key(id: Uuid) -> String {
    format!("ctx:{id}")
}

pub fn save_context(app: &App, id: Uuid, used: u64, window: u64) {
    // Behåll ett känt fönster om den nya händelsen saknar det.
    let window = if window == 0 {
        context(app, id).map_or(0, |c| c.1)
    } else {
        window
    };
    let _ = app
        .store
        .set_meta(&context_key(id), &format!("{used}/{window}"));
}

pub fn clear_context(app: &App, id: Uuid) {
    let _ = app.store.set_meta(&context_key(id), "0/0");
}

pub fn context(app: &App, id: Uuid) -> Option<(u64, u64)> {
    let v = app.store.meta(&context_key(id)).ok()??;
    let (a, b) = v.split_once('/')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

pub fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{}k", (n + 500) / 1_000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// T.ex. "Context 45k / 1M (4%)".
pub fn context_label(used: u64, window: u64) -> String {
    if used == 0 {
        String::new()
    } else if window == 0 {
        format!("Context {}", tokens(used))
    } else {
        format!(
            "Context {} / {} ({}%)",
            tokens(used),
            tokens(window),
            (used * 100 / window).min(100)
        )
    }
}

/// T.ex. "5h 31% · Week 32%" för sidfoten.
pub fn short_limits(windows: &[LimitWindow]) -> String {
    windows
        .iter()
        .take(3)
        .map(|w| {
            let name = w.name.replace("5 hours", "5h");
            format!("{name} {:.0}%", w.used_percent)
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn ago(ms: i64) -> String {
    let secs = (sc_core::now_millis() - ms).max(0) / 1000;
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

fn resets(at: Option<i64>) -> String {
    let Some(at) = at else {
        return String::new();
    };
    let secs = at - sc_core::now();
    if secs <= 0 {
        return "resets now".into();
    }
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    if d > 0 {
        format!("resets in {d}d {h}h")
    } else if h > 0 {
        format!("resets in {h}h {m}m")
    } else {
        format!("resets in {m}m")
    }
}

fn bars(windows: &[LimitWindow]) -> Vec<LimitBar> {
    windows
        .iter()
        .map(|w| LimitBar {
            name: w.name.as_str().into(),
            percent: (w.used_percent / 100.0) as f32,
            label: format!("{:.0}% used", w.used_percent).into(),
            reset: resets(w.resets_at).into(),
        })
        .collect()
}

fn targets(app: &App) -> Vec<(Target, Option<RemoteTarget>)> {
    let mut v = vec![(Target::Local, None)];
    v.extend(app.config.targets.iter().map(|t| {
        (
            Target::Remote {
                name: t.name.clone(),
            },
            Some(t.clone()),
        )
    }));
    v
}

fn selected(app: &App) -> (Target, Option<RemoteTarget>) {
    let i = app.window.get_usage_target().max(0) as usize;
    targets(app)
        .into_iter()
        .nth(i)
        .unwrap_or((Target::Local, None))
}

/// Visar det som är sparat för den valda datorn.
pub fn show(app: &App) {
    let (target, _) = selected(app);
    let rows: Vec<UsageRow> = P::ALL
        .iter()
        .map(|p| {
            let saved = limits(app, *p, &target);
            UsageRow {
                provider: p.label().into(),
                source: match &saved {
                    Some(s) => format!("Updated {}", ago(s.at)),
                    None => "No data yet. Press Refresh.".into(),
                }
                .into(),
                bars: ModelRc::new(VecModel::from(bars(
                    &saved.map(|s| s.windows).unwrap_or_default(),
                ))),
            }
        })
        .collect();
    app.window
        .set_usage_rows(ModelRc::new(VecModel::from(rows)));
    let week = sc_core::now_millis() - 7 * 86_400_000;
    let totals = app.store.usage_since(week).unwrap_or_default();
    let tokens_rows: Vec<TokenRow> = totals
        .iter()
        .map(|t| TokenRow {
            label: if t.model.is_empty() {
                format!("{} · default model", t.provider.label())
            } else {
                format!("{} · {}", t.provider.label(), t.model)
            }
            .into(),
            value: format!(
                "{} in · {} out · {} turns{}",
                tokens(t.input_tokens),
                tokens(t.output_tokens),
                t.turns,
                if t.cost_usd > 0.0 {
                    format!(" · ${:.2}", t.cost_usd)
                } else {
                    String::new()
                }
            )
            .into(),
        })
        .collect();
    app.window
        .set_token_rows(ModelRc::new(VecModel::from(tokens_rows)));
}

pub fn open(app: &mut App) {
    app.window.set_usage_message("".into());
    app.window.set_usage_open(true);
    show(app);
    refresh(app);
}

const SECTION_PREFIX: &str = "__SIMPLECODING_USAGE_SECTION__:";
const MISSING_MARKER: &str = "__SIMPLECODING_CLI_MISSING__";

fn remote_script() -> String {
    let version = env!("CARGO_PKG_VERSION");
    format!(
        r#"export PATH="$HOME/.local/bin:$HOME/.claude/local:$HOME/.npm-global/bin:$HOME/.bun/bin:$HOME/.cargo/bin:$PATH:/opt/homebrew/bin:/usr/local/bin"
sc_tmp=$(mktemp -d) || exit 1
trap 'rm -rf "$sc_tmp"' EXIT INT TERM
: > "$sc_tmp/claude.sec"
: > "$sc_tmp/codex.sec"
: > "$sc_tmp/codex_fb.sec"
: > "$sc_tmp/agy.sec"

(
  trap - EXIT INT TERM
  if command -v claude >/dev/null 2>&1; then
    sc_cdir="$sc_tmp/claude"
    mkdir -p "$sc_cdir"
    (cd "$sc_cdir" && claude -p --setting-sources=user --strict-mcp-config --no-session-persistence --output-format stream-json --verbose /usage </dev/null 2>/dev/null) > "$sc_tmp/claude.sec"
  else
    printf '%s\n' '{MISSING_MARKER}' > "$sc_tmp/claude.sec"
  fi
) &

(
  trap - EXIT INT TERM
  if command -v codex >/dev/null 2>&1; then
    sc_out="$sc_tmp/codex.sec"
    sc_in="$sc_tmp/codex.in"
    mkfifo "$sc_in"
    (
      sc_pid=
      trap 'exec 3>&- 2>/dev/null; [ -n "$sc_pid" ] && {{ kill "$sc_pid" 2>/dev/null; wait "$sc_pid" 2>/dev/null; }}' EXIT
      codex app-server < "$sc_in" > "$sc_out" 2>/dev/null &
      sc_pid=$!
      exec 3>"$sc_in"
      printf '%s\n' '{{"id":1,"method":"initialize","params":{{"clientInfo":{{"name":"simplecoding","title":"SimpleCoding","version":"{version}"}}}}}}' >&3
      printf '%s\n' '{{"method":"initialized"}}' >&3
      printf '%s\n' '{{"id":2,"method":"account/rateLimits/read"}}' >&3
      n=0
      while [ "$n" -lt 100 ]; do
        grep -q '"id":[[:space:]]*2[,}}]' "$sc_out" 2>/dev/null && break
        kill -0 "$sc_pid" 2>/dev/null || break
        if sleep 0.1 2>/dev/null; then
          n=$((n + 1))
        else
          sleep 1
          n=$((n + 10))
        fi
      done
    )
    if ! grep -q '"usedPercent"' "$sc_out" 2>/dev/null; then
      sc_codex_dir="${{CODEX_HOME:-$HOME/.codex}}/sessions"
      if [ -d "$sc_codex_dir" ]; then
        find "$sc_codex_dir" -type f -name 'rollout-*.jsonl' -exec ls -1t -- {{}} + </dev/null 2>/dev/null | head -n 10 | while IFS= read -r f; do
          line=$(grep '"token_count"' "$f" 2>/dev/null | grep '"used_percent"' | grep '"window_minutes"' | tail -n 1)
          if [ -n "$line" ]; then
            printf '%s\n' "$line"
            break
          fi
        done
      fi
    fi > "$sc_tmp/codex_fb.sec"
  else
    printf '%s\n' '{MISSING_MARKER}' > "$sc_tmp/codex.sec"
  fi
) &

(
  trap - EXIT INT TERM
  if command -v agy >/dev/null 2>&1; then
    agy usage --json </dev/null 2>/dev/null > "$sc_tmp/agy.sec"
  else
    printf '%s\n' '{MISSING_MARKER}' > "$sc_tmp/agy.sec"
  fi
) &

wait
printf '\n%s\n' '{SECTION_PREFIX}claude'
cat "$sc_tmp/claude.sec"
printf '\n%s\n' '{SECTION_PREFIX}codex'
cat "$sc_tmp/codex.sec"
printf '\n%s\n' '{SECTION_PREFIX}codex_fallback'
cat "$sc_tmp/codex_fb.sec"
printf '\n%s\n' '{SECTION_PREFIX}agy'
cat "$sc_tmp/agy.sec"
true"#
    )
}

fn parse_remote_output(text: &str, now: i64) -> Vec<Reading> {
    let mut section = "";
    let mut parts: std::collections::HashMap<&str, String> = Default::default();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix(SECTION_PREFIX) {
            section = match name {
                "claude" => "claude",
                "codex" => "codex",
                "codex_fallback" => "codex_fallback",
                "agy" => "agy",
                _ => section,
            };
            continue;
        }
        if !section.is_empty() {
            let entry = parts.entry(section).or_default();
            entry.push_str(line);
            entry.push('\n');
        }
    }
    let get = |k: &str| parts.get(k).map(String::as_str).unwrap_or_default();
    let is_missing = |s: &str| s.lines().any(|l| l.trim() == MISSING_MARKER);

    let claude = if is_missing(get("claude")) {
        adapter_usage::not_installed(P::Claude, now)
    } else {
        adapter_usage::claude_reading(get("claude"), now)
    };
    let codex = if is_missing(get("codex")) {
        adapter_usage::not_installed(P::Codex, now)
    } else {
        adapter_usage::codex_reading(get("codex"), get("codex_fallback"), now)
    };
    let agy = if is_missing(get("agy")) {
        adapter_usage::not_installed(P::Antigravity, now)
    } else {
        adapter_usage::agy_reading(get("agy"), now)
    };
    vec![claude, codex, agy]
}

/// Läser kvoten direkt från alla tre CLI:erna (lokalt eller på VM via SSH).
fn probe(t: Option<&RemoteTarget>) -> Result<Vec<Reading>, String> {
    if let Some(t) = t {
        let text = vm_setup::ssh(t, &remote_script())?;
        return Ok(parse_remote_output(&text, sc_core::now()));
    }
    Ok(adapter_usage::probe_local())
}

pub fn refresh(app: &mut App) {
    if app.window.get_usage_busy() {
        return;
    }
    let (target, remote) = selected(app);
    app.window.set_usage_busy(true);
    app.window.set_usage_message("Checking all agents…".into());
    std::thread::spawn(move || {
        let result = probe(remote.as_ref());
        post(move |a| {
            a.window.set_usage_busy(false);
            match result {
                Ok(readings) => {
                    let mut errors = Vec::new();
                    for reading in readings {
                        match reading.result {
                            Ok(windows) => save_limits_at(
                                a,
                                reading.provider,
                                &target,
                                windows,
                                reading.at.saturating_mul(1000),
                            ),
                            Err(msg) => {
                                errors.push(format!("{}: {msg}", reading.provider.label()));
                            }
                        }
                    }
                    a.window.set_usage_message(errors.join(" · ").into());
                }
                Err(e) => a
                    .window
                    .set_usage_message(format!("Could not check: {e}").into()),
            }
            if selected(a).0 == target {
                show(a);
            }
            a.show_footer();
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vm_probe_uses_direct_commands_without_model_prompt() {
        let script = remote_script();
        assert!(script.contains("claude -p --setting-sources=user --strict-mcp-config --no-session-persistence --output-format stream-json --verbose /usage"));
        assert!(!script.contains("--model"));
        assert!(script.contains("codex app-server"));
        assert!(script.contains("agy usage --json"));
    }

    #[cfg(unix)]
    #[test]
    fn remote_script_runs_under_posix_sh_with_fake_clis() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        use std::process::{Command, Stdio};

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();

        let write_exe = |name: &str, body: &str| {
            let p = bin.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };

        let claude_args = home.join("claude.args");
        write_exe(
            "claude",
            &format!(
                r#"printf '%s' "$*" > '{}'
printf '%s\n' '{{"type":"assistant","usage_report":{{"rate_limits":{{"limits":[{{"kind":"session","group":"session","percent":43,"resets_at":"2026-12-22T04:40:00+00:00","scope":null}},{{"kind":"weekly_all","group":"weekly","percent":67,"resets_at":"2026-12-23T21:00:00+00:00","scope":null}}]}}}}}}'"#,
                claude_args.display()
            ),
        );
        // Fake codex that waits for id:2 and exits 1 if stdin closes before reply is sent.
        write_exe(
            "codex",
            r#"test "$1" = "app-server" || exit 1
seen1=0
while IFS= read -r line; do
  case "$line" in
    *'"id":1'*)
      seen1=1
      printf '%s\n' '{"id":1,"result":{"userAgent":"fake"}}'
      ;;
    *'"id":2'*)
      test "$seen1" = 1 || exit 1
      ( sleep 0.1; printf '%s\n' '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":15,"windowDurationMins":300,"resetsAt":1797925874},"secondary":{"usedPercent":82,"windowDurationMins":10080,"resetsAt":1798331801}}}}' ) &
      reply_pid=$!
      if ! IFS= read -r _; then
        kill "$reply_pid" 2>/dev/null
        exit 1
      fi
      ;;
  esac
done
exit 1"#,
        );
        write_exe(
            "agy",
            r#"test "$*" = "usage --json" || exit 1
printf '%s\n' '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.4,"reset_time":"2026-12-27T08:00:06Z"}]}]}}}'"#,
        );

        let run_script = |extra_path: &str, codex_home: Option<&std::path::Path>| -> String {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", r#"eval "$(cat)""#])
                .env_clear()
                .env("HOME", home)
                .env("PATH", extra_path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(ch) = codex_home {
                cmd.env("CODEX_HOME", ch);
            }
            let mut child = cmd.spawn().unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(remote_script().as_bytes())
                .unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "script failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };

        // Case 1: All three direct calls succeed.
        let out = run_script("/usr/bin:/bin", None);
        let now = 1_797_900_000;
        let readings = parse_remote_output(&out, now);
        assert_eq!(readings.len(), 3);
        let claude_w = readings[0].result.as_ref().unwrap();
        assert_eq!(claude_w[0].name, "5 hours");
        assert_eq!(claude_w[0].used_percent, 43.0);
        assert_eq!(claude_w[1].name, "Week");
        assert_eq!(claude_w[1].used_percent, 67.0);
        let args_text = std::fs::read_to_string(&claude_args).unwrap();
        assert!(args_text.contains("/usage"));
        assert!(!args_text.contains("--model"));

        let codex_w = readings[1].result.as_ref().unwrap();
        assert_eq!(codex_w[0].used_percent, 15.0);
        assert_eq!(codex_w[1].used_percent, 82.0);
        assert_eq!(readings[1].at, now);

        let agy_w = readings[2].result.as_ref().unwrap();
        assert_eq!(agy_w[0].name, "Gemini · Week");
        assert!((agy_w[0].used_percent - 60.0).abs() < 0.01);

        // Case 2: Codex app-server fails -> falls back to CODEX_HOME sessions skipping null newest file.
        write_exe("codex", "exit 1");
        let codex_home = home.join("custom-codex");
        let sessions = codex_home.join("sessions/2026/12/21");
        std::fs::create_dir_all(&sessions).unwrap();
        let older = sessions.join("rollout-2026-12-21T20-00-00.jsonl");
        std::fs::write(
            &older,
            r#"{"timestamp":"2026-12-21T20:00:00.500Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":55,"window_minutes":300,"resets_at":1797890000},"secondary":{"used_percent":33,"window_minutes":10080,"resets_at":1798300000}}}}
"#,
        )
        .unwrap();
        // Ensure newer file has a strictly newer mtime.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let newer = sessions.join("rollout-2026-12-22T02-00-00.jsonl");
        std::fs::write(
            &newer,
            r#"{"timestamp":"2026-12-22T02:00:00.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":null,"secondary":null}}}
"#,
        )
        .unwrap();
        let out = run_script("/usr/bin:/bin", Some(&codex_home));
        let readings = parse_remote_output(&out, now);
        let codex_fb = readings[1].result.as_ref().unwrap();
        assert_eq!(
            readings[1].at,
            sc_adapters::parse::unix_from_rfc3339("2026-12-21T20:00:00.500Z").unwrap()
        );
        // Primary resets_at (1797890000) <= now (1797900000) -> 0% and None.
        assert_eq!(codex_fb[0].used_percent, 0.0);
        assert_eq!(codex_fb[0].resets_at, None);
        assert_eq!(codex_fb[1].used_percent, 33.0);
        assert_eq!(codex_fb[1].resets_at, Some(1_798_300_000));

        // Case 3: Missing CLIs report "is not installed."
        std::fs::remove_file(bin.join("claude")).unwrap();
        std::fs::remove_file(bin.join("codex")).unwrap();
        std::fs::remove_file(bin.join("agy")).unwrap();
        let out = run_script("/usr/bin:/bin", Some(&codex_home));
        let readings = parse_remote_output(&out, now);
        assert_eq!(
            readings[0].result.as_ref().unwrap_err(),
            "Claude Code is not installed."
        );
        assert_eq!(
            readings[1].result.as_ref().unwrap_err(),
            "Codex is not installed."
        );
        assert_eq!(
            readings[2].result.as_ref().unwrap_err(),
            "Antigravity is not installed."
        );
    }

    #[test]
    fn labels_are_short() {
        assert_eq!(tokens(999), "999");
        assert_eq!(tokens(45_400), "45k");
        assert_eq!(tokens(1_000_000), "1.0M");
        assert_eq!(context_label(45_000, 1_000_000), "Context 45k / 1.0M (4%)");
        assert_eq!(context_label(45_000, 0), "Context 45k");
        assert_eq!(context_label(0, 0), "");
        let w = [
            LimitWindow {
                name: "5 hours".into(),
                used_percent: 31.2,
                resets_at: None,
            },
            LimitWindow {
                name: "Week".into(),
                used_percent: 32.0,
                resets_at: None,
            },
        ];
        assert_eq!(short_limits(&w), "5h 31% · Week 32%");
        assert_eq!(
            resets(Some(sc_core::now() + 3 * 3600 + 120)),
            "resets in 3h 2m"
        );
    }
}

//! Kvot och kontext: senaste kvotfönster per leverantör och dator, kontextanvändning per
//! chat, och panelen "Usage" (Ctrl+U eller /usage).

use crate::app::{App, post};
use crate::{LimitBar, QuotaMeter, TokenRow, UsageRow, vm_setup};
use sc_adapters::{
    parse,
    usage::{self as adapter_usage, Reading},
};
use sc_core::config::RemoteTarget;
use sc_core::{LimitWindow, Provider as P, Target};
use serde::{Deserialize, Serialize};
use slint::{ModelRc, VecModel};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Saved {
    pub windows: Vec<LimitWindow>,
    /// När de lästes (ms).
    pub at: i64,
}

/// `account` är ett extra konto; `None` är den vanliga inloggningen.
fn limits_key(p: P, target: &Target, account: Option<&str>) -> String {
    let key = format!("limits:{}:{}", p.id(), target.key());
    match account {
        Some(account) => format!("{key}:account:{account}"),
        None => key,
    }
}

pub fn save_limits(
    app: &App,
    p: P,
    target: &Target,
    account: Option<&str>,
    windows: Vec<LimitWindow>,
) {
    save_limits_at(app, p, target, account, windows, sc_core::now_millis());
}

pub fn save_limits_at(
    app: &App,
    p: P,
    target: &Target,
    account: Option<&str>,
    windows: Vec<LimitWindow>,
    at_ms: i64,
) {
    if windows.is_empty() {
        return;
    }
    if let Some(existing) = limits(app, p, target, account)
        && at_ms / 1000 < existing.at / 1000
    {
        return;
    }
    let saved = Saved { windows, at: at_ms };
    if let Ok(json) = serde_json::to_string(&saved) {
        let _ = app.store.set_meta(&limits_key(p, target, account), &json);
    }
}

pub fn limits(app: &App, p: P, target: &Target, account: Option<&str>) -> Option<Saved> {
    let json = app.store.meta(&limits_key(p, target, account)).ok()??;
    serde_json::from_str(&json).ok()
}

fn context_key(id: Uuid) -> String {
    format!("ctx:{id}")
}

pub fn save_context(store: &sc_store::Store, id: Uuid, used: u64, window: u64) {
    // Behåll ett känt fönster om den nya händelsen saknar det.
    let window = if window == 0 {
        context(store, id).map_or(0, |c| c.1)
    } else {
        window
    };
    let _ = store.set_meta(&context_key(id), &format!("{used}/{window}"));
}

pub fn clear_context(store: &sc_store::Store, id: Uuid) {
    let _ = store.set_meta(&context_key(id), "0/0");
}

pub fn context(store: &sc_store::Store, id: Uuid) -> Option<(u64, u64)> {
    let v = store.meta(&context_key(id)).ok()??;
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

/// The bars by the message field: what is left of the 5 hour and weekly quota. Antigravity
/// has one window per model group; the group with the least left is shown.
pub fn meters(saved: Option<&Saved>, now_ms: i64) -> Vec<QuotaMeter> {
    let now = now_ms / 1000;
    [("5 h", "5 hours"), ("Week", "Week")]
        .map(|(name, window)| {
            let found = saved
                .into_iter()
                .flat_map(|s| &s.windows)
                .filter(|w| crate::overview::general(w))
                .filter(|w| w.name.rsplit(" · ").next() == Some(window))
                // A window that has reset since it was read says nothing about the new one.
                .filter(|w| w.resets_at.is_none_or(|at| at > now))
                .max_by(|a, b| a.used_percent.total_cmp(&b.used_percent));
            let Some(w) = found else {
                return QuotaMeter {
                    name: name.into(),
                    left: -1.0,
                    label: "unknown".into(),
                    hint: format!("{window} quota: unknown. Click to open Usage.").into(),
                };
            };
            let left = (100.0 - w.used_percent).clamp(0.0, 100.0);
            let exact = (left * 10.0).round() / 10.0;
            let mut hint = format!("{}: {exact}% left", w.name);
            if let Some(at) = w.resets_at {
                let wait = crate::overview::duration(at - now);
                hint.push_str(&format!(" · resets in {wait}"));
            }
            let age = saved.map_or(0, |s| (now_ms - s.at) / 1000);
            if age > 3600 {
                let age = crate::overview::duration(age);
                hint.push_str(&format!(" · read {age} ago"));
            }
            QuotaMeter {
                name: name.into(),
                left: (left / 100.0) as f32,
                label: format!("{left:.0}%").into(),
                hint: hint.into(),
            }
        })
        .into()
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

pub fn targets(app: &App) -> Vec<(Target, Option<RemoteTarget>)> {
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
    let rows: Vec<UsageRow> = app
        .config
        .enabled_providers()
        .into_iter()
        .map(|p| {
            let saved = limits(app, p, &target, None);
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
    refresh(app, false);
}

/// En annan dator valdes i listan.
pub fn switch(app: &mut App) {
    show(app);
    refresh(app, false);
}

/// Så länge räknas en lyckad avläsning som färsk.
const FRESH: Duration = Duration::from_secs(60);

/// När varje dators leverantör senast lästes utan fel.
static PROBED: LazyLock<Mutex<HashMap<(String, P), Instant>>> = LazyLock::new(Default::default);

const SECTION_PREFIX: &str = "__SIMPLECODING_USAGE_SECTION__:";
const END_PREFIX: &str = "__SIMPLECODING_USAGE_END__:";
const MISSING_MARKER: &str = "__SIMPLECODING_CLI_MISSING__";

/// Skriver en leverantör i taget, så fort den är klar.
///
/// Claude och Codex frågas via leverantörens API från VM:en, med CLI:n som reservväg. Token
/// går till curl via stdin så att den inte syns i processlistan, och lämnar aldrig VM:en.
fn remote_script(providers: &[P]) -> String {
    use sc_adapters::usage_api as api;
    let version = env!("CARGO_PKG_VERSION");
    // Avsnitten är större än PIPE_BUF, så ett lås håller dem isär.
    let mut script = format!(
        r#"export PATH="$HOME/.local/bin:$HOME/.claude/local:$HOME/.npm-global/bin:$HOME/.bun/bin:$HOME/.cargo/bin:$PATH:/opt/homebrew/bin:/usr/local/bin"
sc_tmp=$(mktemp -d) || exit 1
trap 'rm -rf "$sc_tmp"' EXIT INT TERM

sc_lock() {{
  until mkdir "$sc_tmp/lock" 2>/dev/null; do
    [ -d "$sc_tmp" ] || exit 1
    sleep 0.1 2>/dev/null || sleep 1
  done
}}
sc_section() {{
  printf '\n%s\n' "{SECTION_PREFIX}$1"
  cat "$sc_tmp/$1.sec"
}}
sc_end() {{
  printf '\n%s\n' "{END_PREFIX}$1"
  rmdir "$sc_tmp/lock"
}}
sc_field() {{
  tr -d '\n' 2>/dev/null < "$1" | sed -n "s/.*$2\"$3\" *: *\"\([^\"]*\)\".*/\1/p"
}}
sc_api() {{
  sc_token=$1
  shift
  [ -n "$sc_token" ] || return 1
  printf 'header = "Authorization: Bearer %s"\n' "$sc_token" | curl -sf --max-time {timeout} -K - "$@" 2>/dev/null
}}
"#,
        timeout = api::TIMEOUT,
    );
    for provider in providers {
        script.push_str(&match provider {
            P::Claude => format!(
                r#"
(
  trap - EXIT INT TERM
  : > "$sc_tmp/claude_api.sec"
  : > "$sc_tmp/claude.sec"
  if command -v claude >/dev/null 2>&1; then
    sc_token=$(sc_field "${{CLAUDE_CONFIG_DIR:-$HOME/.claude}}/.credentials.json" '"claudeAiOauth"[^}}]*' accessToken 2>/dev/null)
    sc_api "$sc_token" -H 'anthropic-beta: {claude_beta}' '{claude_url}' > "$sc_tmp/claude_api.sec"
    sc_cdir="$sc_tmp/claude"
    mkdir -p "$sc_cdir"
    grep -q '"limits"' "$sc_tmp/claude_api.sec" || (cd "$sc_cdir" && claude -p --setting-sources=user --strict-mcp-config --no-session-persistence --output-format stream-json --verbose /usage </dev/null 2>/dev/null) > "$sc_tmp/claude.sec"
  else
    printf '%s\n' '{MISSING_MARKER}' > "$sc_tmp/claude.sec"
  fi
  sc_lock
  sc_section claude_api
  sc_section claude
  sc_end claude
) &
"#,
                claude_beta = api::CLAUDE_BETA,
                claude_url = api::CLAUDE_URL,
            ),
            P::Codex => format!(
                r#"
(
  trap - EXIT INT TERM
  : > "$sc_tmp/codex_fallback.sec"
  : > "$sc_tmp/codex_api.sec"
  : > "$sc_tmp/codex.sec"
  if command -v codex >/dev/null 2>&1; then
    sc_auth="${{CODEX_HOME:-$HOME/.codex}}/auth.json"
    sc_token=$(sc_field "$sc_auth" '' access_token 2>/dev/null)
    sc_account=$(sc_field "$sc_auth" '' account_id 2>/dev/null)
    sc_api "$sc_token" -H "ChatGPT-Account-Id: $sc_account" '{codex_url}' > "$sc_tmp/codex_api.sec"
  fi
  if grep -q '"used_percent"' "$sc_tmp/codex_api.sec"; then
    :
  elif command -v codex >/dev/null 2>&1; then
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
    fi > "$sc_tmp/codex_fallback.sec"
  else
    printf '%s\n' '{MISSING_MARKER}' > "$sc_tmp/codex.sec"
  fi
  sc_lock
  sc_section codex_api
  sc_section codex
  sc_section codex_fallback
  sc_end codex
) &
"#,
                codex_url = api::CODEX_URL,
            ),
            P::Antigravity => format!(
                r#"
(
  trap - EXIT INT TERM
  if command -v agy >/dev/null 2>&1; then
    agy usage --json </dev/null 2>/dev/null > "$sc_tmp/agy.sec"
  else
    printf '%s\n' '{MISSING_MARKER}' > "$sc_tmp/agy.sec"
  fi
  sc_lock
  sc_section agy
  sc_end agy
) &
"#
            ),
        });
    }
    script.push_str("\nwait\ntrue");
    script
}

/// Tolkar skriptets utdata rad för rad.
#[derive(Default)]
struct Sections {
    current: Option<String>,
    parts: HashMap<String, String>,
}

impl Sections {
    /// Ger en avläsning när en leverantörs slutmarkör har kommit.
    fn line(&mut self, line: &str, now: i64) -> Option<Reading> {
        if let Some(name) = line.strip_prefix(SECTION_PREFIX) {
            self.current = Some(name.into());
            self.parts.insert(name.into(), String::new());
        } else if let Some(name) = line.strip_prefix(END_PREFIX) {
            self.current = None;
            let get = |k: &str| self.parts.get(k).map(String::as_str).unwrap_or_default();
            let missing = |p: P, k: &str| {
                get(k)
                    .lines()
                    .any(|l| l.trim() == MISSING_MARKER)
                    .then(|| adapter_usage::not_installed(p, now))
            };
            let from_api = |provider: P, windows: Vec<LimitWindow>| {
                (!windows.is_empty()).then_some(Reading {
                    provider,
                    at: now,
                    result: Ok(windows),
                })
            };
            return match name {
                "claude" => Some(
                    from_api(P::Claude, parse::claude_api(get("claude_api")))
                        .or_else(|| missing(P::Claude, "claude"))
                        .unwrap_or_else(|| adapter_usage::claude_reading(get("claude"), now)),
                ),
                "codex" => Some(
                    from_api(P::Codex, parse::codex_api(get("codex_api")))
                        .or_else(|| missing(P::Codex, "codex"))
                        .unwrap_or_else(|| {
                            adapter_usage::codex_reading(get("codex"), get("codex_fallback"), now)
                        }),
                ),
                "agy" => Some(
                    missing(P::Antigravity, "agy")
                        .unwrap_or_else(|| adapter_usage::agy_reading(get("agy"), now)),
                ),
                _ => None,
            };
        } else if let Some(name) = &self.current {
            let part = self.parts.entry(name.clone()).or_default();
            part.push_str(line);
            part.push('\n');
        }
        None
    }
}

/// Läser kvoten (lokalt eller på VM via SSH). `found` får varje svar så
/// fort det är klart.
pub fn probe(
    t: Option<&RemoteTarget>,
    providers: &[P],
    mut found: impl FnMut(Reading),
) -> Result<(), String> {
    let Some(t) = t else {
        adapter_usage::probe(providers, found);
        return Ok(());
    };
    let mut sections = Sections::default();
    let mut missing = providers.to_vec();
    vm_setup::ssh_lines(t, &remote_script(providers), |line| {
        if let Some(reading) = sections.line(line, sc_core::now()) {
            missing.retain(|p| *p != reading.provider);
            found(reading);
        }
    })?;
    for provider in missing {
        found(adapter_usage::failed(provider, sc_core::now()));
    }
    Ok(())
}

/// Sparar en avläsning under den dator den gällde, även om en annan visas nu.
fn apply(app: &mut App, target: &Target, reading: Reading) {
    if let Ok(windows) = reading.result {
        PROBED
            .lock()
            .unwrap()
            .insert((target.key(), reading.provider), Instant::now());
        save_limits_at(
            app,
            reading.provider,
            target,
            None,
            windows,
            reading.at.saturating_mul(1000),
        );
    }
    if selected(app).0 == *target {
        show(app);
    }
    crate::overview::show(app);
    app.show_footer();
}

/// Med `force` kontrolleras alla, annars bara de som inte lästs den senaste minuten.
pub fn refresh(app: &mut App, force: bool) {
    if app.window.get_usage_busy() {
        return;
    }
    let (target, remote) = selected(app);
    let enabled = app.config.enabled_providers();
    let wanted: Vec<P> = {
        let probed = PROBED.lock().unwrap();
        enabled
            .into_iter()
            .filter(|p| {
                force
                    || probed
                        .get(&(target.key(), *p))
                        .is_none_or(|at| at.elapsed() >= FRESH)
            })
            .collect()
    };
    if wanted.is_empty() {
        app.window.set_usage_message("".into());
        return;
    }
    app.window.set_usage_busy(true);
    app.window.set_usage_message("Checking all agents…".into());
    std::thread::spawn(move || {
        let mut errors: Vec<(P, String)> = Vec::new();
        let result = probe(remote.as_ref(), &wanted, |reading| {
            if let Err(msg) = &reading.result {
                errors.push((
                    reading.provider,
                    format!("{}: {msg}", reading.provider.label()),
                ));
            }
            let target = target.clone();
            post(move |a| apply(a, &target, reading));
        });
        errors.sort_by_key(|(p, _)| P::ALL.iter().position(|x| x == p));
        let message = match result {
            Ok(()) => errors
                .into_iter()
                .map(|e| e.1)
                .collect::<Vec<_>>()
                .join(" · "),
            Err(e) => format!("Could not check: {e}"),
        };
        post(move |a| {
            a.window.set_usage_busy(false);
            a.window.set_usage_message(message.into());
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vm_probe_uses_direct_commands_without_model_prompt() {
        let script = remote_script(&P::ALL);
        assert!(script.contains("claude -p --setting-sources=user --strict-mcp-config --no-session-persistence --output-format stream-json --verbose /usage"));
        assert!(!script.contains("--model"));
        assert!(script.contains("codex app-server"));
        assert!(script.contains("agy usage --json"));
        let only_agy = remote_script(&[P::Antigravity]);
        assert!(only_agy.contains("agy usage --json"));
        assert!(!only_agy.contains("claude -p") && !only_agy.contains("codex app-server"));
    }

    /// Alla avsnitt, i leverantörsordning.
    #[cfg(unix)]
    fn parse_remote_output(text: &str, now: i64) -> Vec<Reading> {
        let mut sections = Sections::default();
        let mut readings: Vec<_> = text
            .lines()
            .filter_map(|line| sections.line(line, now))
            .collect();
        readings.sort_by_key(|r| P::ALL.iter().position(|p| *p == r.provider));
        readings
    }

    #[test]
    fn a_section_is_only_read_when_complete() {
        let mut sections = Sections::default();
        let start = format!("{SECTION_PREFIX}agy");
        assert!(sections.line(&start, 1).is_none());
        assert!(sections.line(MISSING_MARKER, 1).is_none());
        let reading = sections.line(&format!("{END_PREFIX}agy"), 1).unwrap();
        assert_eq!(reading, adapter_usage::not_installed(P::Antigravity, 1));
    }

    #[cfg(unix)]
    fn fake_cli(bin: &std::path::Path, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let p = bin.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn remote_sections_arrive_as_they_finish_without_interleaving() {
        use std::io::{BufRead, BufReader, Write};
        use std::process::{Command, Stdio};

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        // Stora svar, långt över PIPE_BUF.
        let noise = |c: char| {
            format!(
                "awk 'BEGIN {{ for (i = 0; i < 3000; i++) print \"{}\" }}'",
                c.to_string().repeat(100)
            )
        };
        // Claude blir klar först när testet har sett de två andra.
        fake_cli(
            &bin,
            "claude",
            &format!(
                "n=0; while [ ! -f \"$HOME/go\" ]; do [ $n -lt 200 ] || exit 1; sleep 0.05; n=$((n+1)); done\n{}",
                noise('C')
            ),
        );
        fake_cli(
            &bin,
            "codex",
            &format!(
                "{}\nprintf '%s\\n' '{{\"id\":2,\"result\":{{\"rateLimits\":{{\"primary\":{{\"usedPercent\":15,\"windowDurationMins\":300}}}}}}}}'\ncat >/dev/null",
                noise('X')
            ),
        );
        fake_cli(&bin, "agy", &noise('A'));

        let mut child = Command::new("/bin/sh")
            .args(["-c", r#"eval "$(cat)""#])
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(remote_script(&P::ALL).as_bytes())
            .unwrap();
        let mut sections = Sections::default();
        let mut order = Vec::new();
        let mut current = None;
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            if let Some(name) = line.strip_prefix(SECTION_PREFIX) {
                current = Some(name.to_owned());
            } else if line.starts_with(['A', 'C', 'X']) {
                let expected = match current.as_deref() {
                    Some("claude") => 'C',
                    Some("codex") => 'X',
                    Some("agy") => 'A',
                    other => panic!("noise in {other:?}"),
                };
                assert_eq!(line, expected.to_string().repeat(100));
            }
            if let Some(reading) = sections.line(&line, 1) {
                order.push(reading.provider);
                if order.len() == 2 {
                    std::fs::write(home.join("go"), "").unwrap();
                }
            }
        }
        assert!(child.wait().unwrap().success());
        assert_eq!(order.len(), 3);
        assert_eq!(order[2], P::Claude);
        for name in ["claude", "codex", "agy"] {
            assert!(sections.parts[name].lines().count() >= 3000, "{name}");
        }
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
                .write_all(remote_script(&P::ALL).as_bytes())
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

        // Case 3: The providers' APIs answer. The login goes to curl on stdin, never as an argument.
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(
            home.join(".claude/.credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"claude-secret","refreshToken":"no"}}"#,
        )
        .unwrap();
        std::fs::write(
            codex_home.join("auth.json"),
            "{\n  \"tokens\": {\n    \"access_token\": \"codex-secret\",\n    \"account_id\": \"acc-1\"\n  }\n}",
        )
        .unwrap();
        write_exe(
            "curl",
            r#"login=$(cat)
case "$*" in *secret*) exit 1 ;; esac
case "$login $*" in
  *"Bearer claude-secret"*anthropic-beta*api.anthropic.com*)
    printf '%s' '{"limits":[{"kind":"session","group":"session","percent":9,"resets_at":null,"scope":null}]}' ;;
  *"Bearer codex-secret"*"ChatGPT-Account-Id: acc-1"*chatgpt.com*)
    printf '%s' '{"rate_limit":{"primary_window":{"used_percent":8,"limit_window_seconds":18000,"reset_at":1797925874}}}' ;;
  *) exit 1 ;;
esac"#,
        );
        std::fs::remove_file(&claude_args).unwrap();
        let out = run_script("/usr/bin:/bin", Some(&codex_home));
        assert!(!out.contains("secret"));
        let readings = parse_remote_output(&out, now);
        assert_eq!(readings.len(), 3);
        let used = |p: P| {
            let reading = readings.iter().find(|r| r.provider == p).unwrap();
            reading.result.as_ref().unwrap()[0].used_percent
        };
        assert_eq!((used(P::Claude), used(P::Codex)), (9.0, 8.0));
        assert!(!claude_args.exists(), "the CLI is only a fallback");
        std::fs::remove_file(bin.join("curl")).unwrap();
        std::fs::remove_dir_all(home.join(".claude")).unwrap();

        // Case 4: Missing CLIs report "is not installed."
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
    fn switching_leaders_starts_context_from_scratch() {
        for target in [Target::Local, Target::Remote { name: "vm".into() }] {
            let store = sc_store::Store::in_memory().unwrap();
            let project = sc_core::Project::new("/repo", target);
            store.upsert_project(&project).unwrap();
            let session = sc_core::Session::new(&project, P::Claude);
            store.upsert_session(&session).unwrap();
            let id = session.id;
            save_context(&store, id, 100, 1000);

            for leader in [P::Codex, P::Claude] {
                store.update_session(id, |s| s.leader = leader).unwrap();
                assert_eq!(context(&store, id), None);
                save_context(&store, id, 20, 0);
                assert_eq!(context(&store, id), Some((20, 0)));
                save_context(&store, id, 30, 200);
                store.update_session(id, |s| s.leader = leader).unwrap();
                save_context(&store, id, 40, 0);
                assert_eq!(context(&store, id), Some((40, 200)));
            }
        }
    }

    #[test]
    fn labels_are_short() {
        assert_eq!(tokens(999), "999");
        assert_eq!(tokens(45_400), "45k");
        assert_eq!(tokens(1_000_000), "1.0M");
        assert_eq!(context_label(45_000, 1_000_000), "Context 45k / 1.0M (4%)");
        assert_eq!(context_label(45_000, 0), "Context 45k");
        assert_eq!(context_label(0, 0), "");
        assert_eq!(
            resets(Some(sc_core::now() + 3 * 3600 + 120)),
            "resets in 3h 2m"
        );
    }

    #[test]
    fn meters_show_what_is_left_and_when_it_resets() {
        let now = 1_000_000_000;
        let window = |name: &str, used: f64, resets_in: Option<i64>| LimitWindow {
            name: name.into(),
            used_percent: used,
            resets_at: resets_in.map(|s| now / 1000 + s),
        };
        let saved = Saved {
            windows: vec![
                window("5 hours", 31.25, Some(7200)),
                window("Week", 92.0, None),
                window("Week (Opus)", 100.0, None),
            ],
            at: now,
        };
        let m = meters(Some(&saved), now);
        assert_eq!((m[0].name.as_str(), m[0].label.as_str()), ("5 h", "69%"));
        assert_eq!(m[0].hint.as_str(), "5 hours: 68.8% left · resets in 2 h");
        // A model's own window does not count.
        assert_eq!((m[1].label.as_str(), m[1].left), ("8%", 0.08));

        // The group with the least left; an old reading says when it was made.
        let saved = Saved {
            windows: vec![
                window("Gemini · Week", 10.0, None),
                window("Claude/GPT · Week", 60.0, None),
                window("5 hours", 50.0, Some(-1)),
            ],
            at: now - 2 * 3600 * 1000,
        };
        let m = meters(Some(&saved), now);
        assert_eq!(
            m[1].hint.as_str(),
            "Claude/GPT · Week: 40% left · read 2 h ago"
        );
        // A window that has reset since is unknown, and so is a missing reading.
        assert_eq!((m[0].left, m[0].label.as_str()), (-1.0, "unknown"));
        assert!(meters(None, now).iter().all(|m| m.left < 0.0));
    }
}

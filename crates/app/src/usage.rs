//! Kvot och kontext: senaste kvotfönster per leverantör och dator, kontextanvändning per
//! chat, och panelen "Usage" (Ctrl+U eller /usage).

use crate::app::{App, post};
use crate::{LimitBar, TokenRow, UsageRow, vm_setup};
use sc_adapters::{discover, parse};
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
    if windows.is_empty() {
        return;
    }
    let saved = Saved {
        windows,
        at: sc_core::now_millis(),
    };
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
                    None if *p == P::Claude => {
                        "No data yet. Run a Claude chat or press Check Claude.".into()
                    }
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

const PATH: &str = r#"export PATH="$HOME/.local/bin:$HOME/.npm-global/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"; "#;
const CLAUDE_PROBE: &str = "Reply with just: ok";

/// Läser kvoten: Codex ur sessionsfilen, agy med `agy usage`, och Claude (bara med
/// `with_claude`) genom en mycket liten Claude-körning.
fn probe(
    t: Option<&RemoteTarget>,
    with_claude: bool,
) -> Result<Vec<(P, Vec<LimitWindow>)>, String> {
    let mut out = Vec::new();
    if let Some(t) = t {
        let claude = if with_claude {
            format!(
                "echo '#claude'; command -v claude >/dev/null && (cd \"$(mktemp -d)\" && claude -p --output-format stream-json --verbose --model haiku --effort low -- '{CLAUDE_PROBE}' 2>/dev/null | grep rate_limit_event | tail -1)\n"
            )
        } else {
            String::new()
        };
        let text = vm_setup::ssh(
            t,
            &format!(
                "{PATH}echo '#codex'; f=$(ls -t \"$HOME\"/.codex/sessions/*/*/*/rollout-*.jsonl 2>/dev/null | head -1); [ -n \"$f\" ] && grep '\"token_count\"' \"$f\" | tail -1\necho '#agy'; command -v agy >/dev/null && agy usage --json 2>/dev/null\n{claude}true"
            ),
        )?;
        let mut section = "";
        let mut parts: std::collections::HashMap<&str, String> = Default::default();
        for line in text.lines() {
            if let Some(name) = line.strip_prefix('#') {
                section = match name {
                    "codex" => "codex",
                    "agy" => "agy",
                    "claude" => "claude",
                    _ => section,
                };
                continue;
            }
            parts.entry(section).or_default().push_str(line);
            parts.entry(section).or_default().push('\n');
        }
        if let Some(text) = parts.get("codex") {
            let limits = parse::codex_token_count(text)
                .into_iter()
                .find_map(|e| match e {
                    sc_core::AgentEvent::Limits { windows } => Some(windows),
                    _ => None,
                });
            out.extend(limits.map(|w| (P::Codex, w)));
        }
        if let Some(text) = parts.get("agy") {
            out.push((P::Antigravity, parse::agy_usage(text)));
        }
        if let Some(text) = parts.get("claude") {
            out.push((P::Claude, parse::claude_limits_line(text.trim())));
        }
        return Ok(out);
    }
    if let Some(w) = parse::codex_latest_limits() {
        out.push((P::Codex, w));
    }
    if let Some(agy) = discover::find("agy")
        && let Some(text) = discover::output(&agy, &["usage", "--json"], 20)
    {
        out.push((P::Antigravity, parse::agy_usage(&text)));
    }
    if with_claude && let Some(claude) = discover::find("claude") {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let mut cmd = std::process::Command::new(&claude.path);
        cmd.args(&claude.prefix_args)
            .args([
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--model",
                "haiku",
                "--effort",
                "low",
                "--",
                CLAUDE_PROBE,
            ])
            .current_dir(dir.path())
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        sc_adapters::process::hide_console(&mut cmd);
        if let Ok(o) = cmd.output() {
            let text = String::from_utf8_lossy(&o.stdout);
            if let Some(line) = text.lines().rev().find(|l| l.contains("rate_limit_event")) {
                out.push((P::Claude, parse::claude_limits_line(line)));
            }
        }
    }
    Ok(out)
}

pub fn refresh(app: &mut App, with_claude: bool) {
    if app.window.get_usage_busy() {
        return;
    }
    let (target, remote) = selected(app);
    app.window.set_usage_busy(true);
    app.window.set_usage_message(
        if with_claude {
            "Checking all agents (Claude uses a tiny request)…"
        } else {
            "Checking Codex and Antigravity…"
        }
        .into(),
    );
    std::thread::spawn(move || {
        let result = probe(remote.as_ref(), with_claude);
        post(move |a| {
            a.window.set_usage_busy(false);
            match result {
                Ok(list) => {
                    for (p, w) in list {
                        save_limits(a, p, &target, w);
                    }
                    a.window.set_usage_message("".into());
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

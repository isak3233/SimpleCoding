//! Startsidan *Projects*: vilka agenter som går att använda, hur mycket kvot de har kvar och
//! vilka som har använts mest.

use crate::app::{App, post};
use crate::{AgentQuotaRow, AgentRankRow, QuotaWindow, usage};
use sc_adapters::{usage::Reading, usage_api};
use sc_core::{LimitWindow, Provider as P, Target};
use slint::{ModelRc, VecModel};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const CARD_MIN_WIDTH: f32 = 290.0;
const CARD_GAP: f32 = 12.0;
/// En äldre avläsning säger inget om kvoten som finns kvar nu.
const STALE_SECS: i64 = 3600;
/// Hur ofta startsidan läser om kvoten.
const PROBE_EVERY: Duration = Duration::from_secs(300);
/// Från och med så här mycket är kvoten slut.
const EXHAUSTED_PERCENT: f64 = 99.5;
/// Så lite kvar räknas som lågt.
const LOW_LEFT: f64 = 15.0;

/// Antalet kort i bredd.
pub fn grid_columns(width: f32) -> usize {
    (((width + CARD_GAP) / (CARD_MIN_WIDTH + CARD_GAP)).floor() as usize).max(1)
}

/// Går agenten att använda?
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Available {
        low: bool,
    },
    /// Slut till `until` (Unix-sekunder), om det går att veta.
    Exhausted {
        until: Option<i64>,
    },
    Unknown,
}

/// Modellspecifika fönster, t.ex. "Week (Opus)", stoppar inte agenten.
pub(crate) fn general(w: &LimitWindow) -> bool {
    !w.name.contains('(')
}

/// Antigravity har en grupp modeller per prefix: "Gemini · Week".
fn group(w: &LimitWindow) -> &str {
    w.name.rsplit_once(" · ").map_or("", |(g, _)| g)
}

fn exhausted(w: &LimitWindow, now: i64) -> bool {
    w.used_percent >= EXHAUSTED_PERCENT && w.resets_at.is_none_or(|at| at > now)
}

/// `saved` är fönstren och när de lästes (s). `failed` betyder att en senare läsning
/// misslyckades. Det som inte säkert går att läsa är okänt, aldrig tillgängligt.
pub fn state(saved: Option<(&[LimitWindow], i64)>, failed: bool, now: i64) -> State {
    let Some((windows, read_at)) = saved else {
        return State::Unknown;
    };
    let windows: Vec<&LimitWindow> = windows.iter().filter(|w| general(w)).collect();
    if windows.is_empty() {
        return State::Unknown;
    }
    let stale = failed || now - read_at > STALE_SECS;
    // Per grupp: blockerad till när alla dess slutna fönster har återställts.
    let mut groups: HashMap<&str, Option<Option<i64>>> = HashMap::new();
    for w in &windows {
        let blocked = groups.entry(group(w)).or_default();
        if exhausted(w, now) {
            *blocked = Some(match (*blocked, w.resets_at) {
                (None, at) => at,
                (Some(Some(a)), Some(b)) => Some(a.max(b)),
                _ => None,
            });
        }
    }
    if groups.values().all(Option::is_some) {
        let until = groups.values().filter_map(|b| (*b).flatten()).min();
        return if until.is_none() && stale {
            State::Unknown
        } else {
            State::Exhausted { until }
        };
    }
    if stale
        || windows
            .iter()
            .any(|w| w.resets_at.is_some_and(|at| at <= now))
    {
        return State::Unknown;
    }
    let low = windows.iter().any(|w| 100.0 - w.used_percent <= LOW_LEFT);
    State::Available { low }
}

/// T.ex. "40 min", "2 h", "2 h 15 min" eller "3 d 4 h". Avrundat uppåt.
pub fn duration(secs: i64) -> String {
    let minutes = (secs.max(0) + 59) / 60;
    let (d, h, m) = (minutes / 1440, minutes % 1440 / 60, minutes % 60);
    match (d, h, m) {
        (0, 0, m) => format!("{} min", m.max(1)),
        (0, h, 0) => format!("{h} h"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, 0, _) => format!("{d} d"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

fn status(state: State, checking: bool, now: i64) -> String {
    match state {
        State::Available { low: false } => "Available".into(),
        State::Available { low: true } => "Available · running low".into(),
        State::Exhausted { until: Some(at) } => format!("Available in {}", duration(at - now)),
        State::Exhausted { until: None } => "Out of quota · reset time unknown".into(),
        State::Unknown if checking => "Checking quota…".into(),
        State::Unknown => "Quota unknown".into(),
    }
}

/// Rubriken över korten och dess färg: "ok", "out" eller "unknown".
pub fn headline(agents: &[(String, State)], now: i64) -> (String, &'static str) {
    if agents.is_empty() {
        return (String::new(), "unknown");
    }
    let ready: Vec<&str> = agents
        .iter()
        .filter(|(_, s)| matches!(s, State::Available { .. }))
        .map(|(n, _)| n.as_str())
        .collect();
    if !ready.is_empty() {
        return (format!("Ready to work: {}", ready.join(", ")), "ok");
    }
    // Radbrytningen får inte skilja talet från enheten.
    let wait = |at: i64| duration(at - now).replace(' ', "\u{a0}");
    let next = agents
        .iter()
        .filter_map(|(n, s)| match s {
            State::Exhausted { until: Some(at) } => Some((*at, n)),
            _ => None,
        })
        .min_by_key(|(at, _)| *at);
    let unknown: Vec<&str> = agents
        .iter()
        .filter(|(_, s)| *s == State::Unknown)
        .map(|(n, _)| n.as_str())
        .collect();
    if unknown.is_empty() {
        let text = match next {
            Some((at, name)) => format!(
                "All agents are out of quota. You can work again in {} ({name})",
                wait(at)
            ),
            None => "All agents are out of quota. The reset time is unknown.".into(),
        };
        return (text, "out");
    }
    let mut text = format!("Quota unknown for {}.", unknown.join(", "));
    if let Some((at, name)) = next {
        text.push_str(&format!(" {name} is available in {}.", wait(at)));
    }
    (text, "unknown")
}

/// Mest använda först. `share` är andelen av den mest använda.
pub fn rank(mut activity: Vec<(P, u64, u64)>) -> Vec<(P, f32, String)> {
    activity.retain(|(_, turns, helpers)| turns + helpers > 0);
    let order = |p: P| P::ALL.iter().position(|x| *x == p);
    activity.sort_by_key(|&(p, t, h)| (std::cmp::Reverse(t + h), order(p)));
    let most = activity.first().map_or(1, |(_, t, h)| t + h) as f32;
    let count = |n: u64, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    activity
        .into_iter()
        .map(|(p, turns, helpers)| {
            let mut value = count(turns, "turn");
            if helpers > 0 {
                value = format!("{value} · {}", count(helpers, "helper run"));
            }
            (p, (turns + helpers) as f32 / most, value)
        })
        .collect()
}

/// En inloggning att visa: en leverantör på en dator, ev. ett extra konto.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Slot {
    /// `Target::key`.
    target: String,
    provider: P,
    account: Option<String>,
}

#[derive(Default)]
struct Probe {
    started: Option<Instant>,
    checking: bool,
    /// När den senaste misslyckade läsningen gjordes (ms).
    failed_at: Option<i64>,
    missing: bool,
}

static PROBES: LazyLock<Mutex<HashMap<Slot, Probe>>> = LazyLock::new(Default::default);

/// Alla inloggningar med sina namn, i den ordning de visas.
fn slots(app: &App) -> Vec<(Slot, String)> {
    if app.config.awaiting_first_provider {
        return Vec::new();
    }
    let enabled = app.config.enabled_providers();
    let mut out = Vec::new();
    for (target, _) in usage::targets(app) {
        let key = target.key();
        let (name, suffix) = match &target {
            Target::Local => (None, String::new()),
            Target::Remote { name } => (Some(name.clone()), format!(" · {name}")),
        };
        for &provider in &enabled {
            let slot = Slot {
                target: key.clone(),
                provider,
                account: None,
            };
            out.push((
                slot,
                format!("{}{suffix}", app.config.default_label(provider)),
            ));
            for acc in &app.config.accounts {
                if acc.provider == provider && acc.target == name {
                    let slot = Slot {
                        target: key.clone(),
                        provider,
                        account: Some(acc.id.clone()),
                    };
                    let label = format!("{} · {}{suffix}", provider.label(), acc.label);
                    out.push((slot, label));
                }
            }
        }
    }
    out
}

fn target(app: &App, slot: &Slot) -> Target {
    usage::targets(app)
        .into_iter()
        .map(|(t, _)| t)
        .find(|t| t.key() == slot.target)
        .unwrap_or(Target::Local)
}

fn windows_of(state: State, saved: &[LimitWindow], stale: bool, now: i64) -> Vec<QuotaWindow> {
    let row = |name: &str, left: Option<f64>| QuotaWindow {
        name: name.into(),
        left: left.map_or(-1.0, |l| (l / 100.0) as f32),
        label: left
            .map_or_else(|| "unknown".into(), |l| format!("{l:.0}% left"))
            .into(),
    };
    let shown: Vec<&LimitWindow> = saved.iter().filter(|w| general(w)).collect();
    if shown.is_empty() {
        return vec![row("5 hours", None), row("Week", None)];
    }
    shown
        .into_iter()
        .map(|w| {
            let passed = w.resets_at.is_some_and(|at| at <= now);
            // Ett slutet fönster gäller tills det återställs, även i en gammal avläsning.
            let known = match state {
                State::Unknown => false,
                State::Exhausted { .. } if stale => exhausted(w, now),
                _ => !passed,
            };
            row(&w.name, known.then(|| (100.0 - w.used_percent).max(0.0)))
        })
        .collect()
}

/// Sätter startsidans kvotkort och rangordning från det som är sparat.
pub fn show(app: &App) {
    let now = sc_core::now();
    let mut agents = Vec::new();
    let mut rows = Vec::new();
    let mut max_windows = 0;
    {
        let probes = PROBES.lock().unwrap();
        for (slot, name) in slots(app) {
            let probe = probes.get(&slot);
            if probe.is_some_and(|p| p.missing) {
                continue;
            }
            let saved = usage::limits(
                app,
                slot.provider,
                &target(app, &slot),
                slot.account.as_deref(),
            );
            let failed = probe
                .and_then(|p| p.failed_at)
                .is_some_and(|at| saved.as_ref().is_none_or(|s| at > s.at));
            let read = saved.as_ref().map(|s| (s.windows.as_slice(), s.at / 1000));
            let state = state(read, failed, now);
            let stale = failed || read.is_some_and(|(_, at)| now - at > STALE_SECS);
            let windows = windows_of(state, read.map_or(&[], |r| r.0), stale, now);
            max_windows = max_windows.max(windows.len());
            rows.push(AgentQuotaRow {
                name: name.as_str().into(),
                state: match state {
                    State::Available { low: false } => "ok",
                    State::Available { low: true } => "low",
                    State::Exhausted { .. } => "out",
                    State::Unknown => "unknown",
                }
                .into(),
                status: status(state, probe.is_some_and(|p| p.checking), now).into(),
                windows: ModelRc::new(VecModel::from(windows)),
            });
            agents.push((name, state));
        }
    }
    let (text, level) = headline(&agents, now);
    let w = &app.window;
    w.set_agent_headline(text.into());
    w.set_agent_headline_state(level.into());
    w.set_agent_max_windows(max_windows as i32);
    w.set_agent_quotas(ModelRc::new(VecModel::from(rows)));
    let days = i64::from(w.get_rank_days());
    let since = sc_core::now_millis() - days * 86_400_000;
    let ranking: Vec<AgentRankRow> =
        rank(app.store.agent_activity_since(since).unwrap_or_default())
            .into_iter()
            .map(|(provider, share, value)| AgentRankRow {
                name: provider.label().into(),
                share,
                value: value.into(),
            })
            .collect();
    w.set_agent_rank(ModelRc::new(VecModel::from(ranking)));
}

/// Startsidan visas.
fn visible(app: &App) -> bool {
    !app.window.get_has_chat() && app.window.get_home_project_id().is_empty()
}

/// Håller sidan aktuell medan den visas.
pub fn tick(app: &mut App) {
    if visible(app) {
        probe(app, false);
    }
}

fn apply(app: &mut App, slot: Slot, reading: Reading) {
    {
        let mut probes = PROBES.lock().unwrap();
        let probe = probes.entry(slot.clone()).or_default();
        probe.checking = false;
        probe.missing = matches!(&reading.result, Err(e) if e.ends_with("is not installed."));
        probe.failed_at = reading.result.is_err().then(sc_core::now_millis);
    }
    if let Ok(windows) = reading.result {
        usage::save_limits_at(
            app,
            slot.provider,
            &target(app, &slot),
            slot.account.as_deref(),
            windows,
            reading.at.saturating_mul(1000),
        );
    }
    show(app);
    app.show_footer();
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

fn queryable(provider: P, account: &str) -> bool {
    sc_core::config::account_dir(&sc_core::data_dir(), provider, account)
        .is_some_and(|dir| can_query(provider, &dir, cfg!(target_os = "macos")))
}

/// Extra konton har bara leverantörens API att fråga, och bara på den här datorn.
pub(crate) fn read_account(provider: P, account: &str) -> Reading {
    let dir = sc_core::config::account_dir(&sc_core::data_dir(), provider, account);
    let windows = dir.and_then(|dir| match provider {
        P::Claude => usage_api::claude_in(Some(&dir)),
        P::Codex => usage_api::codex_in(Some(&dir)),
        P::Antigravity => None,
    });
    match windows {
        Some(windows) => Reading {
            provider,
            at: sc_core::now(),
            result: Ok(windows),
        },
        None => sc_adapters::usage::failed(provider, sc_core::now()),
    }
}

/// Läser kvoten i bakgrunden för det som inte nyss har lästs, eller allt med `force`.
pub fn probe(app: &mut App, force: bool) {
    let mut defaults: HashMap<String, Vec<P>> = HashMap::new();
    let mut accounts = Vec::new();
    {
        let mut probes = PROBES.lock().unwrap();
        for (slot, _) in slots(app) {
            // Extra konton på en VM går inte att fråga; de uppdateras av sina chattar.
            if slot.account.is_some() && slot.target != Target::Local.key() {
                continue;
            }
            // No attempt, so no failure that would hide what a chat has reported.
            if slot
                .account
                .as_deref()
                .is_some_and(|account| !queryable(slot.provider, account))
            {
                continue;
            }
            let probe = probes.entry(slot.clone()).or_default();
            if probe.checking
                || (!force && probe.started.is_some_and(|at| at.elapsed() < PROBE_EVERY))
            {
                continue;
            }
            probe.started = Some(Instant::now());
            probe.checking = true;
            match slot.account {
                None => defaults.entry(slot.target).or_default().push(slot.provider),
                Some(_) => accounts.push(slot),
            }
        }
    }
    for (target, remote) in usage::targets(app) {
        let key = target.key();
        let Some(providers) = defaults.remove(&key) else {
            continue;
        };
        std::thread::spawn(move || {
            let mut left = providers.clone();
            let found = |reading: Reading, left: &mut Vec<P>| {
                left.retain(|p| *p != reading.provider);
                let slot = Slot {
                    target: key.clone(),
                    provider: reading.provider,
                    account: None,
                };
                post(move |a| apply(a, slot, reading));
            };
            // Ett fel för hela datorn (t.ex. ingen SSH) ger okänd kvot för resten.
            let _ = usage::probe(remote.as_ref(), &providers, |r| found(r, &mut left));
            for provider in left.clone() {
                let reading = sc_adapters::usage::failed(provider, sc_core::now());
                found(reading, &mut left);
            }
        });
    }
    for slot in accounts {
        std::thread::spawn(move || {
            let account = slot.account.clone().unwrap_or_default();
            let reading = read_account(slot.provider, &account);
            post(move |a| apply(a, slot, reading));
        });
    }
    show(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn window(name: &str, used: f64, resets_in: Option<i64>) -> LimitWindow {
        LimitWindow {
            name: name.into(),
            used_percent: used,
            resets_at: resets_in.map(|s| NOW + s),
        }
    }

    fn read(windows: &[LimitWindow]) -> State {
        state(Some((windows, NOW - 60)), false, NOW)
    }

    #[test]
    fn columns_follow_the_width() {
        assert_eq!(grid_columns(0.0), 1);
        assert_eq!(grid_columns(500.0), 1);
        assert_eq!(grid_columns(592.0), 2);
        assert_eq!(grid_columns(900.0), 3);
        assert_eq!(grid_columns(1500.0), 5);
    }

    #[test]
    fn a_full_window_blocks_until_the_last_one_resets() {
        let windows = [
            window("5 hours", 100.0, Some(3600)),
            window("Week", 100.0, Some(7200)),
        ];
        assert_eq!(
            read(&windows),
            State::Exhausted {
                until: Some(NOW + 7200)
            }
        );
        let one = [
            window("5 hours", 100.0, Some(3600)),
            window("Week", 90.0, Some(7200)),
        ];
        assert_eq!(
            read(&one),
            State::Exhausted {
                until: Some(NOW + 3600)
            }
        );
    }

    #[test]
    fn model_windows_and_other_groups_do_not_block() {
        let scoped = [
            window("5 hours", 10.0, Some(60)),
            window("Week (Opus)", 100.0, Some(60)),
        ];
        assert_eq!(read(&scoped), State::Available { low: false });
        let groups = [
            window("Gemini · Week", 100.0, Some(60)),
            window("Claude/GPT · Week", 90.0, Some(60)),
        ];
        assert_eq!(read(&groups), State::Available { low: true });
    }

    #[test]
    fn what_cannot_be_read_is_unknown() {
        let ok = [window("5 hours", 10.0, Some(3600))];
        assert_eq!(state(None, false, NOW), State::Unknown);
        assert_eq!(state(Some((&ok, NOW)), true, NOW), State::Unknown);
        assert_eq!(state(Some((&ok, NOW - 7200)), false, NOW), State::Unknown);
        // Fönstret har återställts sedan avläsningen.
        assert_eq!(read(&[window("5 hours", 100.0, Some(-1))]), State::Unknown);
        // En gammal avläsning av slut kvot gäller tills den återställs.
        let out = [window("Week", 100.0, Some(3600))];
        assert_eq!(
            state(Some((&out, NOW - 86_400)), true, NOW),
            State::Exhausted {
                until: Some(NOW + 3600)
            }
        );
    }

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

    #[test]
    fn durations_are_short() {
        assert_eq!(duration(30), "1 min");
        assert_eq!(duration(7200), "2 h");
        assert_eq!(duration(7199), "2 h");
        assert_eq!(duration(8100), "2 h 15 min");
        assert_eq!(duration(3 * 86_400 + 4 * 3600), "3 d 4 h");
    }

    #[test]
    fn the_headline_says_when_work_can_start_again() {
        let out = |s| State::Exhausted {
            until: Some(NOW + s),
        };
        let agents = |a, b| [("Claude".to_string(), a), ("Codex".to_string(), b)];
        assert_eq!(
            headline(&agents(out(7200), out(9000)), NOW),
            (
                "All agents are out of quota. You can work again in 2\u{a0}h (Claude)".into(),
                "out"
            )
        );
        assert_eq!(
            headline(&agents(out(7200), State::Available { low: true }), NOW),
            ("Ready to work: Codex".into(), "ok")
        );
        assert_eq!(
            headline(&agents(out(7200), State::Unknown), NOW),
            (
                "Quota unknown for Codex. Claude is available in 2\u{a0}h.".into(),
                "unknown"
            )
        );
        assert_eq!(headline(&[], NOW).0, "");
    }

    #[test]
    fn agents_are_ranked_by_turns_and_helper_runs() {
        let rows = rank(vec![
            (P::Claude, 2, 0),
            (P::Codex, 1, 3),
            (P::Antigravity, 0, 0),
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], (P::Codex, 1.0, "1 turn · 3 helper runs".into()));
        assert_eq!(rows[1], (P::Claude, 0.5, "2 turns".into()));
    }
}

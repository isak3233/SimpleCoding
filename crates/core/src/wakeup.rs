//! Hjälpfunktioner för schemalagd återupptagning (`resume_later` och kvotsäkerhetsnätet).

use crate::{LimitWindow, Provider};
use chrono::{DateTime, Utc};

/// Längsta tillåtna tid framåt för en schemalagd väckning (8 dygn).
pub const MAX_WAKEUP_SECS: i64 = 8 * 86_400;

/// Marginal efter ett kvotfönsters återställningstid innan chatten väcks.
pub const QUOTA_RESUME_BUFFER_SECS: i64 = 60;

/// Gräns (i procent använd kvot) för att ett kvotfönster ska räknas som slut.
pub const EXHAUSTED_PERCENT: f64 = 95.0;

/// Högst så många automatiska återupptagningar i rad får sluta i kvotfel.
pub const MAX_CONSECUTIVE_AUTO_QUOTA: u32 = 3;

/// Högst så många misslyckade startförsök innan en väckning ges upp och felrapporteras.
pub const MAX_START_ATTEMPTS: u32 = 5;

/// En övertagen (`claimed`) väckning äldre än detta antas tillhöra en kraschad process.
pub const STALE_CLAIM_SECS: i64 = 60;

/// Standardanteckning när säkerhetsnätet schemalägger en väckning efter kvotfel.
pub const QUOTA_SAFETY_NOTE: &str = "Your previous turn stopped because quota was exhausted. \
    The quota window has now reset. Check the current state of the work (files, git status, \
    and any helper tasks) and continue where you stopped.";

/// Rubriken före agentens egen anteckning när säkerhetsnätet flyttat dess väckning.
pub const AGENT_NOTE_HEADER: &str = "Previous handover note:";

/// Pauser före de nya kvotavläsningarna när ingen återställningstid är känd.
pub const QUOTA_PROBE_DELAYS: [i64; 4] = [60, 300, 900, 3600];

/// Så länge har en pågående kvotavläsning på sig innan en annan får göra om den.
pub const QUOTA_PROBE_LEASE_SECS: i64 = 120;

/// De kvotfönster som gäller en chat med `model`. Antigravity har fönster per modellgrupp
/// (okänd modell är Gemini), och Claudes modellfönster, t.ex. "Week (Opus)", gäller bara
/// den modellen.
pub fn relevant_windows(
    windows: &[LimitWindow],
    provider: Provider,
    model: Option<&str>,
) -> Vec<LimitWindow> {
    let model = model.unwrap_or_default().to_lowercase();
    let other_models = model.contains("claude") || model.contains("gpt");
    windows
        .iter()
        .filter(|w| match provider {
            Provider::Antigravity => w
                .name
                .split_once(" · ")
                .is_none_or(|(group, _)| group.to_lowercase().contains("gemini") != other_models),
            Provider::Claude => w
                .name
                .split_once('(')
                .and_then(|(_, scope)| scope.split(')').next())
                .is_none_or(|scope| {
                    let first = scope.split_whitespace().next().unwrap_or_default();
                    model.contains(&first.to_lowercase())
                }),
            Provider::Codex => true,
        })
        .cloned()
        .collect()
}

/// Klockslaget i lokal tid, med datum om det är ett dygn bort eller mer.
pub fn format_clock(unix_secs: i64, now_secs: i64) -> String {
    let pattern = if unix_secs - now_secs >= 86_400 {
        "%b %-d %H:%M"
    } else {
        "%H:%M"
    };
    crate::message_time::local(unix_secs)
        .map(|dt| dt.format(pattern).to_string())
        .or_else(|| {
            DateTime::<Utc>::from_timestamp_secs(unix_secs).map(|dt| dt.format(pattern).to_string())
        })
        .unwrap_or_else(|| unix_secs.to_string())
}

/// Väntetid i sekunder före nästa startförsök efter misslyckad väckning.
pub fn retry_backoff_secs(prior_attempts: u32) -> i64 {
    match prior_attempts {
        0 => 60,
        1 => 120,
        2 => 300,
        3 => 600,
        _ => 900,
    }
}

/// Lokal tid med UTC-förskjutning, t.ex. `"2026-12-25 22:46 +01:00"`.
pub fn format_local_datetime(unix_secs: i64) -> String {
    if let Some(dt) = crate::message_time::local(unix_secs) {
        return dt.format("%Y-%m-%d %H:%M %:z").to_string();
    }
    DateTime::<Utc>::from_timestamp_secs(unix_secs)
        .map(|dt| dt.format("%Y-%m-%d %H:%M +00:00").to_string())
        .unwrap_or_else(|| unix_secs.to_string())
}

/// Relativ tid framåt, t.ex. `"in 4h 0m"`, `"in 45m"`, `"in 2d 3h"` eller `"now"`.
pub fn format_relative(target_secs: i64, now_secs: i64) -> String {
    let diff = target_secs - now_secs;
    if diff <= 0 {
        return "now".into();
    }
    if diff < 60 {
        return format!("in {diff}s");
    }
    let total_mins = diff / 60;
    let d = total_mins / (24 * 60);
    let h = (total_mins % (24 * 60)) / 60;
    let m = total_mins % 60;
    if d > 0 {
        format!("in {d}d {h}h")
    } else if h > 0 {
        format!("in {h}h {m}m")
    } else {
        format!("in {m}m")
    }
}

/// Formaterar återställningstid för ett kvotfönster, t.ex.
/// `"resets 2026-12-25 22:46 +01:00, in 4h 0m"`.
pub fn format_reset(resets_at: i64, now_secs: i64) -> String {
    format!(
        "resets {}, {}",
        format_local_datetime(resets_at),
        format_relative(resets_at, now_secs)
    )
}

/// Tolkar en RFC 3339-tidsstämpel (med tidszon eller `Z`) till Unix-sekunder.
pub fn parse_rfc3339(s: &str) -> Result<i64, String> {
    DateTime::parse_from_rfc3339(s.trim())
        .map(|dt| dt.timestamp())
        .map_err(|e| format!("Invalid RFC3339 timestamp {s:?}: {e}"))
}

/// Hittar senaste framtida återställningstid bland uttömda kvotfönster (`>= 95%`),
/// och returnerar `(reset_at, wake_at)` där `wake_at = reset_at + 60s`.
/// Returnerar `None` om ingen framtida tid finns eller om den ligger mer än 8 dygn bort.
pub fn quota_resume_at(windows: &[LimitWindow], now: i64) -> Option<(i64, i64)> {
    let reset = windows
        .iter()
        .filter(|w| w.used_percent >= EXHAUSTED_PERCENT)
        .filter_map(|w| w.resets_at)
        .filter(|&ts| ts > now)
        .max()?;
    let wake_at = reset.saturating_add(QUOTA_RESUME_BUFFER_SECS);
    (wake_at <= now.saturating_add(MAX_WAKEUP_SECS)).then_some((reset, wake_at))
}

/// Så börjar prompten för en väckning.
pub const RESUME_PREFIX: &str = "[Automatic resume]";

/// Prompten som skickas när en schemalagd väckning startar en ny tur.
pub fn resume_prompt(note: &str) -> String {
    format!(
        "{RESUME_PREFIX} This chat was automatically resumed as scheduled.\n\n\
         Handover note:\n{note}"
    )
}

/// Utfall av kvotsäkerhetsnätet för användar synlig text i chatten.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaResumeOutcome {
    /// Schemalagd automatisk fortsättning (ny eller befintlig agentväckning).
    Scheduled(i64),
    /// "Continue when usage resets" är av. Tiden då den hade fortsatt, om den är känd.
    Off(Option<i64>),
    /// Ingen återställningstid än: kvoten läses av igen vid den här tiden.
    Retrying(i64),
    /// Stoppad efter max antal på varandra följande automatiska kvotfel.
    LoopLimitReached,
    /// Ingen giltig återställningstid inom 8 dygn hittades.
    NoResetTime,
}

/// Kort engelsk mening att lägga till i chattens kvotmeddelande.
pub fn quota_notice(outcome: QuotaResumeOutcome, now: i64) -> String {
    match outcome {
        QuotaResumeOutcome::Scheduled(wake_at) if wake_at <= now => {
            "Continuing automatically now.".into()
        }
        QuotaResumeOutcome::Scheduled(wake_at) => format!(
            "Will continue automatically at {} ({}).",
            format_clock(wake_at, now),
            format_relative(wake_at, now)
        ),
        QuotaResumeOutcome::Off(Some(wake_at)) => format!(
            "Turn on \"Continue when usage resets\" to continue automatically at {}.",
            format_clock(wake_at, now)
        ),
        QuotaResumeOutcome::Off(None) => {
            "Turn on \"Continue when usage resets\" to continue automatically when usage resets."
                .into()
        }
        QuotaResumeOutcome::Retrying(at) if at <= now => {
            "No reset time is known yet. Checking usage now.".into()
        }
        QuotaResumeOutcome::Retrying(at) => format!(
            "No reset time is known yet. Checking usage again {}.",
            format_relative(at, now)
        ),
        QuotaResumeOutcome::LoopLimitReached => format!(
            "Will not continue automatically (stopped after {MAX_CONSECUTIVE_AUTO_QUOTA} consecutive quota errors)."
        ),
        QuotaResumeOutcome::NoResetTime => {
            "Will not continue automatically (no reset time within 8 days is known).".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_and_reset_formatting() {
        let now = 1_798_220_760; // 2026-12-25 18:46 +01:00
        assert_eq!(format_relative(now, now), "now");
        assert_eq!(format_relative(now - 5, now), "now");
        assert_eq!(format_relative(now + 45, now), "in 45s");
        assert_eq!(format_relative(now + 15 * 60, now), "in 15m");
        assert_eq!(format_relative(now + 4 * 3600, now), "in 4h 0m");
        assert_eq!(format_relative(now + 4 * 3600 + 300, now), "in 4h 5m");
        assert_eq!(
            format_relative(now + 2 * 86_400 + 3 * 3600, now),
            "in 2d 3h"
        );

        let reset = format_reset(now + 4 * 3600, now);
        assert!(reset.starts_with("resets "), "{reset}");
        assert!(reset.ends_with(", in 4h 0m"), "{reset}");
        // Innehåller alltid UTC-förskjutning (+HH:MM eller -HH:MM).
        assert!(
            reset.contains('+') || reset.contains(" -"),
            "expected UTC offset in {reset}"
        );
    }

    #[test]
    fn rfc3339_parsing() {
        assert_eq!(
            parse_rfc3339("2026-12-25T22:46:00+01:00").unwrap(),
            1_798_235_160
        );
        assert_eq!(
            parse_rfc3339("2026-12-25T21:46:00Z").unwrap(),
            1_798_235_160
        );
        assert!(parse_rfc3339("not-a-time").is_err());
        assert!(parse_rfc3339("2026-12-25 22:46:00").is_err());
    }

    #[test]
    fn quota_resume_picks_latest_exhausted_window_within_limit() {
        let now = 1_700_000_000;
        let w = |name: &str, used: f64, resets_at: Option<i64>| LimitWindow {
            name: name.into(),
            used_percent: used,
            resets_at,
        };

        // Endast uttömda (>= 95%) räknas.
        let windows = vec![
            w("5 hours", 96.0, Some(now + 3600)),
            w("Week", 40.0, Some(now + 5 * 86_400)),
        ];
        assert_eq!(
            quota_resume_at(&windows, now),
            Some((now + 3600, now + 3660))
        );

        // Flera uttömda -> senaste återställningen.
        let both = vec![
            w("5 hours", 100.0, Some(now + 3600)),
            w("Week", 95.0, Some(now + 3 * 86_400)),
        ];
        assert_eq!(
            quota_resume_at(&both, now),
            Some((now + 3 * 86_400, now + 3 * 86_400 + 60))
        );

        // Ingen uttömd, eller saknar återställningstid, eller i det förflutna -> None.
        assert_eq!(
            quota_resume_at(&[w("5 hours", 80.0, Some(now + 3600))], now),
            None
        );
        assert_eq!(quota_resume_at(&[w("5 hours", 100.0, None)], now), None);
        assert_eq!(
            quota_resume_at(&[w("5 hours", 100.0, Some(now - 10))], now),
            None
        );

        // Över 8 dygn bort -> None.
        assert_eq!(
            quota_resume_at(&[w("Week", 100.0, Some(now + MAX_WAKEUP_SECS))], now),
            None
        );
        assert_eq!(
            quota_resume_at(&[w("Week", 100.0, Some(now + MAX_WAKEUP_SECS - 60))], now),
            Some((now + MAX_WAKEUP_SECS - 60, now + MAX_WAKEUP_SECS))
        );
    }

    #[test]
    fn only_the_chats_model_windows_count() {
        let w = |name: &str| LimitWindow {
            name: name.into(),
            used_percent: 100.0,
            resets_at: Some(1),
        };
        let names = |windows: &[LimitWindow], provider, model| -> Vec<String> {
            relevant_windows(windows, provider, model)
                .into_iter()
                .map(|w| w.name)
                .collect()
        };
        let agy = [
            w("Gemini · 5 hours"),
            w("Gemini · Week"),
            w("Claude and GPT · Week"),
        ];
        for model in [None, Some("default"), Some("gemini-4-neon-high")] {
            assert_eq!(
                names(&agy, Provider::Antigravity, model),
                ["Gemini · 5 hours", "Gemini · Week"]
            );
        }
        for model in [Some("claude-opus-5-6-thinking"), Some("gpt-oss-120b")] {
            assert_eq!(
                names(&agy, Provider::Antigravity, model),
                ["Claude and GPT · Week"]
            );
        }
        let claude = [
            w("5 hours"),
            w("Week"),
            w("Week (Opus)"),
            w("Week (Sonnet)"),
        ];
        for model in [None, Some("haiku")] {
            assert_eq!(names(&claude, Provider::Claude, model), ["5 hours", "Week"]);
        }
        assert_eq!(
            names(&claude, Provider::Claude, Some("claude-opus-5-6")),
            ["5 hours", "Week", "Week (Opus)"]
        );
        assert_eq!(
            names(&claude, Provider::Claude, Some("sonnet")),
            ["5 hours", "Week", "Week (Sonnet)"]
        );
    }

    #[test]
    fn notices_say_when_or_how_to_turn_it_on() {
        let now = 1_700_000_000;
        let on = quota_notice(QuotaResumeOutcome::Scheduled(now + 3660), now);
        assert!(
            on.starts_with("Will continue automatically at ") && on.ends_with("(in 1h 1m)."),
            "{on}"
        );
        let off = quota_notice(QuotaResumeOutcome::Off(Some(now + 3660)), now);
        assert_eq!(
            off,
            format!(
                "Turn on \"Continue when usage resets\" to continue automatically at {}.",
                format_clock(now + 3660, now)
            )
        );
        assert_eq!(format_clock(now + 3660, now).len(), 5);
        assert!(format_clock(now + 3 * 86_400, now).len() > 5);
    }

    #[test]
    fn backoff_increases_and_caps() {
        assert_eq!(retry_backoff_secs(0), 60);
        assert_eq!(retry_backoff_secs(1), 120);
        assert_eq!(retry_backoff_secs(2), 300);
        assert_eq!(retry_backoff_secs(3), 600);
        assert_eq!(retry_backoff_secs(4), 900);
        assert_eq!(retry_backoff_secs(20), 900);
    }
}

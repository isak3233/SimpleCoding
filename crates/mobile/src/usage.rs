use crate::{Phone, UsageBar, UsageCard};
use sc_core::{LimitWindow, protocol::ProviderUsage};
use slint::{ModelRc, VecModel};

pub const UPDATE: &str = "Update the VM's agent service to see usage";

fn tokens(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{:.0}k", n as f64 / 1000.),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

pub fn context(used: u64, window: u64) -> String {
    match (used, window) {
        (0, _) => String::new(),
        (_, 0) => format!("Context {}", tokens(used)),
        _ => format!("Context {} / {}", tokens(used), tokens(window)),
    }
}

pub fn short(windows: &[LimitWindow]) -> String {
    windows
        .iter()
        .take(3)
        .map(|w| format!("{} {:.0}%", w.name.replace("5 hours", "5h"), w.used_percent))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn reset(at: Option<i64>, now: i64) -> String {
    let Some(at) = at else { return String::new() };
    let s = at - now;
    match s {
        ..=0 => "resets now".into(),
        1..60 => "resets in <1 min".into(),
        60..3600 => format!("resets in {} min", s / 60),
        3600..86400 => format!("resets in {} h {} min", s / 3600, s % 3600 / 60),
        _ => format!("resets in {} d {} h", s / 86400, s % 86400 / 3600),
    }
}

pub fn show(w: &Phone, providers: &[ProviderUsage]) {
    let now = sc_core::now();
    let cards = providers
        .iter()
        .map(|p| {
            let age = match now - p.checked_at {
                _ if p.checked_at == 0 => "Never checked".into(),
                ..60 => "Checked just now".into(),
                60..3600 => format!("Checked {} min ago", (now - p.checked_at) / 60),
                3600..86400 => format!("Checked {} h ago", (now - p.checked_at) / 3600),
                s => format!("Checked {} d ago", s / 86400),
            };
            let bars = p
                .windows
                .iter()
                .map(|b| UsageBar {
                    name: b.name.replace("5 hours", "5h").into(),
                    percent: b.used_percent.round() as i32,
                    reset: reset(b.resets_at, now).into(),
                })
                .collect::<Vec<_>>();
            let t = &p.tokens_7d;
            let cost = t
                .cost_usd
                .map(|c| format!("  ·  ${c:.2}"))
                .unwrap_or_default();
            UsageCard {
                name: p.provider.label().into(),
                checked: age.into(),
                bars: ModelRc::new(VecModel::from(bars)),
                totals: format!("{} in  ·  {} out{cost}", tokens(t.input), tokens(t.output)).into(),
                error: p.error.as_deref().unwrap_or_default().into(),
            }
        })
        .collect::<Vec<_>>();
    w.set_usage_cards(ModelRc::new(VecModel::from(cards)));
}

use crate::{Phone, UsageBar, UsageCard};
use sc_core::{LimitWindow, Provider, protocol::ProviderUsage};
use slint::{Model, ModelRc, VecModel};

pub const UPDATE: &str = "Update the VM's agent service to see usage";
const CHECKING: &str = "Checking…";
const NEVER: &str = "Never checked";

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

/// Slutar vänta: korten står kvar, men inget kontrolleras längre.
pub fn stop(w: &Phone) {
    w.set_usage_busy(false);
    let cards = w.get_usage_cards();
    for i in 0..cards.row_count() {
        if let Some(mut card) = cards.row_data(i)
            && card.checked == CHECKING
        {
            card.checked = NEVER.into();
            cards.set_row_data(i, card);
        }
    }
}

pub fn show(w: &Phone, providers: &[ProviderUsage], pending: &[Provider]) {
    let now = sc_core::now();
    let cards = providers
        .iter()
        .map(|p| {
            let age = match now - p.checked_at {
                _ if p.checked_at == 0 && pending.contains(&p.provider) => CHECKING.into(),
                _ if p.checked_at == 0 => NEVER.into(),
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

#[cfg(test)]
mod tests {
    use crate::{App, Settings, chat::Chat, network, session};
    use sc_core::protocol::{ClientMsg, ServerMsg, SessionInfo};
    use sc_core::{AgentEvent, LimitWindow, Provider, protocol::ProviderUsage};

    fn window(used: f64) -> Vec<LimitWindow> {
        vec![LimitWindow {
            name: "5 hours".into(),
            used_percent: used,
            resets_at: None,
        }]
    }

    fn chat(account: Option<&str>) -> SessionInfo {
        let mut s = session("/repo", 0, "", false);
        s.account = account.map(Into::into);
        s
    }

    #[test]
    fn quota_stays_with_its_account() {
        slint::platform::set_platform(Box::new(crate::screenshot::Headless)).unwrap();
        let w = crate::Phone::new().unwrap();
        w.set_online(true);
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (link, mut rx) = network::Link::test(&runtime);
        let (tx, updates) = std::sync::mpsc::channel();
        let mut a = App::new(Settings::default(), dir.path().join("s.json"), runtime);
        a.link = Some(link);
        a.link.as_mut().unwrap().updates = updates;

        let usual = chat(None);
        let work = chat(Some("work"));
        let other = chat(Some("other"));
        a.daemon = vec![usual.clone(), work.clone(), other.clone()];
        let receive = |a: &mut App, msg| {
            tx.send(network::Update::Data(msg)).unwrap();
            a.poll(&w);
        };
        let limits = |info: &SessionInfo, used| ServerMsg::Event {
            at: 0,
            session_id: info.session_id,
            seq: 1,
            event: AgentEvent::Limits {
                windows: window(used),
            },
        };
        let open = |a: &mut App, info: &SessionInfo| {
            a.open(&w, Chat::new(info.clone(), None, None));
            a.chat.as_ref().unwrap().quota.clone()
        };

        // The VM's reading is the usual login's, not an extra account's.
        receive(
            &mut a,
            ServerMsg::Usage {
                providers: vec![ProviderUsage {
                    provider: Provider::Claude,
                    windows: window(10.),
                    checked_at: 1,
                    tokens_7d: Default::default(),
                    error: None,
                    account: None,
                }],
                pending: vec![],
            },
        );
        assert_eq!(open(&mut a, &work), "");
        receive(&mut a, limits(&work, 80.));
        assert_eq!(a.chat.as_ref().unwrap().quota, "5h 80%");
        assert_eq!(open(&mut a, &usual), "5h 10%");
        assert_eq!(open(&mut a, &other), "");
        assert_eq!(open(&mut a, &work), "5h 80%");

        // The chat is moved to another account while it is open.
        let mut moved = work.clone();
        moved.account = Some("other".into());
        receive(
            &mut a,
            ServerMsg::Sessions {
                can_create_chat: false,
                deleted: vec![],
                sessions: vec![usual.clone(), moved.clone(), other],
            },
        );
        assert_eq!(a.chat.as_ref().unwrap().quota, "");

        // A message keeps the chat on its account.
        while rx.try_recv().is_ok() {}
        a.chat.as_mut().unwrap().info.running = false;
        w.set_running(false);
        a.send_text(&w, "Go on".into()).unwrap();
        let sent = std::iter::from_fn(|| rx.try_recv().ok())
            .find_map(|m| match m {
                ClientMsg::Start { run } => Some(run),
                _ => None,
            })
            .expect("start");
        assert_eq!(sent.account.as_deref(), Some("other"));

        // A computer's chat does not borrow the VM's quota.
        a.computers.current = Some(uuid::Uuid::new_v4());
        assert_eq!(open(&mut a, &usual), "");
    }
}

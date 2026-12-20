use super::{Daemon, EventLog};
use sc_core::{
    AgentEvent, LimitWindow, Provider,
    protocol::{ProviderUsage, ServerMsg},
};
use std::{sync::Arc, time::Duration};

impl EventLog {
    fn remembered(&self, provider: Provider) -> anyhow::Result<ProviderUsage> {
        let mut usage = ProviderUsage {
            provider,
            windows: vec![],
            checked_at: 0,
            tokens_7d: Default::default(),
            error: None,
        };
        // The partial index only contains usage and limits, including side runs
        // which deliberately have no entry in the chat list.
        let mut stmt = self.0.prepare(
            "SELECT created_at, json FROM events WHERE usage_provider=?1 AND created_at>0
             ORDER BY created_at DESC, rowid DESC",
        )?;
        let mut rows = stmt.query([provider.id()])?;
        let cutoff = sc_core::now() - 7 * 86400;
        while let Some(row) = rows.next()? {
            let at = row.get(0)?;
            if at < cutoff && usage.checked_at != 0 {
                break;
            }
            let ServerMsg::Event { event, .. } = serde_json::from_str(row.get_ref(1)?.as_str()?)?
            else {
                continue;
            };
            match event {
                AgentEvent::Limits { windows } if usage.checked_at == 0 && !windows.is_empty() => {
                    usage.windows = windows;
                    usage.checked_at = at;
                }
                AgentEvent::Usage {
                    input_tokens,
                    output_tokens,
                    cost_usd,
                } if at >= cutoff => {
                    let totals = &mut usage.tokens_7d;
                    totals.input += input_tokens;
                    totals.output += output_tokens;
                    if let Some(cost) = cost_usd {
                        *totals.cost_usd.get_or_insert(0.) += cost;
                    }
                }
                _ => {}
            }
        }
        Ok(usage)
    }

    pub(super) fn usage(
        &self,
        fresh: &[(Provider, Vec<LimitWindow>)],
        check_claude: bool,
        failure: Option<&str>,
    ) -> anyhow::Result<Vec<ProviderUsage>> {
        Provider::ALL
            .into_iter()
            .map(|provider| {
                let mut item = self.remembered(provider)?;
                if let Some((_, windows)) =
                    fresh.iter().find(|(p, w)| *p == provider && !w.is_empty())
                {
                    item.windows.clone_from(windows);
                    item.checked_at = sc_core::now();
                } else if provider != Provider::Claude || check_claude {
                    item.error = Some(failure.unwrap_or("Could not refresh quota.").into());
                }
                Ok(item)
            })
            .collect()
    }
}

pub(super) async fn request(daemon: Arc<Daemon>, check_claude: bool) -> ServerMsg {
    let probe = tokio::task::spawn_blocking(move || sc_adapters::usage::probe_local(check_claude));
    let (fresh, failure) = match tokio::time::timeout(Duration::from_secs(25), probe).await {
        Ok(Ok(Ok(data))) => (data, None),
        Ok(_) => (vec![], Some("Quota check failed.")),
        Err(_) => (vec![], Some("Quota check timed out.")),
    };
    let result = tokio::task::spawn_blocking(move || {
        daemon
            .log
            .lock()
            .unwrap()
            .usage(&fresh, check_claude, failure)
    })
    .await;
    match result {
        Ok(Ok(providers)) => ServerMsg::Usage { providers },
        _ => ServerMsg::Error {
            message: "Could not read usage history.".into(),
        },
    }
}

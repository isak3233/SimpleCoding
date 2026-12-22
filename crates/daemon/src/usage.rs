use super::{Daemon, EventLog};
use sc_adapters::usage::Reading;
use sc_core::{
    AgentEvent, Provider,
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
        readings: &[Reading],
        failure: Option<&str>,
    ) -> anyhow::Result<Vec<ProviderUsage>> {
        Provider::ALL
            .into_iter()
            .map(|provider| {
                let mut item = self.remembered(provider)?;
                if let Some(msg) = failure {
                    item.error = Some(msg.into());
                    return Ok(item);
                }
                match readings.iter().find(|r| r.provider == provider) {
                    Some(reading) => match &reading.result {
                        Ok(windows) if !windows.is_empty() => {
                            if item.checked_at == 0 || reading.at >= item.checked_at {
                                item.windows.clone_from(windows);
                                item.checked_at = reading.at;
                            }
                        }
                        Ok(_) => item.error = Some("Could not refresh quota.".into()),
                        Err(msg) => item.error = Some(msg.clone()),
                    },
                    None => item.error = Some("Could not refresh quota.".into()),
                }
                Ok(item)
            })
            .collect()
    }
}

pub(super) async fn request(daemon: Arc<Daemon>) -> ServerMsg {
    let probe = tokio::task::spawn_blocking(sc_adapters::usage::probe_local);
    let (readings, failure) = match tokio::time::timeout(Duration::from_secs(25), probe).await {
        Ok(Ok(data)) => (data, None),
        Ok(Err(_)) => (vec![], Some("Quota check failed.")),
        Err(_) => (vec![], Some("Quota check timed out.")),
    };
    let result = tokio::task::spawn_blocking(move || {
        daemon.log.lock().unwrap().usage(&readings, failure)
    })
    .await;
    match result {
        Ok(Ok(providers)) => ServerMsg::Usage { providers },
        _ => ServerMsg::Error {
            message: "Could not read usage history.".into(),
        },
    }
}

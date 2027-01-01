use super::{Daemon, EventLog};
use sc_adapters::usage::{self as adapter_usage, Reading};
use sc_core::{
    AgentEvent, Provider,
    protocol::{ProviderUsage, ServerMsg},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

impl EventLog {
    pub(super) fn remembered(&self, provider: Provider) -> anyhow::Result<ProviderUsage> {
        let mut usage = ProviderUsage {
            provider,
            windows: vec![],
            checked_at: 0,
            tokens_7d: Default::default(),
            error: None,
            // Only the usual login is read and remembered here.
            account: None,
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

    /// Sparade värden, med nyare avläsningar ovanpå. En misslyckad avläsning ger ett fel.
    pub(super) fn usage(&self, readings: &[Reading]) -> anyhow::Result<Vec<ProviderUsage>> {
        Provider::ALL
            .into_iter()
            .map(|provider| {
                let mut item = self.remembered(provider)?;
                for reading in readings.iter().filter(|r| r.provider == provider) {
                    match &reading.result {
                        Ok(windows) if !windows.is_empty() => {
                            if item.checked_at == 0 || reading.at >= item.checked_at {
                                item.windows.clone_from(windows);
                                item.checked_at = reading.at;
                            }
                        }
                        Ok(_) => item.error = Some("Could not refresh quota.".into()),
                        Err(msg) => item.error = Some(msg.clone()),
                    }
                }
                Ok(item)
            })
            .collect()
    }
}

/// Så länge räknas en lyckad avläsning som färsk.
const FRESH: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(25);

pub(super) type Probe = Arc<dyn Fn(Provider) -> Reading + Send + Sync>;

/// Delas av alla anslutningar. Avläsningarna sparas inte i händelseloggen.
#[derive(Default)]
pub(super) struct State {
    /// Senaste lyckade avläsningen per leverantör, med när den blev klar.
    pub(super) latest: Mutex<HashMap<Provider, (Instant, Reading)>>,
    /// Sätts av tester i stället för CLI:erna.
    pub(super) probe: OnceLock<Probe>,
}

impl State {
    fn fresh(&self, provider: Provider) -> bool {
        self.latest
            .lock()
            .unwrap()
            .get(&provider)
            .is_some_and(|(done, _)| done.elapsed() < FRESH)
    }

    /// Kör en färsk kvotavläsning (eller testets injicerade läsare) utan att hålla några
    /// daemon-lås under körningen.
    pub(super) fn probe_one(&self, provider: Provider) -> Reading {
        let probe = self.probe.get().cloned();
        let reading = match probe {
            Some(probe) => probe(provider),
            None => adapter_usage::probe_one(provider),
        };
        if matches!(&reading.result, Ok(w) if !w.is_empty()) {
            self.latest
                .lock()
                .unwrap()
                .insert(provider, (Instant::now(), reading.clone()));
        }
        reading
    }

    pub(super) fn latest_windows(&self, provider: Provider) -> Option<Vec<sc_core::LimitWindow>> {
        self.latest
            .lock()
            .unwrap()
            .get(&provider)
            .and_then(|(_, r)| r.result.as_ref().ok().cloned())
    }
}

/// Startar en kontroll. Sista svaret har tom `pending` (eller är ett fel).
pub(super) fn request(
    daemon: Arc<Daemon>,
    stream: bool,
    force: bool,
) -> mpsc::UnboundedReceiver<ServerMsg> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(daemon, stream, force, tx));
    rx
}

async fn run(daemon: Arc<Daemon>, stream: bool, force: bool, tx: mpsc::UnboundedSender<ServerMsg>) {
    let mut pending: Vec<Provider> = Provider::ALL
        .into_iter()
        .filter(|p| force || !daemon.usage.fresh(*p))
        .collect();
    let (found_tx, mut found) = mpsc::unbounded_channel();
    let (d, wanted) = (daemon.clone(), pending.clone());
    tokio::task::spawn_blocking(move || {
        let probe = d.usage.probe.get().cloned();
        let read = |p| match &probe {
            Some(probe) => probe(p),
            None => adapter_usage::probe_one(p),
        };
        adapter_usage::probe_with(&wanted, read, |reading| {
            // Sparas även om ingen längre väntar på svaret.
            if matches!(&reading.result, Ok(w) if !w.is_empty()) {
                let done = (Instant::now(), reading.clone());
                d.usage
                    .latest
                    .lock()
                    .unwrap()
                    .insert(reading.provider, done);
            }
            let _ = found_tx.send(reading);
        });
    });
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let mut failed: Vec<Reading> = Vec::new();
    loop {
        if stream || pending.is_empty() {
            let reply = reply(daemon.clone(), failed.clone(), pending.clone()).await;
            let error = matches!(reply, ServerMsg::Error { .. });
            if tx.send(reply).is_err() || error {
                return;
            }
        }
        if pending.is_empty() {
            return;
        }
        let gave_up = match tokio::time::timeout_at(deadline, found.recv()).await {
            Ok(Some(reading)) => {
                pending.retain(|p| *p != reading.provider);
                if !matches!(&reading.result, Ok(w) if !w.is_empty()) {
                    failed.push(reading);
                }
                continue;
            }
            Ok(None) => "Quota check failed.",
            Err(_) => "Quota check timed out.",
        };
        failed.extend(pending.drain(..).map(|provider| Reading {
            provider,
            at: sc_core::now(),
            result: Err(gave_up.into()),
        }));
    }
}

async fn reply(daemon: Arc<Daemon>, failed: Vec<Reading>, pending: Vec<Provider>) -> ServerMsg {
    let result = tokio::task::spawn_blocking(move || {
        let mut readings: Vec<Reading> = daemon
            .usage
            .latest
            .lock()
            .unwrap()
            .values()
            .map(|(_, r)| r.clone())
            .collect();
        readings.extend(failed);
        daemon.log.lock().unwrap().usage(&readings)
    })
    .await;
    match result {
        Ok(Ok(providers)) => ServerMsg::Usage { providers, pending },
        _ => ServerMsg::Error {
            message: "Could not read usage history.".into(),
        },
    }
}

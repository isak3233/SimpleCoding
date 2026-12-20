//! Sync mot servern (SPEC avsnitt 10). Körs i en bakgrundstråd med en egen
//! databasanslutning; appen läser om databasen när den är klar.

use crate::app::{App, post};
use sc_core::config::{Config, RemoteTarget};
use sc_store::Store;
use sc_store::sync::{Change, ChangesPage, PushResult, Transport};
use std::time::Duration;

pub struct Http {
    pub base: String,
    pub token: String,
    agent: ureq::Agent,
}

impl Http {
    pub fn new(base: &str, token: &str) -> Http {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .build()
            .into();
        Http {
            base: base.trim_end_matches('/').to_string(),
            token: token.to_string(),
            agent,
        }
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.token)
    }
}

fn explain(e: ureq::Error) -> anyhow::Error {
    match e {
        ureq::Error::StatusCode(401) => anyhow::anyhow!("server rejected token (401)"),
        e => anyhow::anyhow!("{e}"),
    }
}

impl Transport for Http {
    fn push(&mut self, changes: &[Change]) -> anyhow::Result<PushResult> {
        self.agent
            .post(&format!("{}/v1/push", self.base))
            .header("Authorization", &self.auth())
            .send_json(changes)
            .map_err(explain)?
            .body_mut()
            .read_json()
            .map_err(explain)
    }

    fn changes(&mut self, since: i64) -> anyhow::Result<ChangesPage> {
        self.agent
            .get(&format!("{}/v1/changes?since={since}", self.base))
            .header("Authorization", &self.auth())
            .call()
            .map_err(explain)?
            .body_mut()
            .read_json()
            .map_err(explain)
    }
}

#[derive(Clone, PartialEq)]
pub(crate) enum Destination {
    Vm(RemoteTarget, String),
    Manual(String, String),
}

impl Destination {
    pub(crate) fn from_config(c: &Config) -> Option<Self> {
        if let Some(t) = c.sync_target() {
            let token = t.token.clone().or_else(|| c.token.clone())?;
            Some(Self::Vm(t.clone(), token))
        } else {
            Some(Self::Manual(c.server_url.clone()?, c.token.clone()?))
        }
    }

    pub(crate) fn sync(&self, store: &Store) -> anyhow::Result<sc_store::sync::SyncReport> {
        // En separat tunnel per omgång återansluter även om daemonen är nere.
        let tunnel;
        let (key, mut http) = match self {
            Self::Vm(t, token) => {
                tunnel =
                    crate::remote::open_tunnel(t, 0, t.sync_port).map_err(anyhow::Error::msg)?;
                (
                    format!("vm:{}:{}", t.ssh_host, t.sync_port),
                    Http::new(&format!("http://127.0.0.1:{}", tunnel.port), token),
                )
            }
            Self::Manual(url, token) => (
                format!("manual:{}", url.trim_end_matches('/')),
                Http::new(url, token),
            ),
        };
        store.select_sync_server(&key)?;
        sc_store::sync::sync(store, &mut http)
    }
}

#[derive(Default)]
pub struct State {
    busy: bool,
    pending: bool,
}

pub fn start_with(app: &mut App, quiet: bool) {
    let Some(destination) = Destination::from_config(&app.config) else {
        if let Some(t) = app.config.sync_target() {
            app.window.set_sync_status(
                format!(
                    "Missing daemon token for {}. Install or update the VM.",
                    t.name
                )
                .into(),
            );
        } else if !quiet {
            app.window
                .set_settings_message("Enter and save the server URL and token first.".into());
        }
        return;
    };
    if app.sync.busy {
        app.sync.pending = true;
        return;
    }
    app.sync.busy = true;
    app.window.set_sync_status("Syncing…".into());
    if !quiet {
        let text = match &destination {
            Destination::Vm(t, _) => format!("Syncing through {}…", t.name),
            Destination::Manual(..) => "Syncing…".to_string(),
        };
        app.window.set_settings_message(text.into());
    }
    let db = crate::delegation::db_path();
    std::thread::spawn(move || {
        let result = Store::open(&db)
            .map_err(anyhow::Error::from)
            .and_then(|store| destination.sync(&store));
        post(move |app| {
            app.sync.busy = false;
            if result.as_ref().is_ok_and(|r| r.pulled > 0) {
                app.store_reloaded();
            }
            if Destination::from_config(&app.config).as_ref() == Some(&destination) {
                let text = match result {
                    Ok(r) => format!("Synced: {} uploaded, {} downloaded.", r.pushed, r.pulled),
                    Err(e) => {
                        let text = format!("Sync failed: {e:#}");
                        if quiet {
                            app.status(text.clone());
                        }
                        text
                    }
                };
                app.window.set_sync_status(text.clone().into());
                if !quiet {
                    app.window.set_settings_message(text.into());
                }
                if let Destination::Vm(t, _) = destination {
                    crate::remote::ensure_connected(app, t);
                }
            }
            crate::remote::poll(app);
            if std::mem::take(&mut app.sync.pending) {
                start_with(app, true);
            }
        });
    });
}

pub fn start(app: &mut App) {
    start_with(app, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vm_precedes_manual_server_and_falls_back_to_config_token() {
        let mut config = sc_core::config::parse(
            r#"
server_url = "manual"
token = "shared"
[[targets]]
name = "vm"
ssh_host = "-"
sync = true
"#,
        )
        .unwrap();
        assert!(
            matches!(Destination::from_config(&config),Some(Destination::Vm(_,t)) if t=="shared")
        );
        config.targets[0].sync = false;
        assert!(
            matches!(Destination::from_config(&config),Some(Destination::Manual(url,t)) if url=="manual" && t=="shared")
        );
    }

    #[test]
    fn new_server_gets_existing_history_and_its_own_cursor() {
        let store = Store::in_memory().unwrap();
        store.select_sync_server("a").unwrap();
        store
            .upsert_project(&sc_core::Project::new("/test", sc_core::Target::Local))
            .unwrap();
        store
            .mark_pushed(&store.pending_changes().unwrap())
            .unwrap();
        store.set_last_pulled_rev(50).unwrap();
        store.select_sync_server("a").unwrap();
        assert!(store.pending_changes().unwrap().is_empty());
        assert_eq!(store.last_pulled_rev().unwrap(), 50);
        store.select_sync_server("b").unwrap();
        assert_eq!(store.pending_changes().unwrap().len(), 1);
        assert_eq!(store.last_pulled_rev().unwrap(), 0);
    }
}

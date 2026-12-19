//! Sync mot servern (SPEC avsnitt 10). Körs i en bakgrundstråd med en egen
//! databasanslutning; appen läser om databasen när den är klar.

use crate::app::{App, post};
use sc_store::Store;
use sc_store::sync::{Change, ChangesPage, PushResult, Transport};
use std::sync::atomic::{AtomicBool, Ordering};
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

static BUSY: AtomicBool = AtomicBool::new(false);

/// Startar en sync om server och token är inställda. `quiet` = visa bara fel.
pub fn start_with(app: &mut App, quiet: bool) {
    let (Some(url), Some(token)) = (app.config.server_url.clone(), app.config.token.clone()) else {
        if !quiet {
            app.window
                .set_settings_message("Enter and save the server URL and token first.".into());
        }
        return;
    };
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    if !quiet {
        app.window.set_settings_message("Syncing...".into());
    }
    let db = crate::delegation::db_path();
    std::thread::spawn(move || {
        let result = Store::open(&db)
            .map_err(anyhow::Error::from)
            .and_then(|store| sc_store::sync::sync(&store, &mut Http::new(&url, &token)));
        BUSY.store(false, Ordering::SeqCst);
        post(move |app| match result {
            Ok(r) => {
                if r.pulled > 0 {
                    app.store_reloaded();
                }
                if !quiet {
                    app.window.set_settings_message(
                        format!("Synced: {} uploaded, {} downloaded.", r.pushed, r.pulled).into(),
                    );
                }
            }
            Err(e) => {
                let text = format!("Sync failed: {e:#}");
                app.window.set_settings_message(text.clone().into());
                if quiet {
                    app.status(text);
                }
            }
        });
    });
}

pub fn start(app: &mut App) {
    start_with(app, false);
}

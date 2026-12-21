use super::{Daemon, ServerMsg};
use sc_core::models::{self, Catalog};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) async fn request(daemon: Arc<Daemon>) -> ServerMsg {
    let probe = tokio::task::spawn_blocking(move || {
        let codex = models::codex_models();
        // Serialize concurrent misses across phones without holding the event log lock.
        let mut cached = daemon.agy_models.lock().unwrap();
        let antigravity = match cached.as_ref() {
            Some((at, list)) if at.elapsed() < Duration::from_secs(300) => list.clone(),
            _ => {
                let list = sc_adapters::discover::agy_models(10);
                *cached = Some((Instant::now(), list.clone()));
                list
            }
        };
        Catalog {
            codex,
            antigravity,
            ..Default::default()
        }
    });
    // Longer than the login shell (5 s) plus agy. The phone shows its own list meanwhile.
    let catalog = match tokio::time::timeout(Duration::from_secs(16), probe).await {
        Ok(Ok(catalog)) => catalog,
        _ => Catalog::default(),
    };
    ServerMsg::ModelCatalog { catalog }
}

//! Dataserver för sync. Allt utom `/health` kräver `Authorization: Bearer <token>`.
//!
//! - `POST /v1/push` med en lista av ändringar → `{accepted, rev}`
//! - `GET /v1/changes?since=REV&limit=N` → `{changes, rev, more}`

use axum::extract::{Query, Request, State};
use axum::http::{StatusCode, header::AUTHORIZATION};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use sc_store::sync::{Change, ChangesPage, PushResult, ServerStore};
use serde::Deserialize;
use std::sync::{Arc, Mutex};

/// Jämför utan att avbryta vid första avvikande byte.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

pub fn authorized(header: Option<&str>, token: &str) -> bool {
    header
        .and_then(|h| h.strip_prefix("Bearer "))
        .is_some_and(|given| same(given.as_bytes(), token.as_bytes()))
}

#[derive(Clone)]
struct AppState {
    store: Arc<Mutex<ServerStore>>,
    token: Arc<str>,
}

async fn require_token(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let header = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    if authorized(header, &state.token) {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

fn internal(e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

async fn push(
    State(state): State<AppState>,
    Json(changes): Json<Vec<Change>>,
) -> Result<Json<PushResult>, (StatusCode, String)> {
    tokio::task::spawn_blocking(move || state.store.lock().unwrap().push(&changes))
        .await
        .map_err(internal)?
        .map(Json)
        .map_err(internal)
}

#[derive(Deserialize)]
struct ChangesQuery {
    #[serde(default)]
    since: i64,
    limit: Option<usize>,
}

async fn changes(
    State(state): State<AppState>,
    Query(q): Query<ChangesQuery>,
) -> Result<Json<ChangesPage>, (StatusCode, String)> {
    let limit = q.limit.unwrap_or(500).clamp(1, 2000);
    tokio::task::spawn_blocking(move || state.store.lock().unwrap().changes_since(q.since, limit))
        .await
        .map_err(internal)?
        .map(Json)
        .map_err(internal)
}

pub fn router(store: ServerStore, token: &str) -> Router {
    let state = AppState {
        store: Arc::new(Mutex::new(store)),
        token: token.into(),
    };
    Router::new()
        .route("/v1/changes", get(changes))
        .route("/v1/push", post(push))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_token))
        .route("/health", get(|| async { "ok" }))
        // En lång dag kan ge stora omgångar.
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::{Message, Project, Provider, Role, Session, Target};
    use sc_store::Store;
    use sc_store::sync::{Transport, sync};

    #[test]
    fn only_the_exact_bearer_token_is_accepted() {
        assert!(authorized(Some("Bearer hemlig"), "hemlig"));
        for bad in [
            None,
            Some("hemlig"),
            Some("Bearer fel"),
            Some("Bearer hemli"),
        ] {
            assert!(!authorized(bad, "hemlig"), "{bad:?}");
        }
    }

    /// HTTP-transport som appen använder (samma kod finns i appen via ureq).
    struct Http {
        base: String,
        token: String,
    }

    impl Transport for Http {
        fn push(&mut self, changes: &[Change]) -> anyhow::Result<PushResult> {
            Ok(ureq::post(&format!("{}/v1/push", self.base))
                .header("Authorization", &format!("Bearer {}", self.token))
                .send_json(changes)?
                .body_mut()
                .read_json()?)
        }
        fn changes(&mut self, since: i64) -> anyhow::Result<ChangesPage> {
            Ok(
                ureq::get(&format!("{}/v1/changes?since={since}&limit=3", self.base))
                    .header("Authorization", &format!("Bearer {}", self.token))
                    .call()?
                    .body_mut()
                    .read_json()?,
            )
        }
    }

    fn start() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(async move {
                    let l = tokio::net::TcpListener::from_std(listener).unwrap();
                    axum::serve(l, router(ServerStore::in_memory().unwrap(), "hemlig"))
                        .await
                        .unwrap();
                });
        });
        format!("http://{addr}")
    }

    #[test]
    fn two_computers_share_history_over_http() {
        let base = start();
        let http = || Http {
            base: base.clone(),
            token: "hemlig".into(),
        };
        let a = Store::in_memory().unwrap();
        let b = Store::in_memory().unwrap();
        let project = Project::new("/repo", Target::Local);
        a.upsert_project(&project).unwrap();
        let session = Session::new(&project, Provider::Claude);
        a.upsert_session(&session).unwrap();
        for i in 0..5 {
            a.add_message(&Message::new(session.id, Role::User, "", &format!("m{i}")))
                .unwrap();
        }
        sync(&a, &mut http()).unwrap();
        let report = sync(&b, &mut http()).unwrap();
        assert_eq!(report.pulled, 7);
        assert_eq!(
            b.messages(session.id).unwrap(),
            a.messages(session.id).unwrap()
        );
        assert_eq!(b.projects().unwrap(), a.projects().unwrap());

        let unauthorized = ureq::get(&format!("{base}/v1/changes")).call();
        assert!(matches!(unauthorized, Err(ureq::Error::StatusCode(401))));
        assert_eq!(
            ureq::get(&format!("{base}/health"))
                .call()
                .unwrap()
                .body_mut()
                .read_to_string()
                .unwrap(),
            "ok"
        );
    }
}

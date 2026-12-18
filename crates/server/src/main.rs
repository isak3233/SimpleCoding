//! Dataserver för sync. Allt utom `/health` kräver `Authorization: Bearer <token>`.
//! Skelett: sync-endpoints svarar 501 tills milstolpe M5.

use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use std::sync::Arc;

/// Jämför utan att avbryta vid första avvikande byte.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn authorized(header: Option<&str>, token: &str) -> bool {
    header
        .and_then(|h| h.strip_prefix("Bearer "))
        .is_some_and(|given| same(given.as_bytes(), token.as_bytes()))
}

async fn require_token(
    State(token): State<Arc<str>>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let header = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    if authorized(header, &token) {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn not_yet() -> StatusCode {
    StatusCode::NOT_IMPLEMENTED
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = sc_core::config::load()?;
    let token: Arc<str> = config
        .token
        .ok_or_else(|| anyhow::anyhow!("sätt SIMPLECODING_TOKEN eller token i config.toml"))?
        .into();
    let database = std::env::var("SIMPLECODING_DB").unwrap_or_else(|_| "simplecoding.db".into());
    // Skapar schemat redan nu så att sökvägen verifieras vid start.
    sc_store::Store::open(database.as_ref())?;

    let api = Router::new()
        .route("/v1/changes", get(not_yet))
        .route("/v1/push", post(not_yet))
        .route_layer(middleware::from_fn_with_state(token, require_token));
    let app = api.route("/health", get(|| async { "ok" }));

    let address = std::env::var("SIMPLECODING_LISTEN").unwrap_or_else(|_| "127.0.0.1:7878".into());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    println!("simplecoding-server lyssnar på {address}");
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::authorized;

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
}

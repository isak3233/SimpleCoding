//! Körs på VM:en. Lyssnar bara på localhost; nås via SSH-tunnel.
//! Skelett: endast `/health`. WebSocket-protokollet byggs i milstolpe M4.

use axum::{Router, routing::get};
use sc_core::Provider;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let address = std::env::var("SIMPLECODING_LISTEN").unwrap_or_else(|_| "127.0.0.1:7879".into());
    let agents = Provider::ALL
        .map(|p| sc_adapters::adapter(p).provider().id())
        .join(",");
    let app = Router::new().route(
        "/health",
        get(move || async move { format!("ok {agents}") }),
    );
    let listener = tokio::net::TcpListener::bind(&address).await?;
    println!("simplecoding-daemon lyssnar på {address}");
    axum::serve(listener, app).await?;
    Ok(())
}

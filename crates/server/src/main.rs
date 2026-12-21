//! Dataserver för sync. Lyssnar på 127.0.0.1 och nås via SSH-tunnel.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = sc_core::config::load()?;
    let token = config
        .token
        .ok_or_else(|| anyhow::anyhow!("set SIMPLECODING_TOKEN or token in config.toml"))?;
    let database = std::env::var("SIMPLECODING_DB").unwrap_or_else(|_| "simplecoding.db".into());
    // install.sh lägger databasen i en egen mapp. Andra mappar kan vara användarens.
    if let Some(dir) = std::path::Path::new(&database).parent()
        && dir.ends_with("simplecoding-server")
    {
        sc_core::private::own_dir(dir)?;
    }
    let store = sc_store::sync::ServerStore::open(database.as_ref())?;
    let app = simplecoding_server::router(store, &token);
    let address = std::env::var("SIMPLECODING_LISTEN").unwrap_or_else(|_| "127.0.0.1:7878".into());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    println!("simplecoding-server listening on {address} (database {database})");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

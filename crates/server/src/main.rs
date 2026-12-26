//! Dataserver för sync. Lyssnar på 127.0.0.1 och nås via SSH-tunnel.

fn main() -> anyhow::Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    run()
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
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
    let serve = axum::serve(listener, app).with_graceful_shutdown(stop_signal());
    tokio::select! {
        result = serve => result?,
        // En klient som hänger får inte hindra en omstart.
        () = async {
            stop_signal().await;
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        } => {}
    }
    Ok(())
}

/// Ctrl+C, eller SIGTERM från `systemctl stop`, `pkill` och installationsskriptet.
async fn stop_signal() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

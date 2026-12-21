//! Körs på VM:en. Lyssnar bara på localhost; nås via SSH-tunnel.
//! `simplecoding-daemon mcp` startar MCP-servern som ledaren använder för att delegera.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        return sc_mcp::serve_stdio();
    }
    let config = sc_core::config::load()?;
    let token = config
        .token
        .ok_or_else(|| anyhow::anyhow!("set SIMPLECODING_TOKEN or token in config.toml"))?;
    sc_core::private::own_dir(&sc_core::data_dir())?;
    let data = sc_core::data_dir().join("daemon");
    let daemon = simplecoding_daemon::Daemon::new(&data, std::env::current_exe().ok())?;
    let app = simplecoding_daemon::router(daemon.clone(), &token);
    let address = std::env::var("SIMPLECODING_LISTEN").unwrap_or_else(|_| "127.0.0.1:7879".into());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    println!(
        "simplecoding-daemon listening on {address} (data in {})",
        data.display()
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    daemon.stop_all();
    Ok(())
}

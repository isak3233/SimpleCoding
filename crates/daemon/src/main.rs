//! Körs på VM:en. Lyssnar bara på localhost; nås via SSH-tunnel.
//! `simplecoding-daemon mcp` startar MCP-servern som ledaren använder för att delegera.

fn main() -> anyhow::Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    run()
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        return sc_mcp::serve_stdio();
    }
    let config = sc_core::config::load()?;
    let token = config
        .token
        .ok_or_else(|| anyhow::anyhow!("set SIMPLECODING_TOKEN or token in config.toml"))?;
    sc_core::private::own_dir(&sc_core::data_dir())?;
    // Take the port first: `Daemon::new` cancels helpers, which a running daemon still owns.
    let address = std::env::var("SIMPLECODING_LISTEN").unwrap_or_else(|_| "127.0.0.1:7879".into());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    let data = sc_core::data_dir().join("daemon");
    let daemon = simplecoding_daemon::Daemon::new(&data, std::env::current_exe().ok())?;
    daemon.resume();
    daemon.schedule_updates();
    sc_adapters::update::keep_current(|| {});
    let app = simplecoding_daemon::router(daemon.clone(), &token);
    println!(
        "simplecoding-daemon listening on {address} (data in {})",
        data.display()
    );
    tokio::select! {
        result = axum::serve(listener, app) => result?,
        () = simplecoding_daemon::stop_signal() => {}
    }
    daemon.shutdown().await;
    Ok(())
}

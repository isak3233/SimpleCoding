//! Kopplar appens egen binär (`simplecoding mcp`) till ledaren som MCP-server.

use sc_core::McpServer;
use sc_core::protocol::RunSpec;

pub fn db_path() -> std::path::PathBuf {
    sc_core::data_dir().join("simplecoding.db")
}

pub fn mcp_server(
    run: &RunSpec,
    trusted: bool,
    bridge: Option<(&str, &str)>,
    disabled_providers: &[sc_core::Provider],
) -> Result<McpServer, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut server =
        sc_mcp::server_for_with_bridge(run, trusted, &exe, &["mcp"], &db_path(), bridge)
            .map_err(|e| e.to_string())?;
    if !disabled_providers.is_empty() {
        let list = disabled_providers
            .iter()
            .map(|p| p.id())
            .collect::<Vec<_>>()
            .join(",");
        server
            .env
            .push((sc_mcp::ENV_DISABLED_PROVIDERS.into(), list));
        if run.provider == sc_core::Provider::Claude
            && let Some(file) = &server.config_file
        {
            let _ = sc_core::private::write(file, server.claude_config_json());
        }
    }
    Ok(server)
}

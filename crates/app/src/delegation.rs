//! Kopplar appens egen binär (`simplecoding mcp`) till ledaren som MCP-server.

use sc_core::McpServer;
use sc_core::protocol::RunSpec;

pub fn db_path() -> std::path::PathBuf {
    sc_core::data_dir().join("simplecoding.db")
}

pub fn mcp_server(run: &RunSpec, trusted: bool) -> Result<McpServer, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    sc_mcp::server_for(run, trusted, &exe, &["mcp"], &db_path()).map_err(|e| e.to_string())
}

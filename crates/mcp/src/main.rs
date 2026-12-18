//! Fristående MCP-server (samma som `simplecoding mcp`). Se `sc_mcp`.

fn main() -> anyhow::Result<()> {
    sc_mcp::serve_stdio()
}

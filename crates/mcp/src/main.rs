//! MCP-server över stdio (en JSON-RPC-rad per meddelande).
//! Ger ledar-AI:n verktyg för att delegera till andra agenter.
//! Skelett: verktygen listas, men körningen byggs i milstolpe M3.

use anyhow::Result;
use sc_core::Provider;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn tools() -> Value {
    let task_schema = json!({
        "type": "object",
        "properties": {
            "task": {"type": "string", "description": "Uppgiften, med all nödvändig kontext"},
            "model": {"type": "string"}
        },
        "required": ["task"]
    });
    let mut tools: Vec<Value> = Provider::ALL
        .iter()
        .map(|p| {
            json!({
                "name": format!("delegate_to_{}", p.id()),
                "description": format!("Ge en deluppgift till {}", p.label()),
                "inputSchema": task_schema
            })
        })
        .collect();
    tools.push(json!({
        "name": "list_agents",
        "description": "Lista tillgängliga agenter",
        "inputSchema": {"type": "object"}
    }));
    tools.push(json!({
        "name": "get_task_result",
        "description": "Hämta resultatet av en delegerad uppgift",
        "inputSchema": {"type": "object", "properties": {"task_id": {"type": "string"}}, "required": ["task_id"]}
    }));
    json!({ "tools": tools })
}

/// `None` för notifieringar (saknar id) som inte ska besvaras.
fn handle(request: &Value) -> Option<Value> {
    let id = request.get("id")?;
    let result = match request["method"].as_str().unwrap_or_default() {
        "initialize" => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "simplecoding", "version": env!("CARGO_PKG_VERSION")}
        }),
        "ping" => json!({}),
        "tools/list" => tools(),
        "tools/call" if request["params"]["name"] == "list_agents" => json!({
            "content": [{"type": "text", "text": Provider::ALL.map(Provider::id).join(", ")}]
        }),
        "tools/call" => json!({
            "isError": true,
            "content": [{"type": "text", "text": "Delegering är inte implementerad än (milstolpe M3)."}]
        }),
        _ => {
            return Some(json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": "method not found"}}));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn main() -> Result<()> {
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(request) => handle(&request),
            Err(_) => Some(json!({"jsonrpc": "2.0", "id": null,
                "error": {"code": -32700, "message": "parse error"}})),
        };
        if let Some(response) = response {
            writeln!(out, "{response}")?;
            out.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_a_delegate_tool_per_provider_and_ignores_notifications() {
        let reply = handle(&json!({"id": 1, "method": "tools/list"})).unwrap();
        let names: Vec<_> = reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for p in Provider::ALL {
            assert!(names.contains(&format!("delegate_to_{}", p.id())));
        }
        assert!(handle(&json!({"method": "notifications/initialized"})).is_none());
    }
}

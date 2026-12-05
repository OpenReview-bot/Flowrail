use crate::tools::CorridorMcpEngine;
use anyhow::Result;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

pub struct McpStdioServer {
    engine: CorridorMcpEngine,
}

/// Centralized JSON-RPC error response construction.
fn error_response(id: Value, code: i64, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

struct RequestEnvelope {
    id: Value,
    is_notification: bool,
    method: String,
    params: Value,
}

/// Validates the JSON-RPC 2.0 envelope before dispatch; on failure returns the -32600 response to send.
fn validate_envelope(req: &Value) -> Result<RequestEnvelope, Value> {
    let invalid = |id: Value, message: &str| Err(error_response(id, -32600, message.to_string()));

    let Some(obj) = req.as_object() else {
        return invalid(
            Value::Null,
            "Invalid Request: request must be a JSON object",
        );
    };

    // An id of any other type cannot be echoed back, so the error id stays null.
    let (id, is_notification) = match obj.get("id") {
        None => (Value::Null, true),
        Some(v @ (Value::String(_) | Value::Number(_) | Value::Null)) => (v.clone(), false),
        Some(_) => {
            return invalid(
                Value::Null,
                "Invalid Request: id must be a string, number or null",
            );
        }
    };

    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return invalid(id, "Invalid Request: jsonrpc must be \"2.0\"");
    }

    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return invalid(id, "Invalid Request: method must be a string");
    };

    Ok(RequestEnvelope {
        id,
        is_notification,
        method: method.to_string(),
        params: obj.get("params").cloned().unwrap_or_else(|| json!({})),
    })
}

impl McpStdioServer {
    pub fn new(engine: CorridorMcpEngine) -> Self {
        Self { engine }
    }

    pub fn run_stdio_loop(&mut self) -> Result<()> {
        let stdin = io::stdin();
        let stdout = io::stdout();
        self.run_loop(stdin.lock(), stdout)
    }

    pub fn run_loop<R: BufRead, W: Write>(&mut self, reader: R, mut writer: W) -> Result<()> {
        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }

            let req: Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                Err(e) => {
                    let err_resp =
                        error_response(Value::Null, -32700, format!("Parse error: {}", e));
                    writeln!(writer, "{}", err_resp)?;
                    writer.flush()?;
                    continue;
                }
            };

            let envelope = match validate_envelope(&req) {
                Ok(env) => env,
                Err(err_resp) => {
                    writeln!(writer, "{}", err_resp)?;
                    writer.flush()?;
                    continue;
                }
            };

            // Notifications never receive a response and are not dispatched.
            if envelope.is_notification || envelope.method.starts_with("notifications/") {
                continue;
            }

            let id = envelope.id;
            let params = envelope.params;
            let response = match envelope.method.as_str() {
                "initialize" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2024-11-05",
                        "capabilities": { "tools": {} },
                        "serverInfo": {
                            "name": "flowrail-mcp",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                }),
                // Base-protocol liveness check: empty result, id echoed back.
                "ping" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {}
                }),
                "tools/list" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": CorridorMcpEngine::list_tool_definitions()
                }),
                "tools/call" => {
                    let tool_name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
                    let arguments = params
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| json!({}));

                    match self.engine.dispatch_tool(tool_name, &arguments) {
                        Ok(text_payload) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "isError": false,
                                "content": [{ "type": "text", "text": text_payload }]
                            }
                        }),
                        Err(err) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "isError": true,
                                "content": [{ "type": "text", "text": err.to_string() }]
                            }
                        }),
                    }
                }
                _ => error_response(id, -32601, format!("Method not found: {}", envelope.method)),
            };

            writeln!(writer, "{}", serde_json::to_string(&response)?)?;
            writer.flush()?;
        }

        Ok(())
    }
}

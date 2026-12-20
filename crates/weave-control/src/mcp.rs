// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The control API as MCP tools: a thin adapter over the same method table.
//!
//! An MCP client (an agent harness) speaks MCP's JSON-RPC: `initialize`,
//! `tools/list`, `tools/call`, `ping`. Each control method is a tool named
//! after it with `_` for `.` (`graph.describe` -> `graph_describe`), whose
//! input schema is the method's parameter schema. A call's result is the
//! method's result as JSON text; a refused call is a tool result with
//! `isError`, not a protocol error, so the model reads why.
//!
//! `plugins.pin` is not a tool: a pin records a person's "always approve
//! this build", and an MCP client is a model (D3).

use serde_json::{json, Value as J};

use crate::{Control, RpcError, Session, CONTRACT, REVISION};

/// The MCP protocol revision this adapter speaks.
pub const MCP_PROTOCOL: &str = "2025-06-18";

pub fn tool_name(method: &str) -> String {
    method.replace('.', "_")
}

/// Methods the adapter does not offer as tools.
const NOT_TOOLS: &[&str] = &["plugins.pin"];

fn method_of(control: &Control, tool: &str) -> Option<&'static str> {
    control
        .method_names()
        .into_iter()
        .filter(|name| !NOT_TOOLS.contains(name))
        .find(|name| tool_name(name) == tool)
}

pub(crate) fn tool_result(outcome: Result<J, RpcError>) -> J {
    match outcome {
        Ok(value) => json!({"content": [{"type": "text", "text": value.to_string()}],
                            "structuredContent": value, "isError": false}),
        Err(e) => json!({"content": [{"type": "text", "text": e.to_json().to_string()}],
                        "isError": true}),
    }
}

/// Handle one MCP message; `None` for a notification.
pub fn handle(control: &mut Control, session: &mut dyn Session, msg: &J) -> Option<J> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(J::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
    let result: Result<J, RpcError> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(J::as_str).unwrap_or(MCP_PROTOCOL),
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "weave", "version": format!("{CONTRACT} {REVISION}")},
            "instructions": "Weave's graph through its control API: describe the graph, place and wire \
                             nodes, set values, evaluate and read outputs. Every edit is one undo step.",
        })),
        "ping" => Ok(json!({})),
        "tools/list" => {
            Ok(json!({"tools": control.specs().iter().filter(|m| !NOT_TOOLS.contains(&m.name)).map(|m| {
            let mut annotations = json!({"readOnlyHint": m.read_only});
            if !m.read_only {
                annotations["destructiveHint"] = json!(matches!(m.name, "node.remove" | "wire.disconnect"
                    | "port.remove" | "group.remove" | "session.load" | "plugins.load" | "plugins.reload" | "plugins.unload"
                    | "plugins.unpin"));
            }
            json!({"name": tool_name(m.name), "description": m.summary, "inputSchema": m.params,
                   "annotations": annotations})
        }).collect::<Vec<_>>()}))
        }
        "tools/call" => {
            let name = params.get("name").and_then(J::as_str).unwrap_or("");
            match method_of(control, name) {
                None => Err(RpcError::new(RpcError::INVALID_PARAMS, format!("no tool {name:?}"))),
                Some(method) => {
                    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    let outcome = control.call(session, method, &args);
                    Ok(tool_result(outcome))
                }
            }
        }
        m if m.starts_with("notifications/") => return None,
        other => Err(RpcError::new(RpcError::METHOD_NOT_FOUND, format!("no MCP method {other:?}"))),
    };
    let id = id?;
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e.to_json()}),
    })
}

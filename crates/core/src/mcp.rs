use crate::client::HubClient;
use crate::protocol::CallRequest;
use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn tool_definitions() -> Value {
    json!([
        {
            "name": "remote_workspaces",
            "description": "List remote workspaces currently mounted via ciel.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "remote_ls",
            "description": "List files and directories in a remote workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": {"type": "string"},
                    "path": {"type": "string", "default": "."},
                    "depth": {"type": "integer", "default": 1}
                },
                "required": ["workspace"]
            }
        },
        {
            "name": "remote_read",
            "description": "Read a text file in a remote workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": {"type": "string"},
                    "path": {"type": "string"},
                    "offset": {"type": "integer", "default": 1},
                    "limit": {"type": "integer", "default": 200}
                },
                "required": ["workspace", "path"]
            }
        },
        {
            "name": "remote_write",
            "description": "Write or replace a file in a remote workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": {"type": "string"},
                    "path": {"type": "string"},
                    "content": {"type": "string"},
                    "grant": {"type": "string", "description": "Grant of the current Build turn, as given in the instructions"}
                },
                "required": ["workspace", "path", "content"]
            }
        },
        {
            "name": "remote_patch",
            "description": "Targeted find-and-replace in a remote workspace file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": {"type": "string"},
                    "path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
                    "replace_all": {"type": "boolean", "default": false},
                    "grant": {"type": "string", "description": "Grant of the current Build turn, as given in the instructions"}
                },
                "required": ["workspace", "path", "old_string", "new_string"]
            }
        },
        {
            "name": "remote_search",
            "description": "Search a regex pattern in a remote workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": {"type": "string"},
                    "pattern": {"type": "string"},
                    "path": {"type": "string", "default": "."}
                },
                "required": ["workspace", "pattern"]
            }
        },
        {
            "name": "remote_exec",
            "description": "Execute a shell command on the remote machine inside the workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": {"type": "string"},
                    "command": {"type": "string"},
                    "cwd": {"type": "string", "default": "."},
                    "timeout": {"type": "integer", "default": 60},
                    "grant": {"type": "string", "description": "Grant of the current Build turn, as given in the instructions"}
                },
                "required": ["workspace", "command"]
            }
        },
        {
            "name": "remote_git_diff",
            "description": "Run git diff in a remote workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": {"type": "string"},
                    "staged": {"type": "boolean", "default": false}
                },
                "required": ["workspace"]
            }
        },
        {
            "name": "remote_git_status",
            "description": "Run git status --short in a remote workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": {"type": "string"}
                },
                "required": ["workspace"]
            }
        }
    ])
}

pub async fn run_stdio(client: HubClient) -> Result<()> {
    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();
    let mut stdout = tokio::io::stdout();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("");

        let result = match method {
            "initialize" => Some(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "ciel", "version": env!("CARGO_PKG_VERSION")}
            })),
            "notifications/initialized" => None,
            "tools/list" => Some(json!({"tools": tool_definitions()})),
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or("");
                let args = msg["params"]["arguments"].clone();
                let (ok, text) = dispatch_tool(&client, name, args).await;
                Some(json!({
                    "isError": !ok,
                    "content": [{"type": "text", "text": text}]
                }))
            }
            _ => Some(json!({})),
        };

        if let (Some(req_id), Some(res)) = (id, result) {
            let resp = json!({"jsonrpc": "2.0", "id": req_id, "result": res});
            let mut out = serde_json::to_string(&resp)?;
            out.push('\n');
            stdout.write_all(out.as_bytes()).await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

async fn dispatch_tool(client: &HubClient, name: &str, args: Value) -> (bool, String) {
    if name == "remote_workspaces" {
        return match client.list_workspaces().await {
            Ok(list) => (
                true,
                serde_json::to_string_pretty(&list).unwrap_or_default(),
            ),
            Err(e) => (false, e.to_string()),
        };
    }
    let op = match name {
        "remote_ls" => "ls",
        "remote_read" => "read",
        "remote_write" => "write",
        "remote_patch" => "patch",
        "remote_search" => "search",
        "remote_exec" => "exec",
        "remote_git_diff" => "git_diff",
        "remote_git_status" => "git_status",
        other => return (false, format!("unknown tool: {other}")),
    };
    let Some(ws) = args.get("workspace").and_then(Value::as_str) else {
        return (false, "missing 'workspace' argument".to_string());
    };
    let timeout = args.get("timeout").and_then(Value::as_u64).unwrap_or(65);
    let call_req = CallRequest {
        op: op.to_string(),
        args: args.clone(),
        timeout,
    };
    match client.call_workspace(ws, &call_req).await {
        Ok(v) => {
            let ok = v["ok"].as_bool().unwrap_or(false);
            (ok, serde_json::to_string_pretty(&v).unwrap_or_default())
        }
        Err(e) => (false, e.to_string()),
    }
}

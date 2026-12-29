use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub id: String,
    pub name: String,
    pub host: String,
    pub os: String,
    pub root: String,
    /// Folders tied to the workspace besides its root (T3 Code's trackedFolders).
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub no_exec: bool,
    #[serde(default)]
    pub last_seen: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub host: String,
    pub os: String,
    pub root: String,
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub no_exec: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolRequest {
    pub req_id: String,
    pub op: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResponse {
    pub workspace_id: String,
    pub req_id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallRequest {
    pub op: String,
    #[serde(default)]
    pub args: Value,
    #[serde(default = "default_call_timeout")]
    pub timeout: u64,
}

fn default_call_timeout() -> u64 {
    65
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub message: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub session_key: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub stream: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatEvent {
    Delta {
        content: String,
    },
    ToolStart {
        #[serde(default)]
        call_id: Option<String>,
        tool: String,
        #[serde(default)]
        preview: String,
    },
    ToolComplete {
        #[serde(default)]
        call_id: Option<String>,
        tool: String,
        #[serde(default)]
        duration: f64,
        #[serde(default)]
        error: bool,
        #[serde(default)]
        preview: String,
    },
    Reasoning {
        text: String,
    },
    Done {
        session_id: Option<String>,
        reply: String,
        #[serde(default)]
        input_tokens: u64,
        #[serde(default)]
        output_tokens: u64,
    },
    Error {
        error: String,
    },
    /// Emitted by the client only, between reconnection attempts: the stream dropped and we
    /// are fetching the rest of the round from the hub. Never sent by the hub.
    Reconnecting {
        attempt: u32,
        #[serde(default)]
        max: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session_id: String,
    pub title: String,
    pub updated_at: f64,
    pub message_count: i64,
}

pub fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(64));
    let mut prev_dash = false;
    for ch in input.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-' {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 64 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "workspace".to_string()
    } else {
        trimmed
    }
}

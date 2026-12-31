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
    /// Hermes profile that answers; `None` = the one the hub is configured with.
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub mode: ChatMode,
}

/// What a chat round may do to the mounted folders. The hub enforces it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatMode {
    /// Answers questions; reads only.
    Ask,
    /// Prepares a plan; reads only.
    Plan,
    /// Edits files and runs commands. Also what a client that predates modes gets.
    #[default]
    Build,
}

impl ChatMode {
    pub const ALL: [Self; 3] = [Self::Ask, Self::Plan, Self::Build];

    pub fn read_only(self) -> bool {
        self != Self::Build
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask",
            Self::Plan => "Plan",
            Self::Build => "Build",
        }
    }
}

/// One agent the hub can reach, as listed by `GET /agents`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInfo {
    /// Hermes profile name.
    pub id: String,
    #[serde(default)]
    pub description: String,
    /// The profile the hub is configured with.
    #[serde(default)]
    pub is_default: bool,
    /// The profile has the Ciel MCP server, so it can work in the mounted folders.
    #[serde(default)]
    pub workspace_tools: bool,
    pub status: AgentStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Ready,
    /// No `API_SERVER_KEY` in the profile: Hermes refuses such profiles.
    NoKey,
    KeyRefused,
    /// The gateway does not serve this profile (`gateway.multiplex_profiles` off, or parked).
    NotServed,
    /// Hermes did not answer; also what an unknown status from a newer hub reads as.
    #[serde(other)]
    Offline,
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
    /// The agent waits for the user before running a command.
    Approval {
        id: String,
        command: String,
        #[serde(default)]
        description: String,
        /// Answers Hermes accepts: `once`, `session`, `always`, `deny`.
        choices: Vec<String>,
    },
    /// The request was answered, here or elsewhere, or ran out of time.
    ApprovalOver {
        id: String,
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
    /// Emitted by the client only, before the events of a round: the id `resume_chat` takes.
    /// The events that follow start from the beginning of the answer.
    Started {
        round: String,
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

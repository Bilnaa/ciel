//! Plain data the application keeps, saves and passes around.

use crate::workspaces::RepoRow;
use ciel_core::client::HubClient;
use ciel_core::protocol::{AgentInfo, ChatEvent, ChatMode, WorkspaceInfo};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// OpenCode `features/settings` pages exposed by Ciel (real settings only).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsPage {
    Appearance,
    Connection,
    Agents,
    Workspace,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Chat,
    Settings,
}

/// OpenCode side region (`features/panels`): New Tab launchers, Review, Open file.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum SidePanel {
    Launcher,
    Review,
    Files,
    File(String),
    Terminal,
}

#[derive(Clone)]
pub(crate) enum ContextMenuTarget {
    SessionTab(usize),
    Workspace(String),
    ChatArea,
    /// Submenu that snoozes the sessions until one of the presets.
    SnoozeMenu(Vec<usize>),
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ToolStep {
    #[serde(default)]
    pub(crate) call_id: Option<String>,
    pub(crate) tool: String,
    #[serde(default)]
    pub(crate) preview: String,
    #[serde(default)]
    pub(crate) running: bool,
    #[serde(default)]
    pub(crate) duration: f64,
    #[serde(default)]
    pub(crate) error: bool,
    /// A step still marked as running when the app was closed: the turn is gone.
    #[serde(default)]
    pub(crate) interrupted: bool,
}

/// What the client knows about one `MEDIA:` attachment.
pub(crate) enum MediaState {
    Loading,
    Image(rune::Pixels),
    Unsupported,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Message {
    pub(crate) id: usize,
    pub(crate) role: String,
    pub(crate) content: String,
    /// Absolute paths the agent emitted as `MEDIA:<path>` lines (resolved through the hub).
    #[serde(default)]
    pub(crate) media: Vec<String>,
    #[serde(default)]
    pub(crate) tools: Vec<ToolStep>,
    #[serde(default)]
    pub(crate) reasoning: String,
    #[serde(default)]
    pub(crate) duration_s: f64,
    #[serde(default)]
    pub(crate) output_tokens: u64,
    #[serde(default)]
    pub(crate) input_tokens: u64,
    /// Mode the round ran in; a finished Plan answer offers to carry the plan out.
    #[serde(default)]
    pub(crate) mode: ChatMode,
    /// Hermes finished the answer: not stopped, failed or cut short.
    #[serde(default)]
    pub(crate) complete: bool,
}

pub(crate) fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Splits the `MEDIA:<abs path>` lines the Hermes gateway appends to a reply (the same
/// convention that attaches files on Discord) out of the displayed text.
pub(crate) fn split_media(content: &str) -> (String, Vec<String>) {
    let mut body: Vec<&str> = Vec::new();
    let mut media: Vec<String> = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("MEDIA:") {
            let path = rest
                .trim()
                .trim_matches(|c| c == '`' || c == '"' || c == '\'');
            if !path.is_empty()
                && !path.starts_with("http://")
                && !path.starts_with("https://")
                && !media.iter().any(|m| m == path)
            {
                media.push(path.to_string());
            }
            continue;
        }
        body.push(line);
    }
    let mut text = body.join("\n");
    while text.ends_with('\n') {
        text.pop();
    }
    (text, media)
}

pub(crate) fn relative_age(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let d = now_ts() - ts;
    if d < 60 {
        "now".to_string()
    } else if d < 3600 {
        format!("{}m", d / 60)
    } else if d < 86_400 {
        format!("{}h", d / 3600)
    } else {
        format!("{}d", d / 86_400)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SessionRecord {
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) session_id: Option<String>,
    pub(crate) workspace_id: Option<String>,
    pub(crate) messages: Vec<Message>,
    #[serde(default)]
    pub(crate) updated_at: i64,
    /// When the session was settled (epoch seconds), as T3 Code's `settledAt`: the thread left
    /// the active list for the Settled shelf. `settled_at.is_some()` means settled.
    #[serde(default)]
    pub(crate) settled_at: Option<i64>,
    /// Snoozed until then (epoch seconds): hidden from the active list until the time passes.
    #[serde(default)]
    pub(crate) snoozed_until: Option<i64>,
    /// Per-session opt-out of auto-settle (`autoSettleDisabledAt` in T3 Code).
    #[serde(default)]
    pub(crate) auto_settle_disabled: bool,
    /// Hermes profile the session talks to; `None` = the one the hub is configured with. Fixed
    /// once the session has messages: each profile keeps its own history.
    #[serde(default)]
    pub(crate) agent: Option<String>,
    #[serde(default)]
    pub(crate) mode: ChatMode,
    /// Hub round still writing the last answer, picked back up if the application restarts.
    #[serde(default)]
    pub(crate) round: Option<String>,
}

/// Inactivity after which a session settles itself, in days. T3 Code defaults to 7
/// (`DEFAULT_SIDEBAR_AUTO_SETTLE_AFTER_DAYS`); 0 turns auto-settle off.
pub(crate) fn default_auto_settle_days() -> u32 {
    7
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct PersistedState {
    #[serde(default)]
    pub(crate) workspaces: Vec<WorkspaceInfo>,
    pub(crate) sessions: Vec<SessionRecord>,
    pub(crate) active_session: usize,
    pub(crate) dark_override: Option<bool>,
    #[serde(default)]
    pub(crate) chat_w: f32,
    #[serde(default = "default_auto_settle_days")]
    pub(crate) auto_settle_days: u32,
    /// Delete sessions without asking (T3 Code's `confirmThreadDelete`, inverted).
    #[serde(default)]
    pub(crate) skip_delete_confirm: bool,
    /// The setup assistant was completed or skipped once: do not show it again on launch.
    #[serde(default)]
    pub(crate) setup_done: bool,
    /// Agents offered in the composer; `None` = never chosen, only the hub's own.
    #[serde(default)]
    pub(crate) enabled_agents: Option<Vec<String>>,
    /// Agent picked last, which new sessions start with.
    #[serde(default)]
    pub(crate) last_agent: Option<String>,
}

pub(crate) enum UiEvent {
    Workspaces(Result<Vec<WorkspaceInfo>, String>),
    Mounted(Result<WorkspaceInfo, String>),
    /// An event of a chat round, with the number of the round.
    Round(u64, ChatEvent),
    /// A round ended: the Hermes session it ran in, or why it failed.
    RoundOver(u64, Result<Option<String>, String>),
    /// Round and request an answer was sent for, and why it did not get through.
    ApprovalSent(u64, String, Result<(), String>),
    /// Session and message of a round that could not be stopped, and why.
    StopFailed(String, usize, String),
    /// `None` = the hub predates agents and modes.
    Agents {
        hub: String,
        res: Result<Option<Vec<AgentInfo>>, String>,
    },
    /// Onboarding: `POST /pair` + authenticated check; carries (hub url, token).
    Paired(Result<(String, String), String>),
    RenameDone(Result<String, String>),
    FoldersDone(Result<(), String>),
    ReposDone(Result<Vec<RepoRow>, String>),
    MediaLoaded {
        path: String,
        state: MediaState,
    },
    SessionTitle {
        session_id: String,
        title: String,
    },
    /// Legacy one-shot terminal output, kept for the non-interactive pane.
    #[allow(dead_code)]
    TermOutput {
        cmd: String,
        output: String,
        exit_code: i32,
    },
    TermChunk(Arc<ciel_terminal::TerminalSnapshot>),
    /// The undo window of a settle or a snooze ran out.
    UndoExpired,
}

impl Message {
    pub(crate) fn append_error(&mut self, err: &str) {
        // The same failure at every launch is said once.
        if self.content.ends_with(&format!("[error] {err}")) {
            return;
        }
        if !self.content.is_empty() {
            self.content.push_str("\n\n");
        }
        self.content.push_str(&format!("[error] {err}"));
    }
}

/// A prompt written while its session was busy, with everything it was written for.
pub(crate) struct QueuedPrompt {
    pub(crate) session: String,
    pub(crate) workspace: Option<String>,
    pub(crate) agent: Option<String>,
    pub(crate) prompt: String,
    pub(crate) mode: ChatMode,
}

/// A chat round in progress. Each session has at most one.
pub(crate) struct Round {
    /// Events still in the channel from a round that is over match no id and are dropped.
    pub(crate) id: u64,
    pub(crate) session: String,
    /// Hub the round was sent to: Settings may name another one since.
    pub(crate) client: HubClient,
    pub(crate) abort: Option<tokio::task::AbortHandle>,
    /// `None` for a round picked up after a restart: how long it took is not known.
    pub(crate) started: Option<std::time::Instant>,
    /// Last time the answer was written to disk.
    pub(crate) saved: std::time::Instant,
    /// What the agent is doing, shown under the answer.
    pub(crate) status: String,
    /// Commands waiting for the user's word, oldest first.
    pub(crate) approvals: Vec<Approval>,
}

pub(crate) struct Approval {
    pub(crate) id: String,
    pub(crate) command: String,
    pub(crate) description: String,
    pub(crate) choices: Vec<String>,
    /// An answer is on its way.
    pub(crate) sending: bool,
    pub(crate) error: Option<String>,
}

pub(crate) fn new_session_record(workspace_id: Option<String>) -> SessionRecord {
    SessionRecord {
        key: format!("desk-{}", &uuid::Uuid::new_v4().to_string()[..8]),
        title: "New session".to_string(),
        session_id: None,
        workspace_id,
        messages: Vec::new(),
        updated_at: now_ts(),
        settled_at: None,
        snoozed_until: None,
        auto_settle_disabled: false,
        agent: None,
        mode: ChatMode::default(),
        round: None,
    }
}

use crate::agents::{self, AgentRoute};
use crate::protocol::{
    slugify, AgentInfo, AgentStatus, CallRequest, ChatEvent, ChatMode, ChatRequest,
    RegisterRequest, SessionSummary, ToolRequest, ToolResponse, WorkspaceInfo,
};
use anyhow::Result;
use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post, put},
    Json, Router,
};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot, Mutex, Notify};
use tokio_stream::wrappers::ReceiverStream;

#[derive(Debug, Clone)]
pub struct HubConfig {
    pub token: String,
    pub hermes_url: String,
    pub hermes_key: String,
    pub hermes_db: Option<PathBuf>,
    pub echo_mode: bool,
    /// Where the hub keeps user state (workspace names, linked folders); `None` = next
    /// to config.toml.
    pub state_dir: Option<PathBuf>,
    /// Root of the Hermes installation whose profiles are offered as agents; `None` = only the
    /// configured one.
    pub hermes_home: Option<PathBuf>,
}

struct WorkspaceEntry {
    info: WorkspaceInfo,
    queue: VecDeque<Queued>,
    notify: Arc<Notify>,
    pending: HashMap<String, oneshot::Sender<ToolResponse>>,
}

/// A tool call waiting for its mount loop, with what it needs to be checked again on delivery.
struct Queued {
    req: ToolRequest,
    /// When the caller stops waiting.
    deadline: std::time::Instant,
    grant: Option<String>,
}

/// Next call to hand to the mount loop. A change accepted before an Ask or Plan round started
/// must not run during it: it is answered with a refusal instead.
fn next_request(ws: &mut WorkspaceEntry, rounds: &Rounds) -> Option<ToolRequest> {
    while let Some(mut q) = ws.queue.pop_front() {
        // Nobody waits for the answer any more: it must not run.
        if ws
            .pending
            .get(&q.req.req_id)
            .is_none_or(|tx| tx.is_closed())
        {
            ws.pending.remove(&q.req.req_id);
            continue;
        }
        if q.req.op == "exec" {
            // The time spent in the queue counts, or a command reported as timed out goes on.
            let left = q
                .deadline
                .saturating_duration_since(std::time::Instant::now());
            let asked = q.req.args["timeout"].as_u64().unwrap_or(60);
            if let Some(args) = q.req.args.as_object_mut() {
                args.insert("timeout".into(), json!(asked.min(left.as_secs()).max(1)));
            }
        }
        if READ_OPS.contains(&q.req.op.as_str()) || rounds.may_change(q.grant.as_deref()) {
            return Some(q.req);
        }
        if let Some(tx) = ws.pending.remove(&q.req.req_id) {
            let _ = tx.send(ToolResponse {
                workspace_id: ws.info.id.clone(),
                req_id: q.req.req_id,
                ok: false,
                data: None,
                error: Some(READ_ONLY_REFUSAL.to_string()),
            });
        }
    }
    None
}

/// Event log of one chat round. The `POST /chat` stream and any `GET /chat/run/{id}?after=N`
/// subscriber read the same buffer, so a dropped SSE connection resumes at the last event it
/// saw instead of losing the round. Finished rounds stay around for `RUN_TTL` so the client's
/// reconnect still finds them.
struct ChatRun {
    events: std::sync::Mutex<Vec<String>>,
    seq: tokio::sync::watch::Sender<u64>,
    done: std::sync::atomic::AtomicBool,
    finished_at: std::sync::Mutex<Option<std::time::Instant>>,
    /// Session key the client sent, which `POST /chat/stop` names.
    session_key: String,
    stop: std::sync::Mutex<StopState>,
    /// Approvals Hermes is waiting for: id, and the `execution_generation` it wants back.
    approvals: std::sync::Mutex<Vec<(String, Option<u64>)>>,
}

/// Stopping a round, including one Hermes has not given a run id yet.
#[derive(Default)]
struct StopState {
    asked: bool,
    /// The Hermes run while it is going.
    run: Option<(AgentRoute, String)>,
}

/// How long a finished round stays resumable: the application may be reopened hours later.
const RUN_TTL: Duration = Duration::from_secs(24 * 3600);

impl ChatRun {
    fn new(session_key: &str) -> Arc<Self> {
        let (seq, _) = tokio::sync::watch::channel(0u64);
        Arc::new(Self {
            events: std::sync::Mutex::new(Vec::new()),
            seq,
            done: std::sync::atomic::AtomicBool::new(false),
            finished_at: std::sync::Mutex::new(None),
            session_key: session_key.to_string(),
            stop: std::sync::Mutex::default(),
            approvals: std::sync::Mutex::default(),
        })
    }

    fn push(&self, ev: &ChatEvent) {
        let mut events = self.events.lock().unwrap();
        if let Ok(text) = serde_json::to_string(ev) {
            events.push(text);
        }
        let _ = self.seq.send(events.len() as u64);
    }

    /// Tells the application a request is over, once.
    fn approval_over(&self, id: &str) {
        let mut waiting = self.approvals.lock().unwrap();
        let before = waiting.len();
        waiting.retain(|(w, _)| w != id);
        if waiting.len() < before {
            self.push(&ChatEvent::ApprovalOver { id: id.to_string() });
        }
    }

    fn finish(&self) {
        *self.finished_at.lock().unwrap() = Some(std::time::Instant::now());
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.seq.send(self.events.lock().unwrap().len() as u64);
    }

    fn snapshot(&self) -> (Vec<String>, bool) {
        (
            self.events.lock().unwrap().clone(),
            self.done.load(std::sync::atomic::Ordering::SeqCst),
        )
    }
}

/// Operations that cannot change anything on the user's machine. Everything else, including an
/// operation added later, counts as a change.
const READ_OPS: [&str; 6] = ["ls", "repos", "read", "search", "git_diff", "git_status"];

/// Chat rounds in progress, by grant.
///
/// Hermes does not tell an MCP server which conversation a tool call comes from, so the hub
/// cannot look up the mode of the caller. Instead every round gets a random grant, and only a
/// Build round is told its own. While an Ask or Plan round runs, a change needs the grant of a
/// running Build round. Grants die with their round: one left in a transcript is worthless.
#[derive(Default)]
struct Rounds(std::sync::Mutex<HashMap<String, ChatMode>>);

impl Rounds {
    fn start(self: &Arc<Self>, mode: ChatMode) -> RoundGuard {
        let grant = uuid::Uuid::new_v4().simple().to_string();
        self.0.lock().unwrap().insert(grant.clone(), mode);
        RoundGuard {
            rounds: self.clone(),
            grant,
        }
    }

    fn may_change(&self, grant: Option<&str>) -> bool {
        let rounds = self.0.lock().unwrap();
        grant.is_some_and(|g| rounds.get(g) == Some(&ChatMode::Build))
            || !rounds.values().any(|m| m.read_only())
    }
}

/// Ends its round when dropped, whichever way the round ends.
struct RoundGuard {
    rounds: Arc<Rounds>,
    grant: String,
}

impl Drop for RoundGuard {
    fn drop(&mut self) {
        self.rounds.0.lock().unwrap().remove(&self.grant);
    }
}

/// Closes the event log when dropped, so a round that fails early ends its stream too.
struct FinishOnDrop(Arc<ChatRun>);

impl Drop for FinishOnDrop {
    fn drop(&mut self) {
        self.0.finish();
    }
}

/// Hermes calls it `prompt_id`; before sessions had an authority it was `request_id`.
fn approval_id(v: &Value) -> Option<&str> {
    let id = v["prompt_id"].as_str().or(v["request_id"].as_str());
    id.filter(|id| !id.is_empty())
}

/// Reads an approval request. One without an id is left out: the answer could reach another
/// command.
fn approval_event(log: &Arc<ChatRun>, v: &Value) -> Option<ChatEvent> {
    let id = approval_id(v)?;
    let choices: Vec<String> = v["choices"]
        .as_array()?
        .iter()
        .filter_map(|c| c.as_str().map(String::from))
        .collect();
    let generation = v["execution_generation"].as_u64();
    log.approvals
        .lock()
        .unwrap()
        .push((id.to_string(), generation));
    // Hermes gives up after a while without saying so in the stream.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let left = v["deadline_at"].as_f64().map_or(300.0, |at| at - now);
    let wait = Duration::from_secs_f64(left.clamp(0.0, 86_400.0));
    let (weak, timed) = (Arc::downgrade(log), id.to_string());
    tokio::spawn(async move {
        tokio::time::sleep(wait).await;
        if let Some(log) = weak.upgrade() {
            log.approval_over(&timed);
        }
    });
    Some(ChatEvent::Approval {
        id: id.to_string(),
        command: v["command"].as_str().unwrap_or("").to_string(),
        description: v["description"].as_str().unwrap_or("").to_string(),
        choices,
    })
}

/// Asks Hermes to interrupt a run. A run it no longer knows counts as stopped.
async fn stop_run(http: &reqwest::Client, route: &AgentRoute, run_id: &str) -> Result<(), String> {
    let status = http
        .post(format!("{}/v1/runs/{run_id}/stop", route.base))
        .bearer_auth(&route.key)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .status();
    if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
        Ok(())
    } else {
        Err(format!("Hermes HTTP {status}"))
    }
}

/// Session a run writes to. Hermes leaves it out of the answer to `POST /v1/runs`, and moves a
/// long conversation to another session when it compresses it.
async fn run_session(http: &reqwest::Client, route: &AgentRoute, run_id: &str) -> Option<String> {
    let resp = http
        .get(format!("{}/v1/runs/{run_id}", route.base))
        .bearer_auth(&route.key)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    let v: Value = resp.json().await.ok()?;
    let sid = v["session_id"].as_str().filter(|s| !s.is_empty())?;
    Some(sid.to_string())
}

/// Waits until Hermes reports the run as over. The event stream can break while the agent keeps
/// working, and a read-only round must stay read-only until then. A run still going after an
/// hour is asked to stop, and waited for all the same. If Hermes refuses the key for a minute
/// (it was changed), the run can never be followed again: the wait ends there.
async fn wait_run_end(http: &reqwest::Client, route: &AgentRoute, run_id: &str) {
    let mut refused = 0;
    for poll in 1u32.. {
        let sent = http
            .get(format!("{}/v1/runs/{run_id}", route.base))
            .bearer_auth(&route.key)
            .timeout(Duration::from_secs(10))
            .send()
            .await;
        if let Ok(resp) = sent {
            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                return;
            }
            refused = if matches!(resp.status().as_u16(), 401 | 403) {
                refused + 1
            } else {
                0
            };
            if refused >= 30 {
                eprintln!("Hermes refuses the key of a running round: no longer following it");
                return;
            }
            let v: Value = resp.json().await.unwrap_or_default();
            // `unknown`: Hermes was killed during the run, and does not replay it.
            if matches!(
                v["status"].as_str(),
                Some("completed" | "failed" | "cancelled" | "interrupted" | "unknown")
            ) {
                return;
            }
        }
        if poll % 1800 == 0 {
            let _ = stop_run(http, route, run_id).await;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Drops rounds that finished more than `RUN_TTL` ago.
fn prune_runs(map: &mut HashMap<String, Arc<ChatRun>>) {
    map.retain(|_, run| match *run.finished_at.lock().unwrap() {
        Some(t) => t.elapsed() < RUN_TTL,
        None => true,
    });
}

/// SSE view of a run from event index `after`; ends after the `Done` event.
fn sse_from_run(run: Arc<ChatRun>, after: usize) -> Response {
    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(256);
    tokio::spawn(async move {
        let mut seq = run.seq.subscribe();
        let mut next = after;
        loop {
            let (events, done) = run.snapshot();
            while next < events.len() {
                if tx
                    .send(Ok(Event::default().data(events[next].clone())))
                    .await
                    .is_err()
                {
                    return;
                }
                next += 1;
            }
            if done {
                return;
            }
            if seq.changed().await.is_err() {
                return;
            }
        }
    });
    Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Tags a stream response with the round id the client needs to resume it.
fn with_round_header(mut resp: Response, round_id: &str) -> Response {
    if let Ok(v) = axum::http::HeaderValue::from_str(round_id) {
        resp.headers_mut().insert("x-chat-run", v);
    }
    resp
}

pub struct HubState {
    cfg: HubConfig,
    workspaces: Mutex<HashMap<String, WorkspaceEntry>>,
    /// User-chosen workspace labels, keyed by workspace id. They win over the name a mount
    /// loop sends on every re-registration and survive a hub restart (file-backed).
    names: Mutex<HashMap<String, String>>,
    names_file: PathBuf,
    /// Folders tied to a workspace besides its root (T3 Code's trackedFolders), keyed by
    /// workspace id, file-backed for the same reasons as `names`.
    folders: Mutex<HashMap<String, Vec<String>>>,
    folders_file: PathBuf,
    sessions: Mutex<HashMap<String, String>>,
    chats: Mutex<HashMap<String, Arc<ChatRun>>>,
    rounds: Arc<Rounds>,
    http: reqwest::Client,
    /// `<state dir>/pairing.json`. Read on every `POST /pair` so `ciel init --rotate-pair`
    /// takes effect without restarting the hub; a missing file disables the route.
    pairing_file: PathBuf,
    /// Failed `/pair` attempts: (count in the current window, window start).
    pair_guard: Mutex<PairGuard>,
}

/// Bad pairing attempts allowed per window before the route answers 429.
const PAIR_MAX_FAILURES: u32 = 8;
/// Length of the bad-attempt window.
const PAIR_WINDOW_SECS: f64 = 60.0;

#[derive(Default)]
struct PairGuard {
    failures: u32,
    window_start: f64,
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// A mount loop beats every 15 s; give it four missed beats before calling it gone.
const STALE_SECS: f64 = 60.0;

/// Drops registrations whose mount loop stopped beating (a closed app, a killed `connect`).
fn prune_stale(map: &mut HashMap<String, WorkspaceEntry>) {
    let now = now_secs();
    map.retain(|_, e| now - e.info.last_seen <= STALE_SECS);
}

fn default_state_dir() -> PathBuf {
    crate::config::Config::path()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default()
}

impl HubState {
    pub fn new(cfg: HubConfig) -> Arc<Self> {
        let state_dir = cfg.state_dir.clone().unwrap_or_else(default_state_dir);
        let names_file = state_dir.join("workspace-names.json");
        let folders_file = state_dir.join("workspace-folders.json");
        let names: HashMap<String, String> = std::fs::read_to_string(&names_file)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let folders: HashMap<String, Vec<String>> = std::fs::read_to_string(&folders_file)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let pairing_file = state_dir.join("pairing.json");
        Arc::new(Self {
            cfg,
            workspaces: Mutex::new(HashMap::new()),
            names: Mutex::new(names),
            names_file,
            folders: Mutex::new(folders),
            folders_file,
            sessions: Mutex::new(HashMap::new()),
            chats: Mutex::new(HashMap::new()),
            rounds: Arc::default(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(600))
                .build()
                .expect("reqwest client"),
            pairing_file,
            pair_guard: Mutex::new(PairGuard::default()),
        })
    }

    /// Read from disk each time: a profile added to Hermes needs no hub restart.
    async fn agent_routes(self: &Arc<Self>) -> Vec<AgentRoute> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || {
            let cfg = &state.cfg;
            // The profiles on this disk are only those of a Hermes running here. Their keys
            // must not be sent to another machine.
            let home = cfg
                .hermes_home
                .as_deref()
                .filter(|_| agents::is_loopback(&cfg.hermes_url));
            agents::routes(
                home,
                &cfg.hermes_url,
                &cfg.hermes_key,
                cfg.hermes_db.as_deref(),
            )
        })
        .await
        .unwrap_or_default()
    }

    /// `None` = the configured profile.
    async fn agent_route(self: &Arc<Self>, id: Option<&str>) -> Option<AgentRoute> {
        let mut all = self.agent_routes().await.into_iter();
        match id.filter(|i| !i.is_empty()) {
            Some(id) => all.find(|a| a.info.id == id),
            None => all.next(),
        }
    }

    fn check_auth(&self, headers: &HeaderMap) -> bool {
        if self.cfg.token.is_empty() {
            return true;
        }
        headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .map(|t| t == self.cfg.token)
            .unwrap_or(false)
    }
}

pub fn router(state: Arc<HubState>) -> Router {
    Router::new()
        .route("/health", get(health))
        // The one unauthenticated route: a 4 KiB body is more than a code or a token ever needs.
        .route(
            "/pair",
            post(pair_endpoint).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/workspaces", get(list_workspaces))
        .route("/workspaces/{id}/call", post(call_workspace))
        .route("/workspaces/{id}/name", put(rename_workspace))
        .route("/workspaces/{id}/folders", put(set_workspace_folders))
        .route("/agent/register", post(agent_register))
        .route("/agent/unregister", post(agent_unregister))
        .route("/agent/poll", get(agent_poll))
        .route("/agent/heartbeat", post(agent_heartbeat))
        .route("/agent/reply", post(agent_reply))
        .route("/chat", post(chat_endpoint))
        .route("/chat/run/{run_id}", get(chat_run))
        .route("/chat/stop", post(chat_stop))
        .route("/chat/approval", post(chat_approval))
        .route("/agents", get(list_agents))
        .route("/sessions", get(list_sessions))
        .route("/session-title", get(session_title))
        .route("/media", get(media_file))
        .with_state(state)
}

pub async fn serve(host: &str, port: u16, cfg: HubConfig) -> Result<()> {
    let state = HubState::new(cfg);
    let pairing = crate::pairing::read_pairing_file(&state.pairing_file).is_some();
    let app = router(state);
    let addr = format!("{host}:{port}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    eprintln!("ciel hub listening on http://{addr}");
    if pairing {
        eprintln!("pairing enabled (POST /pair)");
    }
    axum::serve(listener, app).await?;
    Ok(())
}

async fn health(State(state): State<Arc<HubState>>) -> impl IntoResponse {
    let count = {
        let mut map = state.workspaces.lock().await;
        prune_stale(&mut map);
        map.len()
    };
    Json(json!({
        "ok": true,
        "workspaces": count,
        "backend": if state.cfg.echo_mode { "echo" } else { "hermes" }
    }))
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
}

/// Exchanges a pairing code (printed by `ciel init`) for the hub token.
/// Unauthenticated by design — it is the one door a fresh client may knock on — and rate
/// limited on wrong codes so the short code cannot be brute-forced online.
async fn pair_endpoint(
    State(state): State<Arc<HubState>>,
    Json(body): Json<PairRequest>,
) -> Response {
    let Some(expected) = crate::pairing::read_pairing_file(&state.pairing_file) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "pairing_disabled"})),
        )
            .into_response();
    };
    {
        let mut guard = state.pair_guard.lock().await;
        let now = now_secs();
        if now - guard.window_start > PAIR_WINDOW_SECS {
            guard.failures = 0;
            guard.window_start = now;
        }
        if guard.failures >= PAIR_MAX_FAILURES {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"ok": false, "error": "too_many_attempts"})),
            )
                .into_response();
        }
        if !crate::pairing::code_matches(&expected, &body.code) {
            guard.failures += 1;
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"ok": false, "error": "invalid_code"})),
            )
                .into_response();
        }
    }
    Json(json!({"ok": true, "token": state.cfg.token})).into_response()
}

async fn list_agents(State(state): State<Arc<HubState>>, headers: HeaderMap) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let probes = state.agent_routes().await.into_iter().map(|route| {
        let state = state.clone();
        async move {
            let status = if state.cfg.echo_mode {
                AgentStatus::Ready
            } else {
                agents::probe(&state.http, &route).await
            };
            AgentInfo {
                status,
                ..route.info
            }
        }
    });
    let list = futures_util::future::join_all(probes).await;
    Json(json!({"ok": true, "agents": list})).into_response()
}

async fn list_workspaces(State(state): State<Arc<HubState>>, headers: HeaderMap) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let mut map = state.workspaces.lock().await;
    prune_stale(&mut map);
    let mut list: Vec<WorkspaceInfo> = map.values().map(|e| e.info.clone()).collect();
    list.sort_by(|a, b| a.id.cmp(&b.id));
    Json(json!({"ok": true, "workspaces": list})).into_response()
}

#[derive(Deserialize)]
struct RenameReq {
    name: String,
}

/// Set the label the user sees for a workspace (T3's custom project title). It overrides the
/// name the mount loop sends on every re-registration and is written to disk so it survives
/// a hub restart.
async fn rename_workspace(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<RenameReq>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "empty name"})),
        )
            .into_response();
    }
    {
        let mut names = state.names.lock().await;
        names.insert(id.clone(), name.clone());
        if let Ok(raw) = serde_json::to_string_pretty(&*names) {
            if let Some(parent) = state.names_file.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(e) = std::fs::write(&state.names_file, raw) {
                eprintln!("ciel: could not save workspace names: {e}");
            }
        }
    }
    let mut map = state.workspaces.lock().await;
    if let Some(entry) = map.get_mut(&id) {
        entry.info.name = name.clone();
    }
    Json(json!({"ok": true, "name": name})).into_response()
}

#[derive(Deserialize)]
struct FoldersReq {
    folders: Vec<String>,
}

/// Link folders to a workspace (T3 Code's trackedFolders). The mount's executor is told on
/// its next heartbeat, so the agent may then read, write and run inside them too.
async fn set_workspace_folders(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<FoldersReq>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let root = {
        let map = state.workspaces.lock().await;
        map.get(&id).map(|e| e.info.root.clone())
    };
    let mut folders: Vec<String> = Vec::new();
    for raw in req.folders {
        let f = raw.trim().trim_end_matches(['/', '\\']).to_string();
        if f.is_empty() || !std::path::Path::new(&f).is_absolute() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": format!("not an absolute folder: {raw}")})),
            )
                .into_response();
        }
        if root.as_deref() == Some(f.as_str()) || folders.contains(&f) {
            continue;
        }
        folders.push(f);
        if folders.len() >= 32 {
            break;
        }
    }
    {
        let mut stored = state.folders.lock().await;
        // Kept even when empty: "no linked folder" is a choice the user made, and it must
        // win over the folders a mount declares when it restarts.
        stored.insert(id.clone(), folders.clone());
        if let Ok(raw) = serde_json::to_string_pretty(&*stored) {
            if let Some(parent) = state.folders_file.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(e) = std::fs::write(&state.folders_file, raw) {
                eprintln!("ciel: could not save workspace folders: {e}");
            }
        }
    }
    let mut map = state.workspaces.lock().await;
    if let Some(entry) = map.get_mut(&id) {
        entry.info.folders = folders.clone();
    }
    Json(json!({"ok": true, "folders": folders})).into_response()
}

async fn agent_register(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let ws_id = slugify(
        req.id
            .as_deref()
            .unwrap_or(&format!("{}-{}", req.host, req.name)),
    );
    let mut info = WorkspaceInfo {
        id: ws_id.clone(),
        name: req.name,
        host: req.host,
        os: req.os,
        root: req.root,
        folders: req.folders,
        read_only: req.read_only,
        no_exec: req.no_exec,
        last_seen: now_secs(),
    };
    {
        let names = state.names.lock().await;
        if let Some(custom) = names.get(&ws_id) {
            info.name = custom.clone();
        }
    }
    {
        let folders = state.folders.lock().await;
        if let Some(list) = folders.get(&ws_id) {
            info.folders = list.clone();
        }
    }
    let mut map = state.workspaces.lock().await;
    if let Some(existing) = map.get_mut(&ws_id) {
        existing.info = info.clone();
    } else {
        map.insert(
            ws_id,
            WorkspaceEntry {
                info: info.clone(),
                queue: VecDeque::new(),
                notify: Arc::new(Notify::new()),
                pending: HashMap::new(),
            },
        );
    }
    Json(json!({"ok": true, "workspace": info})).into_response()
}

#[derive(Deserialize)]
struct UnregisterReq {
    id: String,
}

async fn agent_unregister(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<UnregisterReq>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let mut map = state.workspaces.lock().await;
    let removed = map.remove(&req.id).is_some();
    Json(json!({"ok": true, "removed": removed})).into_response()
}

/// Keeps a registration alive while its mount loop is busy (a long `remote_exec`
/// stops the poll, not the process).
async fn agent_heartbeat(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<UnregisterReq>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let mut map = state.workspaces.lock().await;
    match map.get_mut(&req.id) {
        Some(ws) => {
            ws.info.last_seen = now_secs();
            // The agent picks up linked-folder edits from here (see run_mount_loop).
            Json(json!({"ok": true, "folders": ws.info.folders})).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "workspace not registered"})),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct PollQuery {
    id: String,
    timeout: Option<u64>,
}

async fn agent_poll(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Query(q): Query<PollQuery>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let timeout = Duration::from_secs(q.timeout.unwrap_or(25).clamp(1, 60));
    let notify = {
        let mut map = state.workspaces.lock().await;
        let Some(ws) = map.get_mut(&q.id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "workspace not registered"})),
            )
                .into_response();
        };
        ws.info.last_seen = now_secs();
        if let Some(req) = next_request(ws, &state.rounds) {
            return Json(json!({"ok": true, "request": req})).into_response();
        }
        ws.notify.clone()
    };

    let _ = tokio::time::timeout(timeout, notify.notified()).await;
    let mut map = state.workspaces.lock().await;
    let Some(ws) = map.get_mut(&q.id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "workspace not registered"})),
        )
            .into_response();
    };
    ws.info.last_seen = now_secs();
    if let Some(req) = next_request(ws, &state.rounds) {
        Json(json!({"ok": true, "request": req})).into_response()
    } else {
        StatusCode::NO_CONTENT.into_response()
    }
}

async fn agent_reply(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(resp): Json<ToolResponse>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let mut map = state.workspaces.lock().await;
    if let Some(ws) = map.get_mut(&resp.workspace_id) {
        if let Some(tx) = ws.pending.remove(&resp.req_id) {
            let _ = tx.send(resp);
            return Json(json!({"ok": true})).into_response();
        }
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({"ok": false, "error": "unknown request"})),
    )
        .into_response()
}

async fn call_workspace(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Path(ws_id): Path<String>,
    Json(mut req): Json<CallRequest>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let grant = req
        .args
        .as_object_mut()
        .and_then(|a| a.remove("grant"))
        .and_then(|g| g.as_str().map(String::from));
    if !READ_OPS.contains(&req.op.as_str()) && !state.rounds.may_change(grant.as_deref()) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": READ_ONLY_REFUSAL})),
        )
            .into_response();
    }
    let req_id = uuid::Uuid::new_v4().to_string();
    let timeout = Duration::from_secs(req.timeout.clamp(1, 600));
    let (tx, rx) = oneshot::channel();
    {
        let mut map = state.workspaces.lock().await;
        prune_stale(&mut map);
        let Some(ws) = map.get_mut(&ws_id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "workspace not found"})),
            )
                .into_response();
        };
        ws.pending.insert(req_id.clone(), tx);
        ws.queue.push_back(Queued {
            req: ToolRequest {
                req_id: req_id.clone(),
                op: req.op,
                args: req.args,
            },
            deadline: std::time::Instant::now() + timeout,
            grant,
        });
        ws.notify.notify_one();
    }

    match tokio::time::timeout(timeout, rx).await {
        Ok(Ok(resp)) => Json(resp).into_response(),
        Ok(Err(_)) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": "agent disconnected"})),
        )
            .into_response(),
        Err(_) => {
            let mut map = state.workspaces.lock().await;
            if let Some(ws) = map.get_mut(&ws_id) {
                ws.pending.remove(&req_id);
                // Reported as failed: it must not run later.
                ws.queue.retain(|q| q.req.req_id != req_id);
            }
            (
                StatusCode::GATEWAY_TIMEOUT,
                Json(json!({"ok": false, "error": "tool call timed out"})),
            )
                .into_response()
        }
    }
}

fn build_workspace_context(ws: Option<&WorkspaceInfo>) -> String {
    match ws {
        Some(w) => format!(
            "Active remote workspace: id='{}', name='{}', host='{}', os='{}', root='{}'. \
             Use the remote_* MCP tools (remote_ls, remote_read, remote_write, remote_patch, \
             remote_search, remote_exec, remote_git_diff, remote_git_status) with workspace='{}' \
             to inspect, edit, and run commands directly on the user's machine.",
            w.id, w.name, w.host, w.os, w.root, w.id
        ),
        None => "No remote workspace is currently mounted.".to_string(),
    }
}

const READ_ONLY_REFUSAL: &str = "refused: an Ask or Plan round is running in Ciel, so changing \
files and running commands need the grant of a Build round. If you are in Ask or Plan mode, do \
not retry: answer with what you can read. Otherwise retry once that round is over.";

/// What the agent is told about the mode of this round.
fn mode_instructions(mode: ChatMode, grant: &str) -> String {
    match mode {
        ChatMode::Ask => "Mode: ASK, for this turn only. Answer the question. Read whatever you \
            need, but change nothing, on the user's machine or anywhere else: no file edits, no \
            commands with side effects, no commits, no messages sent. remote_write, remote_patch \
            and remote_exec are refused in this mode; do not look for a way around it. Do not \
            delegate to subagents or schedule anything: that work would outlive this turn."
            .to_string(),
        ChatMode::Plan => "Mode: PLAN, for this turn only. Read whatever you need, then reply \
            with an implementation plan: goal, approach, ordered steps naming exact files, how \
            to check the result, risks. Put the plan in your reply, not in a file. Change \
            nothing, on the user's machine or anywhere else, and do not start the work. \
            remote_write, remote_patch and remote_exec are refused in this mode; do not look for \
            a way around it. Do not delegate to subagents or schedule anything: that work \
            would outlive this turn. If the request is too vague to plan, ask one short question instead."
            .to_string(),
        ChatMode::Build => format!(
            "Mode: BUILD, for this turn. You may edit files and run commands. Pass grant='{grant}' \
             to every remote_write, remote_patch and remote_exec call; it is only valid during \
             this turn, so ignore older ones. Give it to any subagent that has to change files."
        ),
    }
}

async fn chat_endpoint(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<ChatRequest>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let ws_info = if let Some(ref wid) = req.workspace_id {
        let mut map = state.workspaces.lock().await;
        prune_stale(&mut map);
        map.get(wid).map(|w| w.info.clone())
    } else {
        None
    };
    let session_key = req
        .session_key
        .clone()
        .or_else(|| req.workspace_id.clone())
        .unwrap_or_else(|| "default".to_string());
    let client_key = session_key.clone();
    let Some(route) = state.agent_route(req.agent.as_deref()).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({
                "ok": false,
                "error": format!(
                    "agent '{}' no longer exists on the Hermes machine",
                    req.agent.unwrap_or_default()
                )
            })),
        )
            .into_response();
    };
    // Each profile has its own sessions: the same thread key must not mix two agents.
    let session_key = if route.info.is_default {
        session_key
    } else {
        format!("{}:{session_key}", route.info.id)
    };
    if req.mode.read_only() && !req.stream && !state.cfg.echo_mode {
        // Without a run id the hub cannot tell when the agent is done, so cannot hold the lock.
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "Ask and Plan modes need \"stream\": true"})),
        )
            .into_response();
    }
    let round_guard = state.rounds.start(req.mode);
    let context = format!(
        "{}\n\n{}",
        build_workspace_context(ws_info.as_ref()),
        mode_instructions(req.mode, &round_guard.grant)
    );

    if state.cfg.echo_mode {
        let ws_id = ws_info.as_ref().map(|w| w.id.as_str()).unwrap_or("none");
        let reply = format!("[echo:{ws_id}] {}", req.message);
        let sid = req
            .session_id
            .unwrap_or_else(|| format!("echo-{session_key}"));
        if req.stream {
            let round_id = uuid::Uuid::new_v4().to_string();
            let round = ChatRun::new(&client_key);
            round.push(&ChatEvent::Delta {
                content: reply.clone(),
            });
            round.push(&ChatEvent::Done {
                session_id: Some(sid),
                reply,
                input_tokens: 0,
                output_tokens: 0,
            });
            round.finish();
            {
                let mut chats = state.chats.lock().await;
                prune_runs(&mut chats);
                chats.insert(round_id.clone(), round.clone());
            }
            return with_round_header(sse_from_run(round, 0), &round_id);
        }
        return Json(json!({"ok": true, "reply": reply, "session_id": sid})).into_response();
    }

    if route.key.is_empty() {
        let error = if route.info.is_default {
            "HERMES_API_KEY not configured on hub".to_string()
        } else {
            format!(
                "agent '{}' has no API_SERVER_KEY in its .env",
                route.info.id
            )
        };
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": error})),
        )
            .into_response();
    }

    let existing_sid = match req.session_id.clone() {
        Some(s) if !s.is_empty() => Some(s),
        _ => state.sessions.lock().await.get(&session_key).cloned(),
    };

    let body = json!({
        "model": "hermes-agent",
        "stream": req.stream,
        "messages": [
            {"role": "system", "content": context},
            {"role": "user", "content": req.message}
        ]
    });

    let mut http_req = state
        .http
        .post(format!("{}/v1/chat/completions", route.base))
        .bearer_auth(&route.key)
        .header(
            "X-Hermes-Session-Key",
            format!("desk-{}", slugify(&session_key)),
        )
        .json(&body);
    if let Some(ref sid) = existing_sid {
        http_req = http_req.header("X-Hermes-Session-Id", sid);
    }

    if !req.stream {
        match http_req.send().await {
            Ok(resp) => {
                let status = resp.status();
                let new_sid = resp
                    .headers()
                    .get("x-hermes-session-id")
                    .and_then(|v| v.to_str().ok())
                    .map(String::from)
                    .or(existing_sid);
                if !status.is_success() {
                    let detail = resp.text().await.unwrap_or_default();
                    return (StatusCode::BAD_GATEWAY, Json(json!({"ok": false, "error": format!("Hermes HTTP {status}: {detail}")}))).into_response();
                }
                let val: Value = resp.json().await.unwrap_or(json!({}));
                let reply = val["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                if let Some(ref sid) = new_sid {
                    state.sessions.lock().await.insert(session_key, sid.clone());
                }
                Json(json!({"ok": true, "reply": reply, "session_id": new_sid})).into_response()
            }
            Err(e) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({"ok": false, "error": e.to_string()})),
            )
                .into_response(),
        }
    } else {
        // The round gets an id up front: the client sends it back to /chat/run/{id} to resume
        // the stream after a drop, and this first stream is just an early subscriber.
        let round_id = uuid::Uuid::new_v4().to_string();
        let round = ChatRun::new(&client_key);
        {
            let mut chats = state.chats.lock().await;
            prune_runs(&mut chats);
            chats.insert(round_id.clone(), round.clone());
        }
        let log = round.clone();
        let state_clone = state.clone();
        let msg_text = req.message.clone();
        let context_text = context.clone();
        let session_key_clone = session_key.clone();
        tokio::spawn(async move {
            let _round = round_guard;
            let _finish = FinishOnDrop(log.clone());
            let base = &route.base;
            let runs_url = format!("{base}/v1/runs");
            let mut run_body = json!({
                "model": "hermes-agent",
                "input": msg_text,
                "instructions": context_text,
            });
            if let Some(ref sid) = existing_sid {
                run_body["session_id"] = json!(sid);
            }
            let create_resp = state_clone
                .http
                .post(&runs_url)
                .bearer_auth(&route.key)
                .header(
                    "X-Hermes-Session-Key",
                    format!("desk-{}", slugify(&session_key_clone)),
                )
                .json(&run_body)
                .send()
                .await;
            let create_resp = match create_resp {
                Ok(r) => r,
                Err(e) => {
                    let ev = ChatEvent::Error {
                        error: e.to_string(),
                    };
                    log.push(&ev);
                    return;
                }
            };
            if !create_resp.status().is_success() {
                let status = create_resp.status();
                let detail = create_resp.text().await.unwrap_or_default();
                let ev = ChatEvent::Error {
                    error: format!("Hermes /v1/runs HTTP {status}: {detail}"),
                };
                log.push(&ev);
                return;
            }
            let created: Value = create_resp.json().await.unwrap_or(json!({}));
            let run_id = created["run_id"].as_str().unwrap_or("").to_string();
            let new_sid = created["session_id"]
                .as_str()
                .map(String::from)
                .or(existing_sid);
            if run_id.is_empty() {
                let ev = ChatEvent::Error {
                    error: "Hermes /v1/runs returned empty run_id".to_string(),
                };
                log.push(&ev);
                return;
            }
            let stop_now = {
                let mut stop = log.stop.lock().unwrap();
                stop.run = Some((route.clone(), run_id.clone()));
                stop.asked
            };
            if stop_now {
                // The user is already told it is stopped: insist.
                for _ in 0..5 {
                    match stop_run(&state_clone.http, &route, &run_id).await {
                        Ok(()) => break,
                        Err(e) => eprintln!("could not stop the round: {e}"),
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            let events_url = format!("{base}/v1/runs/{run_id}/events");
            let resp = match state_clone
                .http
                .get(&events_url)
                .bearer_auth(&route.key)
                .timeout(Duration::from_secs(6 * 3600))
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    let ev = ChatEvent::Error {
                        error: e.to_string(),
                    };
                    log.push(&ev);
                    log.finish();
                    wait_run_end(&state_clone.http, &route, &run_id).await;
                    log.stop.lock().unwrap().run = None;
                    return;
                }
            };
            if !resp.status().is_success() {
                let status = resp.status();
                let detail = resp.text().await.unwrap_or_default();
                let ev = ChatEvent::Error {
                    error: format!("Hermes events HTTP {status}: {detail}"),
                };
                log.push(&ev);
                log.finish();
                wait_run_end(&state_clone.http, &route, &run_id).await;
                log.stop.lock().unwrap().run = None;
                return;
            }
            let mut full_reply = String::new();
            let mut input_tokens: u64 = 0;
            let mut output_tokens: u64 = 0;
            let mut buf = String::new();
            // Why the answer is not whole, unless Hermes says the run completed or failed.
            let mut cut = Some("the connection to Hermes was lost before the end of the answer");
            let mut stream = resp.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let Ok(bytes) = chunk else { break };
                buf.push_str(&String::from_utf8_lossy(&bytes));
                while let Some(pos) = buf.find('\n') {
                    let line = buf[..pos].trim().to_string();
                    buf.drain(..=pos);
                    let Some(data) = line.strip_prefix("data:") else {
                        continue;
                    };
                    let data = data.trim();
                    if data.is_empty() || data == "[DONE]" {
                        continue;
                    }
                    let Ok(v) = serde_json::from_str::<Value>(data) else {
                        continue;
                    };
                    let kind = v["event"].as_str().unwrap_or("");
                    let out_ev = match kind {
                        "message.delta" => {
                            let delta = v["delta"].as_str().unwrap_or("");
                            if delta.is_empty() {
                                None
                            } else {
                                full_reply.push_str(delta);
                                Some(ChatEvent::Delta {
                                    content: delta.to_string(),
                                })
                            }
                        }
                        "tool.started" => Some(ChatEvent::ToolStart {
                            call_id: v["tool_call_id"].as_str().map(String::from),
                            tool: v["tool"].as_str().unwrap_or("tool").to_string(),
                            preview: v["preview"].as_str().unwrap_or("").to_string(),
                        }),
                        "tool.completed" => Some(ChatEvent::ToolComplete {
                            call_id: v["tool_call_id"].as_str().map(String::from),
                            tool: v["tool"].as_str().unwrap_or("tool").to_string(),
                            duration: v["duration"].as_f64().unwrap_or(0.0),
                            error: v["error"].as_bool().unwrap_or(false),
                            preview: v["preview"].as_str().unwrap_or("").to_string(),
                        }),
                        "reasoning.available" => {
                            let t = v["text"].as_str().unwrap_or("");
                            if t.is_empty() {
                                None
                            } else {
                                Some(ChatEvent::Reasoning {
                                    text: t.to_string(),
                                })
                            }
                        }
                        "approval.request" => approval_event(&log, &v),
                        "approval.responded" | "approval.settled" => {
                            if let Some(id) = approval_id(&v) {
                                log.approval_over(id);
                            }
                            None
                        }
                        "run.cancelled" | "run.interrupted" => {
                            cut = Some("the round was stopped");
                            None
                        }
                        "run.failed" => {
                            cut = None;
                            let err = v["error"].as_str().unwrap_or("run failed").to_string();
                            Some(ChatEvent::Error { error: err })
                        }
                        "run.completed" => {
                            cut = None;
                            if full_reply.is_empty() {
                                if let Some(out) = v["output"].as_str() {
                                    full_reply.push_str(out);
                                }
                            }
                            if let Some(u) = v.get("usage") {
                                input_tokens = u["input_tokens"].as_u64().unwrap_or(0);
                                output_tokens = u["output_tokens"].as_u64().unwrap_or(0);
                            }
                            None
                        }
                        _ => None,
                    };
                    if let Some(ev) = out_ev {
                        log.push(&ev);
                    }
                }
            }
            if let Some(error) = cut {
                log.push(&ChatEvent::Error {
                    error: error.to_string(),
                });
            }
            let sid = run_session(&state_clone.http, &route, &run_id)
                .await
                .or(new_sid);
            if let Some(ref sid) = sid {
                state_clone
                    .sessions
                    .lock()
                    .await
                    .insert(session_key_clone, sid.clone());
            }
            let done = ChatEvent::Done {
                session_id: sid,
                reply: full_reply,
                input_tokens,
                output_tokens,
            };
            log.push(&done);
            log.finish();
            wait_run_end(&state_clone.http, &route, &run_id).await;
            log.stop.lock().unwrap().run = None;
        });
        with_round_header(sse_from_run(round.clone(), 0), &round_id)
    }
}

#[derive(Deserialize)]
struct RunQuery {
    #[serde(default)]
    after: usize,
}

/// Resumes a chat round from event index `after` (T3 Connect's reconnection idea applied to a
/// chat stream): a dropped connection costs one request, not the answer.
async fn chat_run(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Path(run_id): Path<String>,
    Query(q): Query<RunQuery>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let run = state.chats.lock().await.get(&run_id).cloned();
    match run {
        Some(r) => sse_from_run(r, q.after),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "round expired or unknown"})),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct StopReq {
    session_key: String,
}

/// Interrupts the rounds of a session in Hermes. Dropping the stream alone leaves the agent at
/// work, and an Ask or Plan round locking the folders.
async fn chat_stop(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<StopReq>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let runs: Vec<_> = state
        .chats
        .lock()
        .await
        .values()
        .filter(|r| r.session_key == req.session_key)
        .cloned()
        .collect();
    let mut error = None;
    for run in runs {
        let target = {
            let mut stop = run.stop.lock().unwrap();
            stop.asked = true;
            stop.run.clone()
        };
        if let Some((route, id)) = target {
            if let Err(e) = stop_run(&state.http, &route, &id).await {
                error = Some(e);
            }
        }
    }
    if let Some(error) = error {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": error})),
        )
            .into_response();
    }
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
struct ApprovalReq {
    session_key: String,
    id: String,
    choice: String,
}

/// Passes the user's answer on to the run that asked. 409: the request is already over.
async fn chat_approval(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<ApprovalReq>,
) -> Response {
    let fail = |status: StatusCode, error: String| {
        (status, Json(json!({"ok": false, "error": error}))).into_response()
    };
    if !state.check_auth(&headers) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized".to_string());
    }
    let waiting = |r: &ChatRun| {
        let approvals = r.approvals.lock().unwrap();
        approvals.iter().find(|(id, _)| *id == req.id).cloned()
    };
    let asked = {
        let chats = state.chats.lock().await;
        chats
            .values()
            .filter(|r| r.session_key == req.session_key)
            .find_map(|r| waiting(r).map(|(_, generation)| (r.clone(), generation)))
    };
    let target = asked.and_then(|(run, generation)| {
        let going = run.stop.lock().unwrap().run.clone();
        going.map(|(route, id)| (run, generation, route, id))
    });
    let Some((run, generation, route, run_id)) = target else {
        return fail(StatusCode::CONFLICT, "this request is over".to_string());
    };
    // Hermes refuses a body with fields it does not expect.
    let mut answer = json!({"choice": req.choice, "request_id": req.id});
    if let Some(generation) = generation {
        answer["execution_generation"] = json!(generation);
    }
    let sent = state
        .http
        .post(format!("{}/v1/runs/{run_id}/approval", route.base))
        .bearer_auth(&route.key)
        .json(&answer)
        .timeout(Duration::from_secs(10))
        .send()
        .await;
    match sent.map(|r| r.status()) {
        Ok(s) if s.is_success() => {
            run.approval_over(&req.id);
            Json(json!({"ok": true})).into_response()
        }
        // The run or the request is gone.
        Ok(StatusCode::NOT_FOUND | StatusCode::CONFLICT) => {
            run.approval_over(&req.id);
            fail(StatusCode::CONFLICT, "this request is over".to_string())
        }
        Ok(s) => fail(StatusCode::BAD_GATEWAY, format!("Hermes HTTP {s}")),
        Err(e) => fail(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

#[derive(Deserialize)]
struct MediaQuery {
    path: String,
}

/// Content type for an agent attachment, by extension (the `MEDIA:` protocol the Hermes
/// gateway uses on Discord and that the desktop client resolves through this endpoint).
fn mime_for(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("pdf") => "application/pdf",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") | Some("oga") => "audio/ogg",
        Some("m4a") => "audio/mp4",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("txt") | Some("md") | Some("log") => "text/plain; charset=utf-8",
        Some("json") => "application/json",
        Some("csv") => "text/csv; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Serves a file the agent attached with `MEDIA:<abs path>`: only regular files under the
/// hub user's home or `/tmp`, at most 64 MiB, and only with the hub token.
async fn media_file(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Query(q): Query<MediaQuery>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let raw = PathBuf::from(q.path.trim());
    if !raw.is_absolute() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "path must be absolute"})),
        )
            .into_response();
    }
    let Ok(canon) = tokio::fs::canonicalize(&raw).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "not found"})),
        )
            .into_response();
    };
    let mut roots: Vec<PathBuf> = vec![PathBuf::from("/tmp")];
    if let Ok(home) = std::env::var("HOME") {
        roots.push(PathBuf::from(home));
    }
    if !roots.iter().any(|root| canon.starts_with(root)) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": "path outside allowed roots"})),
        )
            .into_response();
    }
    let Ok(meta) = tokio::fs::metadata(&canon).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "not found"})),
        )
            .into_response();
    };
    if !meta.is_file() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "not a regular file"})),
        )
            .into_response();
    }
    if meta.len() > 64 * 1024 * 1024 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({"ok": false, "error": "file too large"})),
        )
            .into_response();
    }
    match tokio::fs::read(&canon).await {
        Ok(bytes) => (
            [(axum::http::header::CONTENT_TYPE, mime_for(&canon))],
            bytes,
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e.to_string()})),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct SessionsQuery {
    agent: Option<String>,
}

async fn list_sessions(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Query(q): Query<SessionsQuery>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let Some(db_path) = state
        .agent_route(q.agent.as_deref())
        .await
        .and_then(|a| a.db)
    else {
        return Json(json!({"ok": true, "sessions": []})).into_response();
    };
    if !db_path.is_file() {
        return Json(json!({"ok": true, "sessions": []})).into_response();
    }
    let Ok(conn) =
        rusqlite::Connection::open_with_flags(&db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return Json(json!({"ok": true, "sessions": []})).into_response();
    };
    let mut stmt = match conn.prepare(
        "SELECT id, COALESCE(title, id), COALESCE(last_activity_at, started_at, 0), COALESCE(message_count, 0) \
         FROM sessions WHERE source = 'api_server' AND COALESCE(archived, 0) = 0 \
         ORDER BY COALESCE(last_activity_at, started_at) DESC LIMIT 40",
    ) {
        Ok(s) => s,
        Err(_) => return Json(json!({"ok": true, "sessions": []})).into_response(),
    };
    let rows = stmt
        .query_map([], |r| {
            Ok(SessionSummary {
                session_id: r.get(0)?,
                title: r.get(1)?,
                updated_at: r.get(2)?,
                message_count: r.get(3)?,
            })
        })
        .ok()
        .map(|it| it.filter_map(Result::ok).collect::<Vec<_>>())
        .unwrap_or_default();
    Json(json!({"ok": true, "sessions": rows})).into_response()
}

/// Title Hermes keeps for a session (`sessions.title` in the profile's state.db), so the
/// desktop shows the same label as Discord instead of the first words of the prompt.
async fn session_title(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Query(q): Query<SessionQuery>,
) -> Response {
    if !state.check_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    let Some(db_path) = state
        .agent_route(q.agent.as_deref())
        .await
        .and_then(|a| a.db)
    else {
        return Json(json!({"ok": true, "title": null})).into_response();
    };
    if !db_path.is_file() {
        return Json(json!({"ok": true, "title": null})).into_response();
    }
    let Ok(conn) =
        rusqlite::Connection::open_with_flags(&db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return Json(json!({"ok": true, "title": null})).into_response();
    };
    let title: Option<String> = conn
        .query_row(
            "SELECT NULLIF(TRIM(COALESCE(title, '')), '') FROM sessions WHERE id = ?1",
            [&q.id],
            |r| r.get(0),
        )
        .ok()
        .flatten();
    Json(json!({"ok": true, "title": title})).into_response()
}

#[derive(Deserialize)]
struct SessionQuery {
    id: String,
    agent: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, last_seen: f64) -> WorkspaceEntry {
        WorkspaceEntry {
            info: WorkspaceInfo {
                id: id.to_string(),
                name: id.to_string(),
                host: "test".to_string(),
                os: "linux".to_string(),
                root: "/tmp".to_string(),
                folders: Vec::new(),
                read_only: false,
                no_exec: false,
                last_seen,
            },
            queue: VecDeque::new(),
            notify: Arc::new(Notify::new()),
            pending: HashMap::new(),
        }
    }

    #[test]
    fn a_read_only_round_blocks_changes_without_a_build_grant() {
        let rounds = Arc::new(Rounds::default());
        assert!(rounds.may_change(None));
        let build = rounds.start(ChatMode::Build);
        assert!(rounds.may_change(None));
        let ask = rounds.start(ChatMode::Ask);
        assert!(!rounds.may_change(None));
        assert!(!rounds.may_change(Some(&ask.grant)));
        assert!(rounds.may_change(Some(&build.grant)));
        let old = build.grant.clone();
        drop(build);
        assert!(!rounds.may_change(Some(&old)));
        drop(ask);
        assert!(rounds.may_change(None));
    }

    #[test]
    fn prune_stale_drops_silent_mounts_and_keeps_fresh_ones() {
        let now = now_secs();
        let mut map = HashMap::new();
        map.insert("fresh".to_string(), entry("fresh", now - 5.0));
        map.insert("gone".to_string(), entry("gone", now - STALE_SECS - 5.0));
        prune_stale(&mut map);
        assert!(map.contains_key("fresh"));
        assert!(!map.contains_key("gone"));
    }
}

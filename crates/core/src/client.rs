use crate::executor::Executor;
use crate::protocol::{
    AgentInfo, CallRequest, ChatEvent, ChatRequest, RegisterRequest, ToolRequest, ToolResponse,
    WorkspaceInfo,
};
use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::watch;

#[derive(Debug, Clone)]
pub struct HubClient {
    base_url: String,
    token: String,
    http: reqwest::Client,
}

impl HubClient {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        let base = base_url.into().trim_end_matches('/').to_string();
        Self {
            base_url: base,
            token: token.into(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(600))
                .build()
                .expect("reqwest client"),
        }
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.token.is_empty() {
            req
        } else {
            req.bearer_auth(&self.token)
        }
    }

    pub async fn health(&self) -> Result<Value> {
        let resp = self
            .http
            .get(format!("{}/health", self.base_url))
            .send()
            .await?;
        Ok(resp.json().await?)
    }

    /// Exchanges a pairing code for the hub token (first-run onboarding).
    pub async fn pair(&self, code: &str) -> Result<String> {
        let resp = self
            .http
            .post(format!("{}/pair", self.base_url))
            .json(&json!({ "code": code }))
            .send()
            .await?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        if !status.is_success() || v["ok"].as_bool() != Some(true) {
            let reason = v["error"].as_str().unwrap_or("pairing_failed");
            return Err(anyhow!("{reason}"));
        }
        Ok(v["token"].as_str().unwrap_or_default().to_string())
    }

    pub async fn list_workspaces(&self) -> Result<Vec<WorkspaceInfo>> {
        let resp = self
            .auth(self.http.get(format!("{}/workspaces", self.base_url)))
            .send()
            .await?;
        let status = resp.status();
        let v: Value = resp.json().await?;
        if !status.is_success() || v["ok"].as_bool() == Some(false) {
            return Err(anyhow!(
                "{}",
                v["error"].as_str().unwrap_or("workspace list refused")
            ));
        }
        let list = serde_json::from_value(v["workspaces"].clone()).unwrap_or_default();
        Ok(list)
    }

    /// Agents of the Hermes installation behind the hub. `None` when the hub predates agents and
    /// modes: it would ignore a read-only mode, so the caller must not offer one.
    pub async fn list_agents(&self) -> Result<Option<Vec<AgentInfo>>> {
        let resp = self
            .auth(self.http.get(format!("{}/agents", self.base_url)))
            .timeout(Duration::from_secs(15))
            .send()
            .await?;
        let status = resp.status();
        if status.as_u16() == 404 {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(anyhow!("agent list HTTP {status}"));
        }
        let v: Value = resp.json().await?;
        Ok(Some(serde_json::from_value(v["agents"].clone())?))
    }

    pub async fn register(&self, req: &RegisterRequest) -> Result<WorkspaceInfo> {
        let resp = self
            .auth(self.http.post(format!("{}/agent/register", self.base_url)))
            .json(req)
            .send()
            .await?;
        let v: Value = resp.json().await?;
        if v["ok"].as_bool() != Some(true) {
            return Err(anyhow!("register failed: {v}"));
        }
        Ok(serde_json::from_value(v["workspace"].clone())?)
    }

    /// Give a workspace the label the user sees (T3's custom title); it survives
    /// re-registrations and hub restarts.
    pub async fn rename_workspace(&self, ws_id: &str, name: &str) -> Result<()> {
        let resp = self
            .auth(
                self.http
                    .put(format!("{}/workspaces/{}/name", self.base_url, ws_id)),
            )
            .json(&json!({"name": name}))
            .send()
            .await?;
        let v: Value = resp.json().await?;
        if v["ok"].as_bool() != Some(true) {
            return Err(anyhow!("rename failed: {v}"));
        }
        Ok(())
    }

    pub async fn set_workspace_folders(&self, ws_id: &str, folders: &[String]) -> Result<()> {
        let resp = self
            .auth(
                self.http
                    .put(format!("{}/workspaces/{}/folders", self.base_url, ws_id)),
            )
            .json(&json!({"folders": folders}))
            .send()
            .await?;
        let v: Value = resp.json().await?;
        if v["ok"].as_bool() != Some(true) {
            return Err(anyhow!("set folders failed: {v}"));
        }
        Ok(())
    }

    pub async fn unregister(&self, ws_id: &str) -> Result<()> {
        let _ = self
            .auth(
                self.http
                    .post(format!("{}/agent/unregister", self.base_url)),
            )
            .json(&json!({"id": ws_id}))
            .send()
            .await;
        Ok(())
    }

    pub async fn poll(&self, ws_id: &str, timeout: u64) -> Result<Option<ToolRequest>> {
        let resp = self
            .auth(self.http.get(format!("{}/agent/poll", self.base_url)))
            .query(&[("id", ws_id), ("timeout", &timeout.to_string())])
            .send()
            .await?;
        if resp.status().as_u16() == 204 {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(anyhow!("poll HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await?;
        let req = serde_json::from_value(v["request"].clone())?;
        Ok(Some(req))
    }

    pub async fn reply(&self, resp: &ToolResponse) -> Result<()> {
        self.auth(self.http.post(format!("{}/agent/reply", self.base_url)))
            .json(resp)
            .send()
            .await?;
        Ok(())
    }

    /// Tells the hub this mount is still alive; called while a tool call is running.
    /// Heartbeat; the reply carries the workspace's linked folders (the hub owns that
    /// list, so an edit from the app reaches the mount without restarting it).
    pub async fn heartbeat(&self, ws_id: &str) -> Result<Vec<String>> {
        let resp = self
            .auth(self.http.post(format!("{}/agent/heartbeat", self.base_url)))
            .json(&json!({"id": ws_id}))
            .send()
            .await?;
        let v: Value = resp.json().await?;
        if v["ok"].as_bool() != Some(true) {
            return Err(anyhow!("heartbeat failed: {v}"));
        }
        Ok(v["folders"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|f| f.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default())
    }

    pub async fn call_workspace(&self, ws_id: &str, req: &CallRequest) -> Result<Value> {
        let resp = self
            .auth(
                self.http
                    .post(format!("{}/workspaces/{ws_id}/call", self.base_url)),
            )
            .json(req)
            .send()
            .await?;
        Ok(resp.json().await?)
    }

    /// Downloads an attachment the agent emitted as `MEDIA:<path>` on the hub machine.
    pub async fn fetch_media(&self, path: &str) -> Result<Vec<u8>> {
        let resp = self
            .auth(self.http.get(format!("{}/media", self.base_url)))
            .query(&[("path", path)])
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(anyhow!("media HTTP {}", resp.status()));
        }
        Ok(resp.bytes().await?.to_vec())
    }

    /// Title Hermes gave a session, `None` while it has none yet.
    pub async fn fetch_session_title(
        &self,
        id: &str,
        agent: Option<&str>,
    ) -> Result<Option<String>> {
        let resp = self
            .auth(self.http.get(format!("{}/session-title", self.base_url)))
            .query(&[("id", id)])
            .query(&agent.map(|a| [("agent", a)]))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(anyhow!("session-title HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await?;
        Ok(v.get("title")
            .and_then(|t| t.as_str())
            .map(|s| s.to_string()))
    }

    /// Interrupts the round a session has in progress, in Hermes too.
    pub async fn stop_chat(&self, session_key: &str) -> Result<()> {
        let resp = self
            .auth(self.http.post(format!("{}/chat/stop", self.base_url)))
            .json(&json!({ "session_key": session_key }))
            .timeout(Duration::from_secs(15))
            .send()
            .await?;
        let status = resp.status();
        if status.as_u16() == 404 {
            return Err(anyhow!("this hub is too old to stop a round"));
        }
        if !status.is_success() {
            let v: Value = resp.json().await.unwrap_or_default();
            let detail = v["error"].as_str().unwrap_or("no detail");
            return Err(anyhow!("HTTP {status}: {detail}"));
        }
        Ok(())
    }

    /// Answers an approval request. `false`: it was already over.
    pub async fn answer_approval(&self, session_key: &str, id: &str, choice: &str) -> Result<bool> {
        let resp = self
            .auth(self.http.post(format!("{}/chat/approval", self.base_url)))
            .json(&json!({ "session_key": session_key, "id": id, "choice": choice }))
            .timeout(Duration::from_secs(15))
            .send()
            .await?;
        let status = resp.status();
        if status.as_u16() == 409 {
            return Ok(false);
        }
        if !status.is_success() {
            let v: Value = resp.json().await.unwrap_or_default();
            let detail = v["error"].as_str().unwrap_or("no detail");
            return Err(anyhow!("HTTP {status}: {detail}"));
        }
        Ok(true)
    }

    /// Streams a chat round. The round runs on the hub and its events are logged there, so a
    /// connection drop is resumed at the last event received (`/chat/run/{round}?after=N`)
    /// instead of losing the answer — the reconnection behaviour of T3 Connect.
    pub async fn chat_stream<F>(&self, req: &ChatRequest, mut on_event: F) -> Result<Option<String>>
    where
        F: FnMut(ChatEvent),
    {
        let mut stream_req = req.clone();
        stream_req.stream = true;
        let resp = self
            .auth(self.http.post(format!("{}/chat", self.base_url)))
            .json(&stream_req)
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(anyhow!("chat HTTP {status}: {text}"));
        }
        let round = resp
            .headers()
            .get("x-chat-run")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let mut st = StreamState::default();
        if let Some(round) = &round {
            st.started = true;
            on_event(ChatEvent::Started {
                round: round.clone(),
            });
        }
        let mut outcome = pump_sse(resp, &mut st, &mut on_event).await;
        // The connection broke (or closed) before Done: resume the same round with backoff.
        if let Some(round) = round.as_deref() {
            for attempt in 0..RESUME_ATTEMPTS {
                if st.done {
                    break;
                }
                let wait = 300 * u64::from((attempt + 1).min(6));
                on_event(ChatEvent::Reconnecting {
                    attempt: attempt + 1,
                    max: RESUME_ATTEMPTS,
                });
                tokio::time::sleep(Duration::from_millis(wait)).await;
                match self.follow_round(round, &mut st, &mut on_event).await {
                    Some(res) => outcome = res,
                    None => break,
                }
            }
            if st.done {
                outcome = Ok(());
            }
        }
        outcome?;
        if !st.done {
            return Err(anyhow!(
                "the hub closed the stream before the end of the answer"
            ));
        }
        Ok(st.session_id)
    }

    /// Picks up a round started by a process that is gone, from the beginning of its answer.
    /// A round the hub no longer has ends on `ChatEvent::Error`; `Err` means the hub could not
    /// be reached, and the round may still be there later.
    pub async fn resume_chat<F>(&self, round: &str, mut on_event: F) -> Result<Option<String>>
    where
        F: FnMut(ChatEvent),
    {
        let mut st = StreamState::default();
        let mut outcome = Ok(());
        for attempt in 0..RESUME_ATTEMPTS {
            if attempt > 0 {
                on_event(ChatEvent::Reconnecting {
                    attempt,
                    max: RESUME_ATTEMPTS,
                });
                let wait = 300 * u64::from(attempt.min(6));
                tokio::time::sleep(Duration::from_millis(wait)).await;
            }
            match self.follow_round(round, &mut st, &mut on_event).await {
                Some(res) => outcome = res,
                None => {
                    on_event(ChatEvent::Error {
                        error: "the rest of this answer is no longer on the hub".to_string(),
                    });
                    return Ok(None);
                }
            }
            if st.done {
                return Ok(st.session_id);
            }
        }
        outcome?;
        Err(anyhow!(
            "the hub closed the stream before the end of the answer"
        ))
    }

    /// One connection to a round, from the first event not seen yet. `None`: the hub does not
    /// know the round.
    async fn follow_round<F>(
        &self,
        round: &str,
        st: &mut StreamState,
        on_event: &mut F,
    ) -> Option<Result<()>>
    where
        F: FnMut(ChatEvent),
    {
        let sent = self
            .auth(self.http.get(format!("{}/chat/run/{round}", self.base_url)))
            .query(&[("after", st.seen.to_string())])
            .send()
            .await;
        match sent {
            Ok(r) if r.status().is_success() => {
                st.buf.clear();
                if !st.started {
                    st.started = true;
                    on_event(ChatEvent::Started {
                        round: round.to_string(),
                    });
                }
                Some(pump_sse(r, st, on_event).await)
            }
            Ok(r) if r.status().as_u16() == 404 => None,
            Ok(r) => Some(Err(anyhow!("chat HTTP {}", r.status()))),
            Err(e) => Some(Err(e.into())),
        }
    }
}

/// Connections tried before a dropped round is reported as lost.
const RESUME_ATTEMPTS: u32 = 12;

/// Progress through one chat round's SSE stream, kept across reconnects.
#[derive(Default)]
struct StreamState {
    /// Partial line of the current connection; cleared on resume (events are line-aligned).
    buf: String,
    /// Events consumed so far; `after=<seen>` asks the hub for the next one.
    seen: usize,
    session_id: Option<String>,
    done: bool,
    /// `ChatEvent::Started` was emitted.
    started: bool,
}

async fn pump_sse<F>(resp: reqwest::Response, st: &mut StreamState, on_event: &mut F) -> Result<()>
where
    F: FnMut(ChatEvent),
{
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk?;
        st.buf.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(pos) = st.buf.find('\n') {
            let line = st.buf[..pos].trim().to_string();
            st.buf.drain(..=pos);
            if let Some(data) = line.strip_prefix("data:") {
                let data = data.trim();
                if data.is_empty() {
                    continue;
                }
                // Counted even when a newer hub sends a kind we do not know, or a resume would
                // replay events already shown.
                st.seen += 1;
                if let Ok(ev) = serde_json::from_str::<ChatEvent>(data) {
                    // A failed round is over: the hub closes its stream, nothing to resume.
                    if matches!(ev, ChatEvent::Error { .. }) {
                        st.done = true;
                    }
                    if let ChatEvent::Done {
                        session_id: ref sid,
                        ..
                    } = ev
                    {
                        st.session_id = sid.clone();
                        st.done = true;
                    }
                    on_event(ev);
                }
            }
        }
    }
    Ok(())
}

/// Host name used when a mount loop has to re-register itself.
fn host_name() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| {
            std::fs::read_to_string("/proc/sys/kernel/hostname")
                .ok()
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty())
        })
        .unwrap_or_else(|| "local".to_string())
}

/// Registration request describing an executor, under an existing workspace id.
fn register_request_for(ws_id: &str, executor: &Executor, name: &str) -> RegisterRequest {
    let root = executor.root();
    RegisterRequest {
        id: Some(ws_id.to_string()),
        name: name.to_string(),
        folders: executor.extra_roots(),
        host: host_name(),
        os: std::env::consts::OS.to_string(),
        root: root.to_string_lossy().to_string(),
        read_only: executor.is_read_only(),
        no_exec: executor.is_no_exec(),
    }
}

pub async fn run_mount_loop(
    client: HubClient,
    ws_id: String,
    executor: Executor,
    name: String,
    mut stop: watch::Receiver<bool>,
) {
    let mut executor = executor;
    // Linked-folder edits made from the app arrive on the heartbeat reply.
    let (folders_tx, mut folders_rx) = watch::channel::<Vec<String>>(executor.extra_roots());
    // Heartbeat task: a long `remote_exec` blocks the poll, not the process; without this
    // the hub would consider the mount dead after STALE_SECS and drop it.
    let beat = {
        let client = client.clone();
        let ws_id = ws_id.clone();
        let mut stop = stop.clone();
        let folders_tx = folders_tx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                }
                if *stop.borrow() {
                    break;
                }
                if let Ok(folders) = client.heartbeat(&ws_id).await {
                    if folders != *folders_tx.borrow() {
                        let _ = folders_tx.send(folders);
                    }
                }
            }
        })
    };
    loop {
        if *stop.borrow() {
            break;
        }
        if folders_rx.has_changed().unwrap_or(false) {
            let list = folders_rx.borrow_and_update().clone();
            executor.set_extra_roots(&list);
        }
        let polled = tokio::select! {
            _ = stop.changed() => break,
            res = client.poll(&ws_id, 25) => res,
        };
        match polled {
            Ok(Some(req)) => {
                // Unmounting also ends the command in progress.
                let res = tokio::select! {
                    _ = stop.changed() => break,
                    res = executor.execute(&req.op, &req.args) => res,
                };
                let tool_resp = match res {
                    Ok(data) => ToolResponse {
                        workspace_id: ws_id.clone(),
                        req_id: req.req_id,
                        ok: true,
                        data: Some(data),
                        error: None,
                    },
                    Err(e) => ToolResponse {
                        workspace_id: ws_id.clone(),
                        req_id: req.req_id,
                        ok: false,
                        data: None,
                        error: Some(e.to_string()),
                    },
                };
                let _ = client.reply(&tool_resp).await;
            }
            Ok(None) => {}
            Err(e) => {
                // 404 means the hub forgot us (it restarted, or our entry went stale):
                // announce the mount again instead of polling a ghost forever.
                if e.to_string().contains("404") {
                    let _ = client
                        .register(&register_request_for(&ws_id, &executor, &name))
                        .await;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
    beat.abort();
    let _ = client.unregister(&ws_id).await;
}

use crate::executor::Executor;
use crate::protocol::{
    CallRequest, ChatEvent, ChatRequest, RegisterRequest, ToolRequest, ToolResponse, WorkspaceInfo,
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

    pub async fn list_workspaces(&self) -> Result<Vec<WorkspaceInfo>> {
        let resp = self
            .auth(self.http.get(format!("{}/workspaces", self.base_url)))
            .send()
            .await?;
        let v: Value = resp.json().await?;
        let list = serde_json::from_value(v["workspaces"].clone()).unwrap_or_default();
        Ok(list)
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
    pub async fn heartbeat(&self, ws_id: &str) -> Result<()> {
        self.auth(self.http.post(format!("{}/agent/heartbeat", self.base_url)))
            .json(&json!({"id": ws_id}))
            .send()
            .await?;
        Ok(())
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
    pub async fn fetch_session_title(&self, id: &str) -> Result<Option<String>> {
        let resp = self
            .auth(self.http.get(format!("{}/session-title", self.base_url)))
            .query(&[("id", id)])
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
        let mut buf = String::new();
        let mut session_id = None;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            buf.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim().to_string();
                buf.drain(..=pos);
                if let Some(data) = line.strip_prefix("data:") {
                    let data = data.trim();
                    if data.is_empty() {
                        continue;
                    }
                    if let Ok(ev) = serde_json::from_str::<ChatEvent>(data) {
                        if let ChatEvent::Done {
                            session_id: ref sid,
                            ..
                        } = ev
                        {
                            session_id = sid.clone();
                        }
                        on_event(ev);
                    }
                }
            }
        }
        Ok(session_id)
    }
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
fn register_request_for(ws_id: &str, executor: &Executor) -> RegisterRequest {
    let root = executor.root();
    let name = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("workspace")
        .to_string();
    RegisterRequest {
        id: Some(ws_id.to_string()),
        name,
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
    mut stop: watch::Receiver<bool>,
) {
    // Heartbeat task: a long `remote_exec` blocks the poll, not the process; without this
    // the hub would consider the mount dead after STALE_SECS and drop it.
    let beat = {
        let client = client.clone();
        let ws_id = ws_id.clone();
        let mut stop = stop.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                }
                if *stop.borrow() {
                    break;
                }
                let _ = client.heartbeat(&ws_id).await;
            }
        })
    };
    loop {
        if *stop.borrow() {
            break;
        }
        let polled = tokio::select! {
            _ = stop.changed() => break,
            res = client.poll(&ws_id, 25) => res,
        };
        match polled {
            Ok(Some(req)) => {
                let res = executor.execute(&req.op, &req.args).await;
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
                        .register(&register_request_for(&ws_id, &executor))
                        .await;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
    beat.abort();
    let _ = client.unregister(&ws_id).await;
}

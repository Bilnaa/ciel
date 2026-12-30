//! Agents and modes, end to end against a stand-in Hermes API server.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use ciel_core::{
    client::{run_mount_loop, HubClient},
    executor::Executor,
    hub::{router, HubConfig, HubState},
    protocol::{AgentStatus, CallRequest, ChatEvent, ChatMode, ChatRequest, RegisterRequest},
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::watch;

#[derive(Default)]
struct Hermes {
    /// (path, instructions) of every run created.
    runs: Mutex<Vec<(String, String)>>,
    /// Whether the agent is done; the event stream always breaks before that.
    over: AtomicBool,
}

fn key_ok(headers: &HeaderMap, key: &str) -> bool {
    headers.get("authorization").and_then(|v| v.to_str().ok()) == Some(&format!("Bearer {key}"))
}

async fn models(headers: HeaderMap, uri: Uri) -> StatusCode {
    let key = match uri.path() {
        "/v1/models" => "root-key",
        "/p/coder/v1/models" => "coder-key",
        "/p/stale/v1/models" => "new-key",
        _ => return StatusCode::NOT_FOUND,
    };
    if key_ok(&headers, key) {
        StatusCode::OK
    } else {
        StatusCode::UNAUTHORIZED
    }
}

async fn create_run(
    State(h): State<Arc<Hermes>>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<Value>,
) -> Response {
    if !key_ok(&headers, "coder-key") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    h.runs.lock().unwrap().push((
        uri.path().to_string(),
        body["instructions"].as_str().unwrap_or("").to_string(),
    ));
    Json(json!({"run_id": "r1", "session_id": "s1"})).into_response()
}

async fn run_status(State(h): State<Arc<Hermes>>) -> Json<Value> {
    let over = h.over.load(Ordering::SeqCst);
    Json(json!({"status": if over { "completed" } else { "running" }}))
}

async fn stop_run(State(h): State<Arc<Hermes>>) {
    h.over.store(true, Ordering::SeqCst);
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

fn chat(mode: ChatMode, agent: &str) -> ChatRequest {
    ChatRequest {
        message: "hi".to_string(),
        workspace_id: Some("ws".to_string()),
        session_key: Some("k".to_string()),
        session_id: None,
        stream: true,
        agent: Some(agent.to_string()),
        mode,
    }
}

#[tokio::test]
async fn agents_are_listed_routed_and_locked_by_mode() {
    let hermes = Arc::new(Hermes::default());
    let hermes_url = serve(
        Router::new()
            .route("/v1/models", get(models))
            .route("/p/{profile}/v1/models", get(models))
            .route("/p/{profile}/v1/runs", post(create_run))
            .route("/p/{profile}/v1/runs/{id}", get(run_status))
            .route("/p/{profile}/v1/runs/{id}/stop", post(stop_run))
            .route(
                "/p/{profile}/v1/runs/{id}/events",
                get(|| async { "data: {\"event\":\"message.delta\",\"delta\":\"ok\"}\n\n" }),
            )
            .with_state(hermes.clone()),
    )
    .await;

    let dir = std::env::temp_dir().join(format!("ciel-modes-{}", uuid::Uuid::new_v4()));
    let home = dir.join("hermes");
    for (name, env) in [
        ("", "API_SERVER_KEY=root-key"),
        ("profiles/coder", "API_SERVER_KEY=coder-key"),
        ("profiles/stale", "API_SERVER_KEY=old-key"),
        ("profiles/unserved", "API_SERVER_KEY=x"),
        ("profiles/keyless", ""),
    ] {
        std::fs::create_dir_all(home.join(name)).unwrap();
        std::fs::write(home.join(name).join("config.yaml"), "").unwrap();
        std::fs::write(home.join(name).join(".env"), env).unwrap();
    }
    let hub_url = serve(router(HubState::new(HubConfig {
        token: "t".to_string(),
        hermes_url: format!("{hermes_url}/v1/chat/completions"),
        hermes_key: "root-key".to_string(),
        hermes_db: None,
        echo_mode: false,
        state_dir: None,
        hermes_home: Some(home.clone()),
    })))
    .await;
    let client = HubClient::new(hub_url.clone(), "t");

    let agents = client.list_agents().await.unwrap().unwrap();
    let got: Vec<_> = agents.iter().map(|a| (a.id.as_str(), a.status)).collect();
    assert_eq!(
        got,
        [
            ("default", AgentStatus::Ready),
            ("coder", AgentStatus::Ready),
            ("keyless", AgentStatus::NoKey),
            ("stale", AgentStatus::KeyRefused),
            ("unserved", AgentStatus::NotServed),
        ]
    );

    // A profile created while the hub runs shows up on the next listing.
    std::fs::create_dir_all(home.join("profiles/later")).unwrap();
    std::fs::write(home.join("profiles/later/config.yaml"), "").unwrap();
    let agents = client.list_agents().await.unwrap().unwrap();
    assert!(agents.iter().any(|a| a.id == "later"));

    let root = dir.join("work");
    std::fs::create_dir_all(&root).unwrap();
    client
        .register(&RegisterRequest {
            id: Some("ws".to_string()),
            name: "ws".to_string(),
            host: "h".to_string(),
            os: "linux".to_string(),
            root: root.to_string_lossy().to_string(),
            read_only: false,
            no_exec: false,
            folders: Vec::new(),
        })
        .await
        .unwrap();
    let (_stop, stop_rx) = watch::channel(false);
    tokio::spawn(run_mount_loop(
        client.clone(),
        "ws".to_string(),
        Executor::new(root.clone(), false, false).unwrap(),
        "ws".to_string(),
        stop_rx,
    ));
    let call = |op: &str, args: Value| {
        let client = client.clone();
        let req = CallRequest {
            op: op.to_string(),
            args,
            timeout: 10,
        };
        async move {
            client
                .call_workspace("ws", &req)
                .await
                .is_ok_and(|v| v["ok"] == true)
        }
    };
    let write = || json!({"path": "a.txt", "content": "x"});

    // Accepted now, but its mount only asks for work once an Ask round is running.
    client
        .register(&RegisterRequest {
            id: Some("slow".to_string()),
            name: "slow".to_string(),
            host: "h".to_string(),
            os: "linux".to_string(),
            root: root.to_string_lossy().to_string(),
            read_only: false,
            no_exec: false,
            folders: Vec::new(),
        })
        .await
        .unwrap();
    let late = tokio::spawn({
        let client = client.clone();
        let req = CallRequest {
            op: "write".to_string(),
            args: write(),
            timeout: 10,
        };
        async move { client.call_workspace("slow", &req).await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;

    // The answer stream ends early, but the agent is still at work: still read-only.
    let mut text = String::new();
    client
        .chat_stream(&chat(ChatMode::Ask, "coder"), |ev| {
            if let ChatEvent::Delta { content } = ev {
                text.push_str(&content);
            }
        })
        .await
        .unwrap();
    assert_eq!(text, "ok");
    assert!(call("ls", json!({"path": "."})).await);
    assert!(!call("write", write()).await);
    assert!(!call("exec", json!({"command": "touch b.txt"})).await);
    assert!(!call("patch", json!({"path": "a.txt"})).await);
    assert!(client.poll("slow", 1).await.unwrap().is_none());
    assert!(late.await.unwrap().is_ok_and(|v| v["ok"] == false));
    assert!(!root.join("a.txt").exists() && !root.join("b.txt").exists());

    // A Build round next to it works with its grant, and only with it.
    client
        .chat_stream(&chat(ChatMode::Build, "coder"), |_| {})
        .await
        .unwrap();
    let runs = hermes.runs.lock().unwrap().clone();
    assert_eq!(runs[0].0, "/p/coder/v1/runs");
    assert!(runs[0].1.contains("Mode: ASK") && !runs[0].1.contains("grant='"));
    let grant = runs[1]
        .1
        .split("grant='")
        .nth(1)
        .and_then(|r| r.split('\'').next())
        .unwrap();
    assert!(!call("write", write()).await);
    let mut args = write();
    args["grant"] = json!(grant);
    assert!(call("write", args).await);
    assert!(root.join("a.txt").exists());

    // A read-only round needs a run the hub can follow.
    let mut plain = chat(ChatMode::Ask, "coder");
    plain.stream = false;
    let status = reqwest::Client::new()
        .post(format!("{hub_url}/chat"))
        .bearer_auth("t")
        .json(&plain)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status.as_u16(), 400);

    // Stopping reaches Hermes; once it reports the runs over, the folder is writable again.
    client.stop_chat("k").await.unwrap();
    assert!(hermes.over.load(Ordering::SeqCst));
    let mut open = false;
    for _ in 0..50 {
        open = call("write", write()).await;
        if open {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(open);

    // An agent that is gone says so instead of falling back to another one.
    let err = client
        .chat_stream(&chat(ChatMode::Ask, "deleted"), |_| {})
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no longer exists"), "{err}");
    std::fs::remove_dir_all(dir).ok();
}

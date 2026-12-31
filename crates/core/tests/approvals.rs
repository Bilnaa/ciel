//! Approval requests, end to end against a stand-in Hermes API server.

use axum::{
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use ciel_core::{
    client::HubClient,
    hub::{router, HubConfig, HubState},
    protocol::{ChatEvent, ChatMode, ChatRequest},
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Default)]
struct Hermes {
    events: Mutex<Option<mpsc::UnboundedSender<String>>>,
    /// (run, body) of every answer received.
    answers: Mutex<Vec<(String, Value)>>,
}

impl Hermes {
    fn say(&self, ev: Value) {
        let line = format!("data: {ev}\n\n");
        self.events
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .send(line)
            .unwrap();
    }
}

async fn events(State(h): State<Arc<Hermes>>) -> Response {
    let (tx, rx) = mpsc::unbounded_channel::<String>();
    *h.events.lock().unwrap() = Some(tx);
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs_f64();
    for (id, left) in [("one", 60.0), ("gone", 60.0), ("slow", 1.0)] {
        h.say(
            json!({"event": "approval.request", "prompt_id": id, "execution_generation": 7,
            "command": "rm -rf dist", "description": "Deletes files",
            "choices": ["once", "deny"], "deadline_at": now + left}),
        );
    }
    // Without an id the answer could reach another command.
    h.say(json!({"event": "approval.request", "command": "d", "choices": ["once"]}));
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|l| (Ok::<_, std::io::Error>(l), rx))
    });
    Body::from_stream(stream).into_response()
}

async fn approval(
    State(h): State<Arc<Hermes>>,
    Path(run): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> StatusCode {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer key") {
        return StatusCode::UNAUTHORIZED;
    }
    let id = body["request_id"].clone();
    h.answers.lock().unwrap().push((run, body));
    if id == "gone" {
        return StatusCode::CONFLICT;
    }
    StatusCode::OK
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn requests_are_relayed_answered_and_expire() {
    let hermes = Arc::new(Hermes::default());
    let run = || async { Json(json!({"run_id": "r1", "session_id": "s1"})) };
    let hermes_url = serve(
        Router::new()
            .route("/v1/runs", post(run))
            .route(
                "/v1/runs/{id}",
                get(|| async { Json(json!({"status": "completed"})) }),
            )
            .route("/v1/runs/{id}/events", get(events))
            .route("/v1/runs/{id}/approval", post(approval))
            .with_state(hermes.clone()),
    )
    .await;
    let hub_url = serve(router(HubState::new(HubConfig {
        token: "t".to_string(),
        hermes_url: format!("{hermes_url}/v1/chat/completions"),
        hermes_key: "key".to_string(),
        hermes_db: None,
        echo_mode: false,
        state_dir: None,
        hermes_home: None,
    })))
    .await;
    let client = HubClient::new(hub_url.clone(), "t");

    let (tx, mut rx) = mpsc::unbounded_channel();
    let round = tokio::spawn({
        let client = client.clone();
        let req = ChatRequest {
            message: "hi".to_string(),
            workspace_id: None,
            session_key: Some("k".to_string()),
            session_id: None,
            stream: true,
            agent: None,
            mode: ChatMode::Build,
        };
        async move {
            client
                .chat_stream(&req, |ev| tx.send(ev).unwrap())
                .await
                .unwrap()
        }
    });
    let mut next = async || {
        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap()
    };
    assert!(matches!(next().await, ChatEvent::Started { .. }));
    for want in ["one", "gone", "slow"] {
        let ChatEvent::Approval { id, choices, .. } = next().await else {
            panic!("expected a request");
        };
        assert_eq!((id.as_str(), choices.len()), (want, 2));
    }

    // Only the session that was asked can answer, and only with the hub's token.
    assert!(!client
        .answer_approval("other", "one", "once")
        .await
        .unwrap());
    let stranger = HubClient::new(hub_url, "wrong");
    assert!(stranger.answer_approval("k", "one", "once").await.is_err());
    assert!(hermes.answers.lock().unwrap().is_empty());

    assert!(client.answer_approval("k", "one", "once").await.unwrap());
    assert!(!client.answer_approval("k", "one", "deny").await.unwrap());
    assert!(!client.answer_approval("k", "gone", "once").await.unwrap());
    assert_eq!(
        *hermes.answers.lock().unwrap(),
        [
            (
                "r1".to_string(),
                json!({"choice": "once", "request_id": "one", "execution_generation": 7})
            ),
            (
                "r1".to_string(),
                json!({"choice": "once", "request_id": "gone", "execution_generation": 7})
            ),
        ]
    );

    // Each request ends once: answered, already gone, out of time.
    for want in ["one", "gone", "slow"] {
        let ChatEvent::ApprovalOver { id } = next().await else {
            panic!("expected the end of a request");
        };
        assert_eq!(id, want);
    }
    hermes.say(json!({"event": "run.completed", "output": "done"}));
    // Hermes closes the stream at the end of a run.
    hermes.events.lock().unwrap().take();
    assert!(matches!(next().await, ChatEvent::Done { .. }));
    round.await.unwrap();
}

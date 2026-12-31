//! An application that quits mid-answer and picks the round up again at the next launch.

use axum::{
    body::Body,
    extract::State,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use ciel_core::{
    client::HubClient,
    hub::{router, HubConfig, HubState},
    protocol::{ChatEvent, ChatMode, ChatRequest},
};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, Notify};

async fn events(State(go_on): State<Arc<Notify>>) -> Response {
    let stream = futures_util::stream::unfold(0, move |step| {
        let go_on = go_on.clone();
        async move {
            let ev = match step {
                0 => json!({"event": "message.delta", "delta": "first "}),
                1 => {
                    go_on.notified().await;
                    json!({"event": "message.delta", "delta": "second"})
                }
                2 => json!({"event": "run.completed"}),
                _ => return None,
            };
            Some((Ok::<_, std::io::Error>(format!("data: {ev}\n\n")), step + 1))
        }
    });
    Body::from_stream(stream).into_response()
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn a_round_outlives_the_application() {
    let go_on = Arc::new(Notify::new());
    // Like Hermes: the session is in the state of the run, not in the answer that creates it.
    let hermes_url = serve(
        Router::new()
            .route("/v1/runs", post(|| async { Json(json!({"run_id": "r1"})) }))
            .route(
                "/v1/runs/{id}",
                get(|| async { Json(json!({"status": "completed", "session_id": "s1"})) }),
            )
            .route("/v1/runs/{id}/events", get(events))
            .with_state(go_on.clone()),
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
    let client = HubClient::new(hub_url, "t");

    let (tx, mut rx) = mpsc::unbounded_channel();
    let first = tokio::spawn({
        let client = client.clone();
        async move {
            let req = ChatRequest {
                message: "hi".to_string(),
                workspace_id: None,
                session_key: Some("k".to_string()),
                session_id: None,
                stream: true,
                agent: None,
                mode: ChatMode::Build,
            };
            let _ = client.chat_stream(&req, |ev| tx.send(ev).unwrap()).await;
        }
    });
    let mut next = async || {
        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap()
    };
    let ChatEvent::Started { round } = next().await else {
        panic!("expected the id of the round");
    };
    assert!(matches!(next().await, ChatEvent::Delta { .. }));
    first.abort();
    let _ = first.await;
    go_on.notify_one();

    let mut text = String::new();
    let sid = client
        .resume_chat(&round, |ev| {
            if let ChatEvent::Delta { content } = ev {
                text.push_str(&content);
            }
        })
        .await
        .unwrap();
    assert_eq!(text, "first second");
    assert_eq!(sid.as_deref(), Some("s1"));

    let mut lost = false;
    let gone = client.resume_chat("unknown", |ev| {
        lost |= matches!(ev, ChatEvent::Error { .. })
    });
    assert_eq!(gone.await.unwrap(), None);
    assert!(lost);
}

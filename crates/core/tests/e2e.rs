use hermes_desk_core::{
    client::{run_mount_loop, HubClient},
    executor::Executor,
    hub::{router, HubConfig, HubState},
    protocol::{CallRequest, ChatEvent, ChatRequest, RegisterRequest},
};
use serde_json::json;
use tokio::sync::watch;

#[tokio::test]
async fn test_hub_mount_call_and_sse_chat() {
    let cfg = HubConfig {
        token: "test-secret".to_string(),
        hermes_url: "http://127.0.0.1:1/unused".to_string(),
        hermes_key: String::new(),
        hermes_db: None,
        echo_mode: true,
    };
    let state = HubState::new(cfg);
    let app = router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let dir = std::env::temp_dir().join(format!("hermes-desk-e2e-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let executor = Executor::new(dir.clone(), false, false).unwrap();

    let client = HubClient::new(format!("http://{addr}"), "test-secret");
    let ws = client
        .register(&RegisterRequest {
            id: Some("mac-demo".to_string()),
            name: "demo".to_string(),
            host: "mac".to_string(),
            os: "macos".to_string(),
            root: dir.to_string_lossy().to_string(),
            read_only: false,
            no_exec: false,
        })
        .await
        .unwrap();

    let (stop_tx, stop_rx) = watch::channel(false);
    let handle = tokio::spawn(run_mount_loop(
        client.clone(),
        ws.id.clone(),
        executor,
        stop_rx,
    ));

    let write_res = client
        .call_workspace(
            &ws.id,
            &CallRequest {
                op: "write".to_string(),
                args: json!({"path": "note.txt", "content": "from remote\n"}),
                timeout: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(write_res["ok"], true);

    let exec_res = client
        .call_workspace(
            &ws.id,
            &CallRequest {
                op: "exec".to_string(),
                args: json!({"command": "cat note.txt"}),
                timeout: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(exec_res["ok"], true);
    assert!(exec_res["data"]["stdout"]
        .as_str()
        .unwrap()
        .contains("from remote"));

    let mut streamed = String::new();
    let sid = client
        .chat_stream(
            &ChatRequest {
                message: "ping".to_string(),
                workspace_id: Some(ws.id.clone()),
                session_key: Some("s1".to_string()),
                session_id: None,
                stream: true,
            },
            |ev| {
                if let ChatEvent::Delta { content } = ev {
                    streamed.push_str(&content);
                }
            },
        )
        .await
        .unwrap();
    assert_eq!(streamed, "[echo:mac-demo] ping");
    assert_eq!(sid.as_deref(), Some("echo-s1"));

    let _ = stop_tx.send(true);
    let _ = handle.await;
    std::fs::remove_dir_all(&dir).ok();
}

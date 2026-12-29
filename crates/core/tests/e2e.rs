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

/// A mount loop whose hub forgets it (restart) announces itself again, so the workspace
/// comes back by itself instead of lingering as a ghost.
#[tokio::test]
async fn test_mount_loop_re_registers_after_hub_restart() {
    let cfg = || HubConfig {
        token: "test-secret".to_string(),
        hermes_url: "http://127.0.0.1:1/unused".to_string(),
        hermes_key: String::new(),
        hermes_db: None,
        echo_mode: true,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let first = tokio::spawn(async move {
        axum::serve(listener, router(HubState::new(cfg())))
            .await
            .unwrap();
    });

    let dir = std::env::temp_dir().join(format!("hermes-desk-rereg-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let executor = Executor::new(dir.clone(), false, false).unwrap();
    let client = HubClient::new(format!("http://{addr}"), "test-secret");
    let ws = client
        .register(&RegisterRequest {
            id: Some("mac-rereg".to_string()),
            name: "rereg".to_string(),
            host: "mac".to_string(),
            os: "macos".to_string(),
            root: dir.to_string_lossy().to_string(),
            read_only: false,
            no_exec: false,
        })
        .await
        .unwrap();
    let (stop_tx, stop_rx) = watch::channel(false);
    let loop_handle = tokio::spawn(run_mount_loop(
        client.clone(),
        ws.id.clone(),
        executor,
        stop_rx,
    ));

    // Hub restart: the old state (and the registration) is gone.
    first.abort();
    let _ = first.await;
    let mut rebind = None;
    for _ in 0..40 {
        if let Ok(l) = tokio::net::TcpListener::bind(addr).await {
            rebind = Some(l);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    let listener = rebind.expect("port not released");
    tokio::spawn(async move {
        axum::serve(listener, router(HubState::new(cfg())))
            .await
            .unwrap();
    });

    let mut seen = false;
    for _ in 0..40 {
        let list = client.list_workspaces().await.unwrap_or_default();
        if list.iter().any(|w| w.id == ws.id) {
            seen = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    assert!(seen, "mount loop did not re-register after the hub restart");

    let res = client
        .call_workspace(
            &ws.id,
            &CallRequest {
                op: "write".to_string(),
                args: json!({"path": "back.txt", "content": "ok"}),
                timeout: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(res["ok"], true);

    let _ = stop_tx.send(true);
    let _ = loop_handle.await;
    std::fs::remove_dir_all(&dir).ok();
}

use ciel_core::{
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
        state_dir: None,
        hermes_home: None,
    };
    let state = HubState::new(cfg);
    let app = router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let dir = std::env::temp_dir().join(format!("ciel-e2e-{}", uuid::Uuid::new_v4()));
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
            folders: Vec::new(),
        })
        .await
        .unwrap();

    let (stop_tx, stop_rx) = watch::channel(false);
    let handle = tokio::spawn(run_mount_loop(
        client.clone(),
        ws.id.clone(),
        executor,
        ws.name.clone(),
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
                agent: None,
                mode: Default::default(),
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

/// A dropped chat stream resumes at the event after the last one received: a lost
/// connection costs a request, not the reply.
#[tokio::test]
async fn test_chat_round_resumes_after_drop() {
    use futures_util::StreamExt;
    let cfg = HubConfig {
        token: "test-secret".to_string(),
        hermes_url: "http://127.0.0.1:1/unused".to_string(),
        hermes_key: String::new(),
        hermes_db: None,
        echo_mode: true,
        state_dir: None,
        hermes_home: None,
    };
    let app = router(HubState::new(cfg));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let http = reqwest::Client::new();
    let base = format!("http://{addr}");

    // First connection: read the round id and only the first event, then drop the stream.
    let resp = http
        .post(format!("{base}/chat"))
        .bearer_auth("test-secret")
        .json(&json!({"message": "ping", "stream": true, "session_key": "resume"}))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let round = resp
        .headers()
        .get("x-chat-run")
        .and_then(|v| v.to_str().ok())
        .expect("x-chat-run header")
        .to_string();
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    while let Some(chunk) = stream.next().await {
        buf.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
        if buf.lines().filter(|l| l.starts_with("data:")).count() >= 1 {
            break;
        }
    }
    drop(stream);
    let first: Vec<ChatEvent> = buf
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .filter_map(|d| serde_json::from_str(d.trim()).ok())
        .collect();
    assert!(matches!(first[0], ChatEvent::Delta { .. }));

    // Resume with after=1: only the Done event comes back.
    let resumed = http
        .get(format!("{base}/chat/run/{round}"))
        .bearer_auth("test-secret")
        .query(&[("after", "1")])
        .send()
        .await
        .unwrap();
    assert!(resumed.status().is_success());
    let body = resumed.text().await.unwrap();
    let events: Vec<ChatEvent> = body
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .filter_map(|d| serde_json::from_str(d.trim()).ok())
        .collect();
    assert_eq!(events.len(), 1, "expected only Done, got {events:?}");
    match &events[0] {
        ChatEvent::Done {
            reply, session_id, ..
        } => {
            assert_eq!(reply, "[echo:none] ping");
            assert_eq!(session_id.as_deref(), Some("echo-resume"));
        }
        other => panic!("expected Done, got {other:?}"),
    }

    // An unknown round is a 404, so a client stops retrying instead of looping.
    let gone = http
        .get(format!("{base}/chat/run/does-not-exist"))
        .bearer_auth("test-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status().as_u16(), 404);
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
        state_dir: None,
        hermes_home: None,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let first = tokio::spawn(async move {
        axum::serve(listener, router(HubState::new(cfg())))
            .await
            .unwrap();
    });

    let dir = std::env::temp_dir().join(format!("ciel-rereg-{}", uuid::Uuid::new_v4()));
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
            folders: Vec::new(),
        })
        .await
        .unwrap();
    let (stop_tx, stop_rx) = watch::channel(false);
    let loop_handle = tokio::spawn(run_mount_loop(
        client.clone(),
        ws.id.clone(),
        executor,
        ws.name.clone(),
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
    // The loop keeps the workspace label it was given, not the temp folder's basename.
    let list = client.list_workspaces().await.unwrap();
    assert_eq!(
        list.iter().find(|w| w.id == ws.id).unwrap().name,
        "rereg",
        "re-registration must keep the workspace label"
    );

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

/// Client side of the resume: the first stream closes before Done, the client picks the round
/// back up at the next event with no duplicate and no lost delta.
#[tokio::test]
async fn test_client_resumes_chat_stream_after_drop() {
    use axum::{
        response::{sse::Sse, IntoResponse},
        routing::{get, post},
        Router,
    };
    use std::sync::{Arc, Mutex};

    let seen_after: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let log = seen_after.clone();
    let app = Router::new()
        .route(
            "/chat",
            post(|| async {
                let ev = "{\"type\":\"delta\",\"content\":\"hel\"}";
                let stream = futures_util::stream::iter(vec![Ok::<_, std::convert::Infallible>(
                    axum::response::sse::Event::default().data(ev),
                )]);
                let mut resp = Sse::new(stream).into_response();
                resp.headers_mut()
                    .insert("x-chat-run", axum::http::HeaderValue::from_static("r1"));
                resp
            }),
        )
        .route(
            "/chat/run/{id}",
            get(move |uri: axum::http::Uri| {
                let log = log.clone();
                async move {
                    log.lock()
                        .unwrap()
                        .push(uri.query().unwrap_or("").to_string());
                    let evs = [
                        "{\"type\":\"delta\",\"content\":\"lo\"}",
                        "{\"type\":\"done\",\"session_id\":\"s1\",\"reply\":\"hello\"}",
                    ];
                    let stream = futures_util::stream::iter(evs.into_iter().map(|e| {
                        Ok::<_, std::convert::Infallible>(
                            axum::response::sse::Event::default().data(e),
                        )
                    }));
                    Sse::new(stream)
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = HubClient::new(format!("http://{addr}"), "");
    let mut events: Vec<String> = Vec::new();
    let sid = client
        .chat_stream(
            &ChatRequest {
                message: "hi".to_string(),
                workspace_id: None,
                session_key: Some("c".to_string()),
                session_id: None,
                stream: true,
                agent: None,
                mode: Default::default(),
            },
            |ev| {
                events.push(match ev {
                    ChatEvent::Delta { content } => format!("delta:{content}"),
                    ChatEvent::Done { .. } => "done".to_string(),
                    ChatEvent::Reconnecting { attempt, .. } => format!("reconnecting:{attempt}"),
                    ChatEvent::Started { round } => format!("started:{round}"),
                    other => format!("{other:?}"),
                });
            },
        )
        .await
        .unwrap();
    assert_eq!(sid.as_deref(), Some("s1"));
    assert_eq!(
        events,
        vec![
            "started:r1".to_string(),
            "delta:hel".to_string(),
            "reconnecting:1".to_string(),
            "delta:lo".to_string(),
            "done".to_string()
        ]
    );
    assert_eq!(seen_after.lock().unwrap().as_slice(), ["after=1"]);
}

/// A custom label set from the desktop app wins over the folder name a mount loop sends on
/// every re-registration and is written to disk, so a hub restart keeps it (T3's custom
/// project title).
#[tokio::test]
async fn test_workspace_rename_wins_over_register_and_persists() {
    let state_dir = std::env::temp_dir().join(format!("hd-state-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&state_dir).unwrap();
    let names = state_dir.join("workspace-names.json");
    let cfg = HubConfig {
        token: "test-secret".to_string(),
        hermes_url: "http://127.0.0.1:1/unused".to_string(),
        hermes_key: String::new(),
        hermes_db: None,
        echo_mode: true,
        state_dir: Some(state_dir.clone()),
        hermes_home: None,
    };
    let state = HubState::new(cfg);
    let app = router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = HubClient::new(format!("http://{addr}"), "test-secret");
    let reg = RegisterRequest {
        id: Some("mac-dev".to_string()),
        name: "dev".to_string(),
        host: "mac".to_string(),
        os: "macos".to_string(),
        root: "/Users/x/dev".to_string(),
        read_only: false,
        no_exec: false,
        folders: Vec::new(),
    };
    client.register(&reg).await.unwrap();
    assert_eq!(client.list_workspaces().await.unwrap()[0].name, "dev");

    client
        .rename_workspace("mac-dev", "Projet principal")
        .await
        .unwrap();
    assert_eq!(
        client.list_workspaces().await.unwrap()[0].name,
        "Projet principal"
    );

    // A re-registration (hub restart, mount loop retry) must not reset the custom label.
    client.register(&reg).await.unwrap();
    assert_eq!(
        client.list_workspaces().await.unwrap()[0].name,
        "Projet principal"
    );

    // ... and a fresh hub reading the same file keeps it too.
    let saved = std::fs::read_to_string(&names).unwrap();
    assert!(saved.contains("Projet principal"));
    std::fs::remove_file(&names).ok();
}

/// Linked folders (T3 Code's trackedFolders) are set from the app on the hub, reach the
/// mount through the heartbeat, and win over whatever the mount re-registers.
#[tokio::test]
async fn test_linked_folders_reach_the_mount() {
    let state_dir = std::env::temp_dir().join(format!("hd-state-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&state_dir).unwrap();
    let cfg = HubConfig {
        token: "test-secret".to_string(),
        hermes_url: "http://127.0.0.1:1/unused".to_string(),
        hermes_key: String::new(),
        hermes_db: None,
        echo_mode: true,
        state_dir: Some(state_dir.clone()),
        hermes_home: None,
    };
    let state = HubState::new(cfg);
    let app = router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = HubClient::new(format!("http://{addr}"), "test-secret");
    let reg = RegisterRequest {
        id: Some("mac-dev".to_string()),
        name: "dev".to_string(),
        host: "mac".to_string(),
        os: "macos".to_string(),
        root: "/Users/x/dev".to_string(),
        folders: vec!["/Users/x/dev/shared".to_string()],
        read_only: false,
        no_exec: false,
    };
    client.register(&reg).await.unwrap();
    assert_eq!(
        client.list_workspaces().await.unwrap()[0].folders,
        vec!["/Users/x/dev/shared".to_string()]
    );
    assert_eq!(
        client.heartbeat("mac-dev").await.unwrap(),
        vec!["/Users/x/dev/shared".to_string()]
    );

    // Edit from the app: the mount learns about it on its next heartbeat.
    client
        .set_workspace_folders("mac-dev", &["/Users/x/dev/Mejiro".to_string()])
        .await
        .unwrap();
    assert_eq!(
        client.heartbeat("mac-dev").await.unwrap(),
        vec!["/Users/x/dev/Mejiro".to_string()]
    );
    // The root is never listed twice, and relative paths are refused.
    assert!(client
        .set_workspace_folders("mac-dev", &["relative/path".to_string()])
        .await
        .is_err());
    client
        .set_workspace_folders("mac-dev", &["/Users/x/dev/".to_string()])
        .await
        .unwrap();
    assert!(client.heartbeat("mac-dev").await.unwrap().is_empty());

    // Re-registration (mount restart) does not bring the old list back.
    client.register(&reg).await.unwrap();
    assert!(client.heartbeat("mac-dev").await.unwrap().is_empty());

    // And a hub restarted on the same state dir keeps the chosen list.
    client
        .set_workspace_folders("mac-dev", &["/Users/x/dev/Mejiro".to_string()])
        .await
        .unwrap();
    let saved = std::fs::read_to_string(state_dir.join("workspace-folders.json")).unwrap();
    assert!(saved.contains("Mejiro"));
    std::fs::remove_dir_all(&state_dir).ok();
}

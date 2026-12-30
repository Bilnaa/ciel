//! End-to-end check of the onboarding handshake on a real router: a fresh client learns the
//! hub address, exchanges the pairing code for the token, and is then accepted on the
//! authenticated routes — while a wrong code or a wrong token is refused.

use ciel_core::client::HubClient;
use ciel_core::hub::{router, HubConfig, HubState};
use ciel_core::pairing;

async fn spawn_hub(dir: std::path::PathBuf, token: &str) -> String {
    let state = HubState::new(HubConfig {
        token: token.to_string(),
        hermes_url: "http://127.0.0.1:9/v1/chat/completions".to_string(),
        hermes_key: String::new(),
        hermes_db: None,
        echo_mode: true,
        state_dir: Some(dir),
        hermes_home: None,
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ciel-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn pairing_code_becomes_a_working_token() {
    let dir = temp_dir("pair-flow");
    pairing::write_pairing_file(&dir.join("pairing.json"), "abcd-efgh").unwrap();
    let url = spawn_hub(dir.clone(), "tok-123").await;

    let anon = HubClient::new(url.clone(), String::new());
    assert!(anon.health().await.is_ok());
    // Without a token, the authenticated route refuses — and the error is visible, not an empty list.
    assert!(anon.list_workspaces().await.is_err());

    // The code is typed any way a user likes; a wrong one is refused.
    assert_eq!(anon.pair("ABCD EFGH").await.unwrap(), "tok-123");
    assert!(anon.pair("ZZZZ-ZZZZ").await.is_err());

    let authed = HubClient::new(url.clone(), "tok-123");
    assert!(authed.list_workspaces().await.unwrap().is_empty());
    let wrong = HubClient::new(url, "not-the-token");
    assert!(wrong.list_workspaces().await.is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn hub_without_pairing_file_refuses_to_pair() {
    let dir = temp_dir("pair-off");
    let url = spawn_hub(dir.clone(), "tok-123").await;
    let anon = HubClient::new(url, String::new());
    let err = anon.pair("ABCD-EFGH").await.unwrap_err().to_string();
    assert!(err.contains("pairing_disabled"), "unexpected error: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn rotating_the_pairing_file_takes_effect_without_restart() {
    let dir = temp_dir("pair-rotate");
    let url = spawn_hub(dir.clone(), "tok-123").await;
    let anon = HubClient::new(url, String::new());
    // No pairing file yet: the route does not exist for clients.
    assert!(anon.pair("ABCD-EFGH").await.is_err());

    // `ciel init --rotate-pair` writes the file while the hub keeps running.
    pairing::write_pairing_file(&dir.join("pairing.json"), "WXYZ-2345").unwrap();
    assert!(anon.pair("ABCD-EFGH").await.is_err());
    assert_eq!(anon.pair("wxyz 2345").await.unwrap(), "tok-123");

    // And the file itself is owner-only.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("pairing.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn repeated_wrong_codes_are_rate_limited() {
    let dir = temp_dir("pair-flood");
    pairing::write_pairing_file(&dir.join("pairing.json"), "ABCD-EFGH").unwrap();
    let url = spawn_hub(dir.clone(), "tok-123").await;
    let anon = HubClient::new(url, String::new());
    for _ in 0..8 {
        assert!(anon.pair("ZZZZ-ZZZZ").await.is_err());
    }
    let err = anon.pair("ABCD-EFGH").await.unwrap_err().to_string();
    assert!(err.contains("too_many_attempts"), "unexpected error: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

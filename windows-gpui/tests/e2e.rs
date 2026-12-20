//! End-to-end tests for the GPUI port's core logic against a local mock
//! HTTP server (no real API key, no network beyond 127.0.0.1).
//!
//! Covered: Chat Completions SSE streaming, Responses SSE streaming,
//! /models listing, connection test latency, HTTP error + redirect
//! refusal, settings persistence + secret store, history cap/delete/clear,
//! selection tracker stability + pill/result placement math.
//!
//! NOT covered here (needs a real Windows desktop): UI Automation
//! selection capture, tray icon/menu, non-activating pill focus behavior.
//! Those compile in Windows CI and need manual verification on Windows.

use dola_lite::history::{HistoryEntry, HistoryStore, MAXIMUM_ENTRIES};
use dola_lite::provider::{Skill, build_http_client, fetch_models, stream_skill, test_connection};
use dola_lite::selection::{
    Bounds, MonitorWorkArea, Selection, SelectionRead, WatchAction, WatchTracker,
    compute_floating_rect_from_rects, compute_result_rect, sanitize_selection,
};
use dola_lite::settings::secrets::MemorySecretStore;
use dola_lite::settings::{ApiConfiguration, ApiCredentialsSnapshot, SettingsStore};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

/// Minimal one-shot-per-connection HTTP mock. Routes by path suffix.
fn spawn_mock() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let mut buf = [0u8; 16384];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_owned();
                let (status, content_type, body) = if path.contains("/redirect/") {
                    ("302 Found", "text/plain", String::new())
                } else if path == "/v1/chat/completions" {
                    (
                        "200 OK",
                        "text/event-stream",
                        concat!(
                            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Xin \"}}]}\n\n",
                            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"chào\"}}]}\n\n",
                            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                            "data: [DONE]\n\n"
                        )
                        .to_owned(),
                    )
                } else if path == "/v1/responses" {
                    (
                        "200 OK",
                        "text/event-stream",
                        concat!(
                            "data: {\"type\":\"response.reasoning.delta\",\"delta\":\"hidden\"}\n\n",
                            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Kết quả\"}\n\n",
                            "data: {\"type\":\"response.completed\"}\n\n"
                        )
                        .to_owned(),
                    )
                } else if path == "/v1/models" {
                    (
                        "200 OK",
                        "application/json",
                        "{\"data\":[{\"id\":\"model-b\"},{\"id\":\"model-a\"},{\"id\":\"model-a\"}]}"
                            .to_owned(),
                    )
                } else {
                    ("401 Unauthorized", "application/json", "{}".to_owned())
                };
                let extra = if status.starts_with("302") {
                    "Location: /v1/models\r\n"
                } else {
                    ""
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    format!("http://127.0.0.1:{port}/v1")
}

fn snapshot(base_url: &str, wire_api: &str) -> ApiCredentialsSnapshot {
    ApiCredentialsSnapshot {
        configuration: ApiConfiguration {
            base_url: base_url.to_owned(),
            model: "mock-model".to_owned(),
            reasoning_effort: "low".to_owned(),
            wire_api: wire_api.to_owned(),
        },
        api_key: "test-key-not-real".to_owned(),
    }
}

#[tokio::test]
async fn e2e_chat_completions_sse_stream() {
    let base = spawn_mock();
    let client = build_http_client().unwrap();
    let mut chunks = Vec::new();
    let full = stream_skill(
        &client,
        &snapshot(&base, "chat"),
        Skill::Translate,
        "Hello",
        |chunk| chunks.push(chunk.to_owned()),
    )
    .await
    .unwrap();
    assert_eq!(full, "Xin chào");
    assert_eq!(chunks.concat(), "Xin chào");
}

#[tokio::test]
async fn e2e_responses_sse_stream_ignores_reasoning() {
    let base = spawn_mock();
    let client = build_http_client().unwrap();
    let full = stream_skill(
        &client,
        &snapshot(&base, "responses"),
        Skill::Explain,
        "Hello",
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(full, "Kết quả");
}

#[tokio::test]
async fn e2e_models_and_connection_test() {
    let base = spawn_mock();
    let client = build_http_client().unwrap();
    let models = fetch_models(
        &client,
        &snapshot(&base, "chat").configuration,
        "test-key-not-real",
    )
    .await
    .unwrap();
    assert_eq!(models, vec!["model-a".to_owned(), "model-b".to_owned()]);

    let test = test_connection(&client, &snapshot(&base, "chat"))
        .await
        .unwrap();
    assert!(test.received);
    assert!(test.elapsed_seconds >= 0.0);
}

#[tokio::test]
async fn e2e_http_error_and_redirect_refusal() {
    let base = spawn_mock();
    let client = build_http_client().unwrap();

    // Unknown path -> 401 from mock -> provider error, not a panic.
    let bad = snapshot(&format!("{base}/nope"), "chat");
    assert!(
        fetch_models(&client, &bad.configuration, &bad.api_key)
            .await
            .is_err()
    );

    // Redirects must not be followed (API key must never leak cross-host).
    let redirecting = snapshot(&format!("{base}/redirect"), "chat");
    // /v1/redirect/models -> 302 -> client refuses to follow -> error.
    assert!(
        fetch_models(&client, &redirecting.configuration, &redirecting.api_key)
            .await
            .is_err()
    );
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("dola-lite-e2e-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn e2e_settings_persist_and_secret_roundtrip() {
    let dir = temp_dir("settings");
    let config = ApiConfiguration {
        base_url: "https://api.example.test/v1".to_owned(),
        model: "example-model".to_owned(),
        reasoning_effort: "medium".to_owned(),
        wire_api: "responses".to_owned(),
    };
    {
        let mut store = SettingsStore::new(dir.clone(), Box::new(MemorySecretStore::default()));
        store.save(&config, "secret-key-123").unwrap();
        assert!(store.has_api_key());
        assert_eq!(store.snapshot().unwrap().api_key, "secret-key-123");
        store.save_result_size(520.0, 440.0).unwrap();
    }
    // Settings JSON on disk must not contain the API key.
    let raw = std::fs::read_to_string(dir.join("settings.json")).unwrap();
    assert!(!raw.contains("secret-key-123"));

    let store = SettingsStore::new(dir.clone(), Box::new(MemorySecretStore::default()));
    assert_eq!(store.configuration(), &config);
    assert_eq!(store.result_size().width, 520.0);
    assert_eq!(store.result_size().height, 440.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_history_cap_delete_clear() {
    let dir = temp_dir("history");
    let mut store = HistoryStore::new(dir.clone());
    for i in 0..(MAXIMUM_ENTRIES + 5) {
        store
            .add(HistoryEntry::new(
                Skill::Translate,
                "mock".to_owned(),
                format!("source {i}"),
                format!("result {i}"),
            ))
            .unwrap();
    }
    let list = store.list();
    assert_eq!(list.entries.len(), MAXIMUM_ENTRIES);
    // Newest first.
    assert!(list.entries[0].source_text.contains("204"));

    let first_id = list.entries[0].id.clone();
    store.remove(&first_id).unwrap();
    assert_eq!(store.list().entries.len(), MAXIMUM_ENTRIES - 1);

    // Reload from disk.
    let store = HistoryStore::new(dir.clone());
    assert_eq!(store.list().entries.len(), MAXIMUM_ENTRIES - 1);

    let mut store = store;
    store.remove_all().unwrap();
    assert!(store.list().entries.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_selection_tracker_and_placement() {
    assert_eq!(
        sanitize_selection("  hello world  ").as_deref(),
        Some("hello world")
    );
    assert_eq!(sanitize_selection("hi"), None);

    let selection = Selection {
        foreground_process_id: 10,
        element_process_id: 10,
        text: "hello world selection".to_owned(),
        bounds: Some(Bounds {
            x: 500.0,
            y: 400.0,
            width: 200.0,
            height: 20.0,
        }),
        rects: vec![Bounds {
            x: 500.0,
            y: 400.0,
            width: 200.0,
            height: 20.0,
        }],
        cursor: Some((600.0, 420.0)),
    };
    let mut tracker = WatchTracker::new();
    let start = Instant::now();
    assert_eq!(
        tracker.observe(SelectionRead::Selection(selection.clone()), start),
        WatchAction::None
    );
    // After the stability window the same selection is emitted once.
    let later = start + Duration::from_millis(500);
    assert!(matches!(
        tracker.observe(SelectionRead::Selection(selection.clone()), later),
        WatchAction::EmitSelection(_)
    ));
    assert_eq!(
        tracker.observe(
            SelectionRead::NoSelection,
            later + Duration::from_millis(100)
        ),
        WatchAction::None
    );
    assert_eq!(
        tracker.observe(
            SelectionRead::NoSelection,
            later + Duration::from_millis(600)
        ),
        WatchAction::EmitDeselection
    );

    let monitors = [MonitorWorkArea {
        bounds: Bounds {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1040.0,
        },
        scale_factor: 1.0,
    }];
    let (x, y, w, h) = compute_floating_rect_from_rects(
        336.0,
        68.0,
        &selection.rects,
        selection.bounds,
        selection.cursor,
        &monitors,
    );
    assert_eq!((w, h), (336, 68));
    assert!(x >= 0 && x + w as i32 <= 1920);
    assert!(y >= 0 && y + h as i32 <= 1040);

    let pill = Bounds {
        x: x as f64,
        y: y as f64,
        width: w as f64,
        height: h as f64,
    };
    let (rx, ry, rw, rh) = compute_result_rect(400.0, 360.0, Some(pill), None, &monitors);
    assert_eq!((rw, rh), (400, 360));
    assert!(rx >= 0 && rx + rw as i32 <= 1920);
    assert!(ry >= 0 && ry + rh as i32 <= 1040);
}

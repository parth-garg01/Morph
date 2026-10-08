//! A streamed experiment over a real socket.
#![cfg(unix)]

use futures_util::StreamExt;
use morph_daemon::{app, AppState, ServeOptions};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

const BOTH: &str = r#"sh -c 'test -z "$MORPH_NET_LATENCY_MS" || test -z "$MORPH_NET_PACKET_LOSS_PCT" || awk -v l="$MORPH_NET_LATENCY_MS" -v p="$MORPH_NET_PACKET_LOSS_PCT" "BEGIN{exit (l>0 && p>0)}"'"#;

#[tokio::test(flavor = "multi_thread")]
async fn experiment_streams_events_then_done_and_late_subscribers_replay() {
    std::env::set_var("MORPH_NO_SUDO", "1");
    let mut opts = ServeOptions::new();
    opts.force_proxy = true;
    let st = AppState::new(opts);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app(st)).await });
    let base = format!("http://{addr}");

    let client = |path: &str, body: Value| {
        let url = format!("{base}{path}");
        async move {
            tokio::task::spawn_blocking(move || {
                let out = std::process::Command::new("curl")
                    .args([
                        "-s",
                        "-X",
                        "POST",
                        "-H",
                        "content-type: application/json",
                        "-d",
                        &body.to_string(),
                        &url,
                    ])
                    .output()
                    .unwrap();
                serde_json::from_slice::<Value>(&out.stdout).unwrap()
            })
            .await
            .unwrap()
        }
    };
    let mut target = client("/api/v1/profiles/capture", json!(null)).await;
    target["network"] = json!({"latency_ms": {"value": 120.0}, "packet_loss_percent": {"value": 18.0}});
    let started = client(
        "/api/v1/experiments/stream",
        json!({"command": BOTH, "target_profile": target, "max_rounds": 12}),
    )
    .await;
    let id = started["experiment_id"]
        .as_str()
        .expect("experiment id")
        .to_string();

    let collect = |id: String| async move {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/experiment/{id}"))
            .await
            .unwrap();
        let mut frames = Vec::new();
        while let Some(Ok(msg)) = ws.next().await {
            match msg {
                Message::Text(t) => frames.push(serde_json::from_str::<Value>(&t).unwrap()),
                Message::Close(_) => break,
                _ => {}
            }
        }
        frames
    };
    let live = collect(id.clone()).await;
    assert_eq!(live[0]["type"], "connected");
    assert!(live.iter().any(|f| f["kind"] == "evidence"));
    let last = live.last().unwrap();
    assert_eq!(last["type"], "done", "{last}");
    assert_eq!(last["result"]["classification"], "environment_caused");
    // A late subscriber gets the identical history.
    let replay = collect(id.clone()).await;
    assert_eq!(replay.len(), live.len());

    // Unknown ids are refused with 4404.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/experiment/exp-nope"))
        .await
        .unwrap();
    match ws.next().await {
        Some(Ok(Message::Close(Some(frame)))) => assert_eq!(u16::from(frame.code), 4404),
        other => panic!("expected a 4404 close, got {other:?}"),
    }
}

//! A project workspace end to end: import a profile, analyse under it over
//! a real socket, and find every result again after a restart.

use futures_util::StreamExt;
use morph_corpus::probe;
use morph_daemon::{app, AppState, ServeOptions};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

/// Fails only when latency AND loss are both applied: the flagship shape.
fn both() -> String {
    probe("fail-if-all MORPH_NET_LATENCY_MS:gt:0 MORPH_NET_PACKET_LOSS_PCT:gt:0")
}

async fn serve() -> String {
    let mut opts = ServeOptions::new();
    opts.force_proxy = true;
    let st = AppState::new(opts);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app(st)).await });
    addr.to_string()
}

async fn call(addr: &str, method: &str, path: &str, body: Option<Value>) -> Value {
    let url = format!("http://{addr}{path}");
    let method = method.to_string();
    tokio::task::spawn_blocking(move || {
        let mut args = vec![
            "-s".to_string(),
            "-X".into(),
            method,
            "-H".into(),
            "content-type: application/json".into(),
        ];
        if let Some(b) = body {
            args.push("-d".into());
            args.push(b.to_string());
        }
        args.push(url);
        let out = std::process::Command::new("curl").args(&args).output().unwrap();
        serde_json::from_slice::<Value>(&out.stdout).unwrap_or(Value::Null)
    })
    .await
    .unwrap()
}

async fn frames(addr: &str, id: &str) -> Vec<Value> {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/analysis/{id}"))
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(Ok(msg)) = ws.next().await {
        match msg {
            Message::Text(t) => out.push(serde_json::from_str::<Value>(&t).unwrap()),
            Message::Close(_) => break,
            _ => {}
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn import_analyze_and_reopen() {
    let home = tempfile::tempdir().unwrap();
    let app_dir = tempfile::tempdir().unwrap();
    std::env::set_var("MORPH_HOME", home.path());
    std::env::set_var("MORPH_NO_SUDO", "1");
    let addr = serve().await;

    let project = call(
        &addr,
        "POST",
        "/api/v1/projects/local",
        Some(json!({"path": app_dir.path().display().to_string(), "install": false})),
    )
    .await;
    let pid = project["project_id"].as_str().expect("project id").to_string();
    call(
        &addr,
        "PUT",
        &format!("/api/v1/projects/{pid}"),
        Some(json!({"command": both()})),
    )
    .await;

    // A file Morph cannot read is refused with a reason, and nothing is filed.
    let refused = call(
        &addr,
        "POST",
        &format!("/api/v1/projects/{pid}/import"),
        Some(json!({"content": {"hello": 1}})),
    )
    .await;
    assert!(
        refused["detail"].as_str().unwrap_or_default().contains("profile"),
        "{refused}"
    );

    let mut profile = call(&addr, "POST", "/api/v1/profiles/capture", None).await;
    profile["network"] = json!({"latency_ms": {"value": 120.0}, "packet_loss_percent": {"value": 18.0}});
    let preview = call(
        &addr,
        "POST",
        &format!("/api/v1/projects/{pid}/import"),
        Some(json!({"content": profile, "file_name": "customer.json", "dry_run": true})),
    )
    .await;
    assert_eq!(
        (preview["kind"].as_str(), preview["saved"].as_bool()),
        (Some("profile"), Some(false))
    );
    assert_eq!(preview["name"], "customer");
    let imported = call(
        &addr,
        "POST",
        &format!("/api/v1/projects/{pid}/import"),
        Some(json!({"content": profile, "file_name": "customer.json"})),
    )
    .await;
    let prof_id = imported["id"].as_str().expect("item id").to_string();

    let started = call(
        &addr,
        "POST",
        &format!("/api/v1/projects/{pid}/analyze"),
        Some(json!({"profile_item": prof_id})),
    )
    .await;
    let aid = started["analysis_id"].as_str().expect("analysis id").to_string();
    let live = frames(&addr, &aid).await;
    let last = live.last().unwrap();
    assert_eq!(last["type"], "done", "{last}");
    let done_steps: Vec<&str> = live
        .iter()
        .filter(|f| f["type"] == "step" && f["status"] == "done")
        .filter_map(|f| f["step"].as_str())
        .collect();
    assert!(
        done_steps.starts_with(&["probe", "isolate", "minimize"]),
        "{done_steps:?}"
    );
    assert!(
        done_steps.iter().any(|s| s.starts_with("threshold:network.")),
        "{done_steps:?}"
    );
    assert!(live.iter().any(|f| f["type"] == "event"));

    // A restart reads everything back from disk.
    let reopened = serve().await;
    let items = call(&reopened, "GET", &format!("/api/v1/projects/{pid}/items"), None).await;
    let kinds: Vec<&str> = items
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["kind"].as_str())
        .collect();
    for k in ["profile", "experiment", "minimize", "threshold", "analysis"] {
        assert!(kinds.contains(&k), "{k} missing from {kinds:?}");
    }
    let analysis = call(
        &reopened,
        "GET",
        &format!("/api/v1/projects/{pid}/items/{aid}"),
        None,
    )
    .await;
    assert_eq!(analysis["sources"], json!([prof_id]));
    let minimal = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "minimize")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let m = call(
        &reopened,
        "GET",
        &format!("/api/v1/projects/{pid}/items/{minimal}"),
        None,
    )
    .await;
    let mut set: Vec<&str> = m["data"]["minimal"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    set.sort();
    assert_eq!(set, ["network.latency_ms", "network.packet_loss_percent"]);

    // Deleting the project forgets its workspace.
    call(&reopened, "DELETE", &format!("/api/v1/projects/{pid}"), None).await;
    assert!(!home.path().join("workspaces").join(&pid).exists());
}

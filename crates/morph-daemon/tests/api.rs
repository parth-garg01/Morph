//! The API end to end: real router, real processes (proxy path only).

use morph_corpus::probe;
use std::path::PathBuf;
use std::sync::OnceLock;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use morph_daemon::{app, AppState, ServeOptions, Shared};
use serde_json::{json, Value};
use tower::ServiceExt;

fn workdir() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("morph-daemon-tests-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::env::set_var("MORPH_HOME", d.join("home"));
        std::env::set_var("MORPH_NO_SUDO", "1");
        d
    })
}

fn state() -> Shared {
    let d = workdir();
    let mut opts = ServeOptions::new();
    opts.force_proxy = true;
    opts.profiles_dir = d.join(format!("profiles-{}", uuid()));
    opts.regressions_dir = d.join(format!("regressions-{}", uuid()));
    AppState::new(opts)
}

fn uuid() -> String {
    format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}

async fn call(state: &Shared, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:8000");
    let body = match body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app(state.clone()).oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Fails only when latency AND loss are both applied: the flagship shape.
fn both() -> String {
    probe("fail-if-all MORPH_NET_LATENCY_MS:gt:0 MORPH_NET_PACKET_LOSS_PCT:gt:0")
}

async fn target(state: &Shared) -> Value {
    let (s, mut p) = call(state, "POST", "/api/v1/profiles/capture", None).await;
    assert_eq!(s, StatusCode::OK);
    p["network"] = json!({"latency_ms": {"value": 120.0, "status": "requested"}, "packet_loss_percent": {"value": 18.0, "status": "requested"}});
    p
}

#[tokio::test]
async fn meta_routes_and_both_mounts() {
    let st = state();
    for path in ["/health", "/api/v1/health"] {
        let (s, v) = call(&st, "GET", path, None).await;
        assert_eq!((s, v["status"].as_str()), (StatusCode::OK, Some("ok")));
    }
    let (_, v) = call(&st, "GET", "/api/v1/version", None).await;
    assert_eq!(v["api"], "v1");
    let (_, v) = call(&st, "GET", "/api/v1/parameters", None).await;
    assert_eq!(
        v.as_object().unwrap().keys().next().map(String::as_str),
        Some("cpu_cores")
    );
    let (_, v) = call(&st, "GET", "/api/v1/platform", None).await;
    assert_eq!(v["targets"][0]["id"], "local");
    assert_eq!(v["targets"][1]["available"], false);
    let (_, v) = call(&st, "GET", "/openapi.json", None).await;
    assert!(v["paths"]["/api/v1/run"]["post"].is_object());
    assert!(v["components"]["schemas"]["EnvironmentProfile"].is_object());
}

#[tokio::test]
async fn foreign_host_headers_are_refused() {
    let st = state();
    let req = Request::builder()
        .uri("/health")
        .header("host", "evil.example")
        .body(Body::empty())
        .unwrap();
    let resp = app(st).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn profiles_lifecycle() {
    let st = state();
    let (_, p) = call(&st, "POST", "/api/v1/profiles/capture", None).await;
    let (s, v) = call(
        &st,
        "POST",
        "/api/v1/profiles",
        Some(json!({"id": "host", "profile": p})),
    )
    .await;
    assert_eq!((s, v["status"].as_str()), (StatusCode::OK, Some("saved")));
    let (s, _) = call(
        &st,
        "POST",
        "/api/v1/profiles",
        Some(json!({"id": "host", "profile": p})),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = call(
        &st,
        "POST",
        "/api/v1/profiles",
        Some(json!({"id": "../x", "profile": p})),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, list) = call(&st, "GET", "/api/v1/profiles", None).await;
    assert_eq!(list[0]["id"], "host");
    let (s, got) = call(&st, "GET", "/api/v1/profiles/host", None).await;
    assert_eq!(
        (s, got["os"]["family"].clone()),
        (StatusCode::OK, p["os"]["family"].clone())
    );
    let (_, rec) = call(&st, "POST", "/api/v1/profiles/reconcile", Some(p.clone())).await;
    assert_eq!(rec["os"]["family"]["status"], "reproduced");
    let (_, fid) = call(&st, "POST", "/api/v1/profiles/fidelity", Some(p.clone())).await;
    assert_eq!(fid["locale.locale"]["status"], "reproduced");
    let (s, _) = call(&st, "DELETE", "/api/v1/profiles/host", None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = call(&st, "GET", "/api/v1/profiles/host", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let mut bad = p.clone();
    bad["network"] = json!({"latency_ms": {"value": -1}, "packet_loss_percent": {"value": 0}});
    let (s, v) = call(&st, "POST", "/api/v1/profiles/reconcile", Some(bad)).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        v["detail"][0]["msg"]
            .as_str()
            .unwrap()
            .contains("network.latency_ms must be at least 0"),
        "{v}"
    );
}

#[tokio::test]
async fn runs() {
    let st = state();
    let (s, r) = call(
        &st,
        "POST",
        "/api/v1/run",
        Some(json!({"command": probe("echo-env GREETING"), "env_overrides": {"GREETING": "hi"}})),
    )
    .await;
    assert_eq!((s, r["stdout"].as_str()), (StatusCode::OK, Some("hi\n")));
    let (s, r) = call(
        &st,
        "POST",
        "/api/v1/run",
        Some(json!({"command": probe("exit 1")})),
    )
    .await;
    assert_eq!((s, r["passed"].as_bool()), (StatusCode::OK, Some(false)));
    let (s, r) = call(
        &st,
        "POST",
        "/api/v1/run",
        Some(json!({"command": "no-such-binary-morph"})),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(r["detail"].as_str().unwrap().starts_with("setup error:"));
    let (s, _) = call(
        &st,
        "POST",
        "/api/v1/run",
        Some(json!({"command": probe("exit 0"), "target": "remote-ssh"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn experiments_blocking_and_validation() {
    let st = state();
    let t = target(&st).await;
    let (s, r) = call(
        &st,
        "POST",
        "/api/v1/experiments",
        Some(json!({"command": both(), "target_profile": t})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["classification"], "environment_caused");
    let id = r["experiment_id"].as_str().unwrap().to_string();
    let (s, got) = call(&st, "GET", &format!("/api/v1/experiments/{id}"), None).await;
    assert_eq!(
        (s, got["strongest_condition"].as_str()),
        (StatusCode::OK, Some("full_treatment"))
    );
    let (_, list) = call(&st, "GET", "/api/v1/experiments", None).await;
    assert_eq!(list[0]["experiment_id"], id.as_str());
    let (s, v) = call(
        &st,
        "POST",
        "/api/v1/experiments",
        Some(json!({"command": probe("exit 0")})),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(v["detail"][0]["msg"]
        .as_str()
        .unwrap()
        .contains("target_profile is required"));
    let (s, _) = call(&st, "DELETE", &format!("/api/v1/experiments/{id}"), None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = call(&st, "GET", &format!("/api/v1/experiments/{id}"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn threshold_minimize_and_export() {
    let st = state();
    let cmd = probe("fail-if-all MORPH_NET_LATENCY_MS:gt:137");
    let (s, r) = call(
        &st,
        "POST",
        "/api/v1/threshold",
        Some(json!({"command": cmd, "parameter": "network.latency_ms", "max_trials": 14})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["outcome"], "boundary_found");
    let (s, _) = call(
        &st,
        "POST",
        "/api/v1/threshold",
        Some(json!({"command": cmd, "parameter": "network.nope"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = call(
        &st,
        "POST",
        "/api/v1/threshold",
        Some(json!({"command": cmd, "parameter": "network.latency_ms", "low": 5, "high": 1})),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let t = target(&st).await;
    let (s, r) = call(
        &st,
        "POST",
        "/api/v1/minimize",
        Some(json!({"command": both(), "target_profile": t, "runs": 1})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(
        r["minimal"],
        json!(["network.latency_ms", "network.packet_loss_percent"])
    );
    let (s, r) = call(
        &st,
        "POST",
        "/api/v1/export/invariant",
        Some(json!({"project_name": "shop", "command": "npm test", "safe_latency_ms": 160})),
    )
    .await;
    assert_eq!(
        (s, r["filename"].as_str()),
        (StatusCode::OK, Some("test_morph_invariant.sh"))
    );
    assert!(r["code"].as_str().unwrap().contains("morph run --latency 160"));
}

#[tokio::test]
async fn regressions_lifecycle() {
    let st = state();
    let (_, p) = call(&st, "POST", "/api/v1/profiles/capture", None).await;
    let artifact = json!({"regression_id": "r-1", "environment": p, "command": probe("exit 0"), "expected_max_failure_rate": 0.0});
    let (s, v) = call(&st, "POST", "/api/v1/regressions", Some(artifact.clone())).await;
    assert_eq!((s, v["status"].as_str()), (StatusCode::OK, Some("created")));
    let (s, _) = call(&st, "POST", "/api/v1/regressions", Some(artifact.clone())).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = call(&st, "POST", "/api/v1/regressions?overwrite=true", Some(artifact)).await;
    assert_eq!(s, StatusCode::OK);
    let (_, list) = call(&st, "GET", "/api/v1/regressions", None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (s, r) = call(&st, "POST", "/api/v1/regressions/r-1/replay", None).await;
    assert_eq!(
        (s, r["matches_expected"].as_bool()),
        (StatusCode::OK, Some(true)),
        "{r}"
    );
    let (s, r) = call(
        &st,
        "POST",
        "/api/v1/regressions/r-1/replay",
        Some(json!({"trials": 2})),
    )
    .await;
    assert_eq!((s, r["total_runs"].as_u64()), (StatusCode::OK, Some(2)));
    let (s, _) = call(&st, "DELETE", "/api/v1/regressions/r-1", None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = call(&st, "GET", "/api/v1/regressions/r-1", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn projects_lifecycle() {
    let st = state();
    let dir = workdir().join(format!("proj-{}", uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.py"), "print('hi')").unwrap();
    let (s, p) = call(
        &st,
        "POST",
        "/api/v1/projects/local",
        Some(json!({"path": dir.display().to_string()})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(
        p["suggested_command"],
        format!("{} main.py", morph_projects::env::python_command())
    );
    let id = p["project_id"].as_str().unwrap().to_string();
    let (_, again) = call(
        &st,
        "POST",
        "/api/v1/projects/local",
        Some(json!({"path": dir.display().to_string()})),
    )
    .await;
    assert_eq!(
        again["project_id"],
        id.as_str(),
        "the same path is not registered twice"
    );
    let (s, u) = call(
        &st,
        "PUT",
        &format!("/api/v1/projects/{id}"),
        Some(json!({"command": "python3 main.py --fast"})),
    )
    .await;
    assert_eq!(
        (s, u["suggested_command"].as_str()),
        (StatusCode::OK, Some("python3 main.py --fast"))
    );
    let (_, list) = call(&st, "GET", "/api/v1/projects", None).await;
    assert!(list
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["project_id"] == id.as_str()));
    let (s, _) = call(
        &st,
        "POST",
        "/api/v1/projects/local",
        Some(json!({"path": "/definitely/not/here"})),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = call(
        &st,
        "POST",
        "/api/v1/projects/github",
        Some(json!({"repo": "not a repo"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, v) = call(&st, "GET", "/api/v1/projects/github/auth-status", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["source"].is_string());
    let (s, _) = call(&st, "DELETE", &format!("/api/v1/projects/{id}"), None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = call(&st, "GET", &format!("/api/v1/projects/{id}"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn dashboard_fallback_serves_the_spa_to_browsers_only() {
    let dist = workdir().join(format!("dist-{}", uuid()));
    std::fs::create_dir_all(dist.join("assets")).unwrap();
    std::fs::write(dist.join("index.html"), "<html>morph</html>").unwrap();
    std::fs::write(dist.join("assets/app.js"), "console.log(1)").unwrap();
    let mut opts = ServeOptions::new();
    opts.dashboard_dir = Some(dist);
    let st = AppState::new(opts);
    let get = |path: &str, accept: &str| {
        Request::builder()
            .uri(path)
            .header("host", "localhost")
            .header("accept", accept)
            .body(Body::empty())
            .unwrap()
    };
    let resp = app(st.clone())
        .oneshot(get("/app/experiment", "text/html"))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["cache-control"], "no-cache");
    let resp = app(st.clone())
        .oneshot(get("/assets/app.js", "*/*"))
        .await
        .unwrap();
    assert_eq!(resp.headers()["content-type"], "text/javascript; charset=utf-8");
    let resp = app(st.clone())
        .oneshot(get("/nope", "application/json"))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = app(st).oneshot(get("/../../etc/passwd", "*/*")).await.unwrap();
    assert_ne!(resp.status(), StatusCode::OK);
}

//! The OpenAPI document served at `/openapi.json`: every route, and JSON
//! Schemas for the data contract generated from `morph-types`.

use schemars::gen::SchemaSettings;
use serde_json::{json, Map, Value};

/// `(method, path, tag, summary)` for every route under `/api/v1`.
pub const ROUTES: &[(&str, &str, &str, &str)] = &[
    ("get", "/health", "meta", "Liveness probe"),
    ("get", "/version", "meta", "Morph and runtime versions"),
    (
        "post",
        "/profiles/capture",
        "profiles",
        "Capture this machine's profile",
    ),
    ("post", "/profiles", "profiles", "Save a profile"),
    ("get", "/profiles", "profiles", "List saved profiles"),
    (
        "get",
        "/profiles/{profile_id}",
        "profiles",
        "Load a saved profile",
    ),
    (
        "delete",
        "/profiles/{profile_id}",
        "profiles",
        "Delete a saved profile",
    ),
    (
        "post",
        "/profiles/reconcile",
        "profiles",
        "Reconcile a profile with this host",
    ),
    (
        "post",
        "/profiles/fidelity",
        "profiles",
        "How faithfully this host would apply each field of a profile",
    ),
    ("get", "/parameters", "parameters", "The parameter catalog"),
    (
        "get",
        "/platform",
        "platform",
        "Host OS and available run targets",
    ),
    ("post", "/run", "runs", "Run a command once under a profile"),
    (
        "post",
        "/experiments",
        "experiments",
        "Run an isolation experiment (blocking)",
    ),
    (
        "post",
        "/experiments/stream",
        "experiments",
        "Start an experiment and stream progress over WebSocket",
    ),
    ("get", "/experiments", "experiments", "List cached experiments"),
    (
        "get",
        "/experiments/{experiment_id}",
        "experiments",
        "Fetch a completed experiment",
    ),
    (
        "delete",
        "/experiments/{experiment_id}",
        "experiments",
        "Cancel a running experiment (or forget a finished one)",
    ),
    (
        "post",
        "/threshold",
        "threshold",
        "Locate the failure boundary of one parameter (blocking)",
    ),
    (
        "post",
        "/threshold/stream",
        "threshold",
        "Start a threshold search and stream probes over WebSocket",
    ),
    (
        "delete",
        "/threshold/{threshold_id}",
        "threshold",
        "Cancel a running threshold search",
    ),
    (
        "post",
        "/minimize",
        "minimize",
        "Find the minimal set of conditions that reproduces the failure",
    ),
    ("get", "/regressions", "regressions", "List saved regressions"),
    ("post", "/regressions", "regressions", "Save a regression bundle"),
    (
        "get",
        "/regressions/{regression_id}",
        "regressions",
        "Load a regression bundle",
    ),
    (
        "post",
        "/regressions/{regression_id}/replay",
        "regressions",
        "Replay a regression bundle",
    ),
    (
        "delete",
        "/regressions/{regression_id}",
        "regressions",
        "Delete a regression bundle",
    ),
    (
        "post",
        "/projects/upload",
        "projects",
        "Upload a project directory",
    ),
    (
        "post",
        "/projects/local",
        "projects",
        "Connect a directory on this machine",
    ),
    (
        "post",
        "/projects/github",
        "projects",
        "Clone and connect a GitHub repository",
    ),
    ("get", "/projects", "projects", "List connected projects"),
    (
        "get",
        "/projects/github/auth-status",
        "projects",
        "Whether the server can authenticate to GitHub on its own",
    ),
    (
        "post",
        "/projects/github/device-code",
        "projects",
        "Start the GitHub device flow",
    ),
    (
        "post",
        "/projects/github/poll-token",
        "projects",
        "Poll the GitHub device flow",
    ),
    (
        "post",
        "/projects/github/repos",
        "projects",
        "List repositories the token can see",
    ),
    (
        "post",
        "/projects/{project_id}/install",
        "projects",
        "Build a venv and install dependencies",
    ),
    (
        "get",
        "/projects/{project_id}",
        "projects",
        "Fetch a connected project",
    ),
    (
        "put",
        "/projects/{project_id}",
        "projects",
        "Set the run command / cwd of a project",
    ),
    (
        "delete",
        "/projects/{project_id}",
        "projects",
        "Forget a connected project",
    ),
    (
        "get",
        "/projects/{project_id}/items",
        "workspace",
        "List a project's saved profiles and results, newest first",
    ),
    (
        "get",
        "/projects/{project_id}/items/{item_id}",
        "workspace",
        "Fetch one saved item with its body",
    ),
    (
        "delete",
        "/projects/{project_id}/items/{item_id}",
        "workspace",
        "Delete one saved item",
    ),
    (
        "post",
        "/projects/{project_id}/import",
        "workspace",
        "Recognise a profile, bundle or result file and file it in the project",
    ),
    (
        "post",
        "/projects/{project_id}/analyze",
        "workspace",
        "Start an analysis (probe, isolate, minimize, threshold); progress on /ws/analysis/{id}",
    ),
    (
        "delete",
        "/analysis/{analysis_id}",
        "workspace",
        "Stop a running analysis after its current trial",
    ),
    (
        "post",
        "/export/invariant",
        "export",
        "Generate an executable guardrail from a safe operating point",
    ),
];

pub fn document() -> Value {
    let mut gen = SchemaSettings::openapi3().into_generator();
    let mut schemas = Map::new();
    macro_rules! add {
        ($($t:ty),*) => {$(
            let s = gen.subschema_for::<$t>();
            let _ = s;
        )*};
    }
    add!(
        morph_types::EnvironmentProfile,
        morph_types::RunResult,
        morph_types::ExperimentResult,
        morph_types::ThresholdResult,
        morph_types::TrialEvent,
        morph_types::RegressionArtifact,
        morph_types::ReplayResult,
        morph_types::ProjectInfo,
        morph_types::ParameterMetadata,
        morph_types::FidelityEntry,
        morph_types::MorphConfig
    );
    for (name, schema) in gen.take_definitions() {
        schemas.insert(name, serde_json::to_value(schema).unwrap_or_default());
    }
    let mut paths = Map::new();
    for (method, path, tag, summary) in ROUTES {
        let entry = paths.entry(format!("/api/v1{path}")).or_insert_with(|| json!({}));
        entry[*method] =
            json!({"tags": [tag], "summary": summary, "responses": {"200": {"description": "OK"}}});
    }
    json!({
        "openapi": "3.0.3",
        "info": {
            "title": "Morph API Server",
            "version": morph_types::MORPH_VERSION,
            "description": "Local environment reproduction and causal experiment API. Every route is available under `/api/v1` and, for existing clients, at the root. Progress streams: `/ws/experiment/{id}` and `/ws/threshold/{id}`.",
        },
        "paths": paths,
        "components": {"schemas": schemas},
    })
}

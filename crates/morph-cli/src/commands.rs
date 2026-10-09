//! What each subcommand does. Orchestration lives in `morph-service`, shared
//! with the daemon; this module is presentation.

use std::path::{Path, PathBuf};

use morph_projects::{Project, Registry};
use morph_runtime::{Controller, RunSpec};
use morph_service::{
    default_target_profile, defaults, is_setup_error, load_profile_file, run_isolation, run_minimize,
    run_threshold, setup_error_message, IsolationSpec, MinimizeSpec, ServiceError, ThresholdSpec,
};
use morph_types::pyfmt::{fmt_g, g};
use morph_types::{
    Classification, ComparisonMethod, EffectLabel, EnvironmentProfile, EventKind, ExperimentResult,
    FieldStatus, ProfileField, RunResult, ThresholdMethod as TMethod, ThresholdOutcome, TrialEvent,
};
use serde_json::{json, Value};

use crate::ui::{self, err, out, panel, Style, Table};
use crate::{
    Cmd, ExportFormat, HelperCmd, Method, Mode, Template, EXIT_FAILURE, EXIT_NO_BOUNDARY, EXIT_OK,
    EXIT_TIMEOUT, EXIT_USAGE,
};

/// A command's early exit: print one error line (stderr) and, in JSON mode,
/// an error object on stdout.
struct Exit(i32);

type Res = Result<i32, Exit>;

fn fail(message: &str, code: i32, as_json: bool, kind: &str) -> Exit {
    eprintln!("{} {message}", err("Error:", Style::BoldRed));
    if as_json {
        println!("{}", json!({"error": kind, "detail": message}));
    }
    Exit(code)
}

fn usage(message: &str, as_json: bool) -> Exit {
    fail(message, EXIT_USAGE, as_json, "error")
}

fn emit_json(v: &impl serde::Serialize) {
    println!("{}", serde_json::to_string(v).unwrap_or_else(|_| "null".into()));
}

fn service_exit(e: ServiceError, as_json: bool) -> Exit {
    let kind = match e {
        ServiceError::Setup(_) => "setup_error",
        ServiceError::Cancelled(_) => "cancelled",
        _ => "error",
    };
    fail(&e.to_string(), EXIT_USAGE, as_json, kind)
}

fn load_profile(path: &Path, as_json: bool) -> Result<EnvironmentProfile, Exit> {
    load_profile_file(path).map_err(|e| fail(&e.to_string(), EXIT_USAGE, as_json, "profile_error"))
}

/// Fill `command` and `cwd` from a registered project; an explicit
/// `--command` still wins.
fn resolve_project(
    project: Option<&str>,
    command: Option<String>,
    cwd: Option<String>,
    as_json: bool,
) -> Result<(String, Option<String>), Exit> {
    let (mut command, mut cwd) = (command, cwd);
    if let Some(p) = project {
        let reg = Registry::default_location();
        let proj = reg.load(p).ok_or_else(|| {
            fail(
                &format!("No project '{p}' in {}", reg.dir().display()),
                EXIT_USAGE,
                as_json,
                "no_project",
            )
        })?;
        command = command.or(proj.command.clone());
        cwd = cwd.or(proj.cwd.clone());
        if command.is_none() {
            return Err(fail(
                &format!("project '{}' has no detected command; pass --command", proj.name),
                EXIT_USAGE,
                as_json,
                "no_command",
            ));
        }
    }
    match command {
        Some(c) if !c.trim().is_empty() => Ok((c, cwd)),
        _ => Err(fail(
            "one of --command or --project is required",
            EXIT_USAGE,
            as_json,
            "usage",
        )),
    }
}

fn check_timeout(t: f64, as_json: bool) -> Result<(), Exit> {
    if t > 0.0 && t <= defaults::MAX_TIMEOUT_SEC {
        Ok(())
    } else {
        Err(usage(
            &format!(
                "--timeout must be in (0, {}] seconds",
                g(defaults::MAX_TIMEOUT_SEC)
            ),
            as_json,
        ))
    }
}

/// A shell-friendly exit code for one run.
fn run_exit_code(r: &RunResult) -> i32 {
    if r.passed {
        return EXIT_OK;
    }
    if is_setup_error(r) {
        return EXIT_USAGE;
    }
    if r.error_type.as_deref() == Some("TimeoutExpired") {
        return EXIT_TIMEOUT;
    }
    match r.exit_code {
        0 => EXIT_FAILURE,
        c if c < 0 => 128 + c.abs(),
        c => c,
    }
}

/// A compact stderr line per engine event (never stdout).
fn progress(e: TrialEvent) {
    match e.kind {
        EventKind::Trial => {
            let mark = match e.passed {
                Some(true) => err("pass", Style::Green),
                Some(false) => err("FAIL", Style::Red),
                None => err("invalid", Style::Yellow),
            };
            let total = e.total.map(|t| format!("/{t}")).unwrap_or_default();
            let ms = e
                .duration_ms
                .filter(|d| *d > 0.0)
                .map(|d| err(&format!("  {d:.0} ms"), Style::Dim))
                .unwrap_or_default();
            eprintln!(
                "  {} trial {}{total}: {mark}{ms}",
                err(&format!("{:<16}", e.condition), Style::Dim),
                e.trial_index.unwrap_or(0) + 1
            );
        }
        EventKind::Evidence => {
            let flag = if e.decisive == Some(true) {
                format!("  {}", err("decisive", Style::BoldGreen))
            } else {
                String::new()
            };
            eprintln!(
                "  {} E = {} (threshold {:.0}, {} pairs){flag}",
                err(&format!("{:<16}", e.condition), Style::Dim),
                fmt_g(e.e_value.unwrap_or(0.0), 3),
                e.evidence_threshold.unwrap_or(0.0),
                e.pairs.unwrap_or(0)
            );
        }
        EventKind::SearchProbe => {
            let passed = e.extra.get("passed").and_then(Value::as_bool).unwrap_or(false);
            let mark = if passed {
                err("pass", Style::Green)
            } else {
                err("FAIL", Style::Red)
            };
            let est = e
                .boundary_estimate
                .map(|b| format!("  est {b:.2}"))
                .unwrap_or_default();
            eprintln!("  probe {:.2}: {mark}{est}", e.param_value.unwrap_or(0.0));
        }
        EventKind::PhaseStart if e.phase == "probe" => {
            eprintln!("  {}", err("probing that the command launches...", Style::Dim))
        }
        _ => {}
    }
}

pub fn dispatch(cmd: Cmd) -> i32 {
    let r: Res = match cmd {
        Cmd::Connect {
            source,
            branch,
            token,
            no_install,
            name,
            json,
        } => connect(&source, branch, token, !no_install, name, json),
        Cmd::Reinstall { project } => reinstall(&project),
        Cmd::Projects { remove, json } => projects(remove, json),
        Cmd::Capture { output, json } => capture(output, json),
        Cmd::Define {
            output,
            template,
            latency,
            loss,
        } => define(&output, template, latency, loss),
        Cmd::Run {
            command,
            project,
            profile,
            cwd,
            timeout,
            latency,
            loss,
            cpu_quota,
            force_proxy,
            cloud,
            json,
        } => run(RunArgs {
            command,
            project,
            profile,
            cwd,
            timeout,
            latency,
            loss,
            cpu_quota,
            force_proxy,
            cloud,
            json,
        }),
        Cmd::Experiment {
            command,
            project,
            profile,
            cwd,
            mode,
            trials,
            max_rounds,
            alpha,
            latency,
            loss,
            timeout,
            json,
        } => experiment(
            command, project, profile, cwd, mode, trials, max_rounds, alpha, latency, loss, timeout, json,
        ),
        Cmd::Demo {
            max_rounds,
            latency,
            loss,
            timeout,
            json,
        } => demo(max_rounds, latency, loss, timeout, json),
        Cmd::Threshold {
            command,
            project,
            profile,
            cwd,
            parameter,
            low,
            high,
            method,
            trials,
            max_trials,
            precision,
            timeout,
            json,
        } => threshold(
            command, project, profile, cwd, parameter, low, high, method, trials, max_trials, precision,
            timeout, json,
        ),
        Cmd::Minimize {
            command,
            project,
            profile,
            cwd,
            condition,
            runs,
            fail_rate,
            latency,
            loss,
            timeout,
            json,
        } => minimize(
            command, project, profile, cwd, condition, runs, fail_rate, latency, loss, timeout, json,
        ),
        Cmd::Cloud { profile } => cloud(profile),
        Cmd::Save {
            regression_id,
            profile,
            command,
            expected_exit,
            max_failure_rate,
            failure_signature,
            base_dir,
            force,
        } => save(
            &regression_id,
            &profile,
            &command,
            expected_exit,
            max_failure_rate,
            failure_signature,
            &base_dir,
            force,
        ),
        Cmd::Replay {
            regression,
            trials,
            timeout,
            base_dir,
            json,
        } => replay(&regression, trials, timeout, &base_dir, json),
        Cmd::Export {
            regression,
            output,
            format,
            base_dir,
        } => export(&regression, output, format, &base_dir),
        Cmd::Serve {
            host,
            port,
            origin,
            dashboard,
        } => serve(&host, port, origin, dashboard),
        Cmd::Doctor { no_network, json } => doctor(!no_network, json),
        Cmd::Version { json } => {
            if json {
                emit_json(
                    &json!({"morph": morph_types::MORPH_VERSION, "build": morph_runtime::morph_version(), "protocol": morph_shape_proto::PROTOCOL_VERSION}),
                );
            } else {
                println!("morph {}", morph_runtime::morph_version());
            }
            Ok(EXIT_OK)
        }
        Cmd::Helper { command } => helper(command),
    };
    match r {
        Ok(c) | Err(Exit(c)) => c,
    }
}

// ------------------------------------------------------------------ projects

fn print_project(p: &Project) {
    let mut t = Table::new(&format!("Connected: {}", p.name), &[]);
    t.row(vec![out("id", Style::Cyan), p.id.clone()]);
    let src = match (&p.repo, &p.commit) {
        (Some(r), Some(c)) => format!("{}  ({r}@{c})", p.source),
        _ => p.source.clone(),
    };
    t.row(vec![out("source", Style::Cyan), src]);
    t.row(vec![out("path", Style::Cyan), p.path.clone()]);
    t.row(vec![
        out("command", Style::Cyan),
        p.command
            .clone()
            .unwrap_or_else(|| out("not detected — pass --command", Style::Yellow)),
    ]);
    if let Some(v) = &p.venv {
        t.row(vec![out("venv", Style::Cyan), v.clone()]);
    }
    if !p.deps_failed.is_empty() {
        t.row(vec![
            out("deps", Style::Cyan),
            out(&format!("{} failed", p.deps_failed.len()), Style::Yellow),
        ]);
    }
    t.row(vec![out("files", Style::Cyan), p.file_count.to_string()]);
    print!("{}", t.render());
}

fn connect(
    source: &str,
    branch: Option<String>,
    token: Option<String>,
    install: bool,
    name: Option<String>,
    as_json: bool,
) -> Res {
    eprintln!(
        "{} {source} …  {}",
        err("Connecting", Style::Cyan),
        err(
            &format!(
                "(auth: {})",
                morph_projects::github::token_source(token.as_deref())
            ),
            Style::Dim
        )
    );
    let opts = morph_projects::ConnectOptions {
        token: token.as_deref(),
        branch: branch.as_deref(),
        install,
        name: name.as_deref(),
    };
    let mut log = |m: &str| eprintln!("  {}", err(m, Style::Dim));
    let proj = morph_projects::connect(source, opts, &Registry::default_location(), &mut log)
        .map_err(|e| fail(&e.to_string(), EXIT_USAGE, as_json, "connect_error"))?;
    if as_json {
        emit_json(&proj);
        return Ok(EXIT_OK);
    }
    print_project(&proj);
    if !proj.deps_failed.is_empty() {
        println!(
            "{} {} dependency step(s) failed ({}). Retry with:  morph reinstall {}",
            out("note:", Style::Yellow),
            proj.deps_failed.len(),
            proj.deps_failed.join(", "),
            proj.id
        );
    }
    println!(
        "\n{}  morph experiment --project {}",
        out("next:", Style::Green),
        proj.id
    );
    Ok(EXIT_OK)
}

fn reinstall(project: &str) -> Res {
    let reg = Registry::default_location();
    let proj = reg.load(project).ok_or_else(|| {
        usage(
            &format!("No project '{project}' in {}", reg.dir().display()),
            false,
        )
    })?;
    eprintln!("{} {} …", err("Reinstalling", Style::Cyan), proj.name);
    let mut log = |m: &str| eprintln!("  {}", err(m, Style::Dim));
    let updated =
        morph_projects::reinstall(&proj, &reg, &mut log).map_err(|e| usage(&e.to_string(), false))?;
    print_project(&updated);
    if !updated.deps_failed.is_empty() {
        println!(
            "{} {}",
            out("still failing:", Style::Yellow),
            updated.deps_failed.join(", ")
        );
        return Ok(EXIT_FAILURE);
    }
    println!("{}", out("all dependencies installed.", Style::Green));
    Ok(EXIT_OK)
}

fn projects(remove: Option<String>, as_json: bool) -> Res {
    let reg = Registry::default_location();
    if let Some(r) = remove {
        let ok = reg.delete(&r);
        if as_json {
            emit_json(&json!({"removed": ok, "project": r}));
        } else if ok {
            println!("{} {r}", out("removed", Style::Green));
        } else {
            eprintln!("{} {r}", err("no such project:", Style::Yellow));
        }
        return Ok(if ok { EXIT_OK } else { EXIT_FAILURE });
    }
    let rows = reg.list();
    if as_json {
        emit_json(&rows);
        return Ok(EXIT_OK);
    }
    if rows.is_empty() {
        println!("{}", out("no projects — `morph connect <repo|dir>`", Style::Dim));
        return Ok(EXIT_OK);
    }
    let mut t = Table::new("Connected projects", &["id", "name", "source", "command"]);
    for p in rows {
        let src = match (&p.repo, &p.commit) {
            (Some(r), Some(c)) => format!("{} {r}@{c}", p.source),
            _ => p.source.clone(),
        };
        t.row(vec![
            out(&p.id, Style::Cyan),
            p.name.clone(),
            src,
            out(p.command.as_deref().unwrap_or("—"), Style::Dim),
        ]);
    }
    print!("{}", t.render());
    Ok(EXIT_OK)
}

// -------------------------------------------------------------- environments

fn write_profile(path: &Path, p: &EnvironmentProfile) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(p).unwrap_or_default())
}

fn capture(output: Option<PathBuf>, as_json: bool) -> Res {
    eprintln!("{}", err("Capturing host environment...", Style::BoldCyan));
    let profile = morph_profile::capture_environment();
    match output {
        Some(path) => {
            write_profile(&path, &profile).map_err(|e| usage(&e.to_string(), as_json))?;
            if as_json {
                emit_json(&json!({"saved": path.display().to_string()}));
            } else {
                println!(
                    "{} {}",
                    out("Profile saved to:", Style::BoldGreen),
                    path.display()
                );
            }
        }
        None if as_json => emit_json(&profile),
        // Plain JSON so `morph capture > p.json` is valid.
        None => println!("{}", serde_json::to_string_pretty(&profile).unwrap_or_default()),
    }
    Ok(EXIT_OK)
}

fn define(output: &Path, template: Template, latency: f64, loss: f64) -> Res {
    let mut base = morph_profile::capture_environment();
    let name = match template {
        Template::Default => "default",
        Template::HighLatency => {
            // 120 ms / 18 % is the flagship fixture's operating point.
            base = default_target_profile(latency, loss, Some(base));
            "high-latency"
        }
        Template::Constrained => {
            base.cpu.cores = ProfileField::new(2, FieldStatus::Requested);
            base.memory.total_mb = ProfileField::new(4096, FieldStatus::Requested);
            "constrained"
        }
    };
    write_profile(output, &base).map_err(|e| usage(&e.to_string(), false))?;
    println!(
        "{} {}",
        out(
            &format!("Template profile ({name}) written to:"),
            Style::BoldGreen
        ),
        output.display()
    );
    Ok(EXIT_OK)
}

// ----------------------------------------------------------- run & experiment

struct RunArgs {
    command: Option<String>,
    project: Option<String>,
    profile: Option<PathBuf>,
    cwd: Option<String>,
    timeout: f64,
    latency: Option<f64>,
    loss: Option<f64>,
    cpu_quota: Option<f64>,
    force_proxy: bool,
    cloud: bool,
    json: bool,
}

fn run(a: RunArgs) -> Res {
    let as_json = a.json;
    check_timeout(a.timeout, as_json)?;
    let (command, cwd) = resolve_project(a.project.as_deref(), a.command, a.cwd, as_json)?;
    let mut profile = match &a.profile {
        Some(p) => Some(load_profile(p, as_json)?),
        None => None,
    };
    if profile.is_none() && (a.latency.is_some() || a.loss.is_some() || a.cpu_quota.is_some()) {
        let mut p = default_target_profile(a.latency.unwrap_or(0.0), a.loss.unwrap_or(0.0), None);
        if let Some(q) = a.cpu_quota {
            p.cpu.quota_percent = Some(ProfileField::requested(q));
        }
        p.validate().map_err(|e| usage(&e.0, as_json))?;
        profile = Some(p);
    }
    if a.cloud && profile.is_none() {
        return Err(usage(
            "--cloud needs a --profile to assess against the worker",
            as_json,
        ));
    }
    let controller = Controller::new(a.force_proxy);
    let cwd_note = cwd
        .as_ref()
        .map(|c| err(&format!("  (cwd: {c})"), Style::Dim))
        .unwrap_or_default();
    eprintln!("{} {command}{cwd_note}", err("Executing:", Style::Cyan));
    let spec = RunSpec::new(command.clone(), a.timeout).cwd(cwd.clone());
    let mut placement = None;
    let result = match (&profile, a.cloud) {
        (Some(p), true) => {
            let cfg = morph_service::config::load_config(None).config;
            let (r, pl) = morph_remote::run_anywhere(
                p,
                &command,
                a.timeout,
                Some(&cfg.cloud),
                &controller,
                true,
                cwd.clone().map(Into::into),
            )
            .map_err(|e| fail(&e.to_string(), EXIT_USAGE, as_json, "not_reproducible"))?;
            placement = Some(pl);
            r
        }
        (Some(p), false) => controller.run(p, &spec),
        (None, _) => controller.run_unconstrained(&spec),
    };
    let code = run_exit_code(&result);
    let setup = is_setup_error(&result);
    // Machine mode: one JSON document and nothing else; the remote worker
    // contract parses exactly this.
    if as_json {
        if setup {
            eprintln!(
                "{} {}",
                err("Error:", Style::BoldRed),
                setup_error_message(&result, &command, cwd.as_deref())
            );
        }
        emit_json(&result);
        return Ok(code);
    }
    if setup {
        return Err(usage(
            &setup_error_message(&result, &command, cwd.as_deref()),
            false,
        ));
    }
    if let Some(pl) = placement.filter(|p| p.location == "cloud") {
        println!(
            "{} -- {}",
            out("Routed to the cloud worker", Style::Yellow),
            pl.summary()
        );
    }
    let peak = result
        .peak_memory_mb
        .map(|m| format!("{m:.1} MB"))
        .unwrap_or_else(|| "N/A".into());
    let mut body = format!(
        "Exit Code: {}\nDuration: {:.1}ms\nPeak Memory: {peak}\nPassed: {}",
        result.exit_code,
        result.duration_ms,
        if result.passed { "True" } else { "False" }
    );
    if !result.passed {
        let detail: Vec<&str> = [result.error_type.as_deref(), result.error_message.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        let detail = if detail.is_empty() {
            format!("exited with code {}", result.exit_code)
        } else {
            detail.join(": ")
        };
        body.push_str(&format!("\nError: {detail}"));
    }
    let (title, style) = if result.passed {
        ("Run Result [PASS]", Style::BoldGreen)
    } else {
        ("Run Result [FAIL]", Style::BoldRed)
    };
    print!("{}", panel(title, &body, style));
    if !result.stdout.is_empty() {
        println!("{}", out("STDOUT:", Style::Bold));
        println!("{}", result.stdout.trim());
    }
    if !result.stderr.is_empty() {
        println!("{}", out("STDERR:", Style::BoldRed));
        println!("{}", result.stderr.trim());
    }
    Ok(code)
}

fn pct0(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

fn signed_pct0(x: f64) -> String {
    format!("{:+.0}%", x * 100.0)
}

fn experiment_table(r: &ExperimentResult) -> Table {
    let sequential = r
        .comparisons
        .iter()
        .any(|c| c.method == ComparisonMethod::PairedEValue);
    let mut headers = vec!["Condition", "Failures", "Rate", "Δ risk (95% CI)"];
    if sequential {
        headers.push("E-value (pairs)");
    }
    headers.extend(["p-value", "Effect"]);
    let right: Vec<usize> = if sequential {
        vec![1, 2, 3, 4, 5]
    } else {
        vec![1, 2, 3, 4]
    };
    let mut t = Table::new("Causal Isolation Results", &headers).right_align(&right);
    if let Some(b) = &r.baseline {
        let mut row = vec![
            out("baseline", Style::Cyan),
            format!("{}/{}", b.failures, b.total_runs),
            pct0(b.failure_rate()),
            "-".into(),
        ];
        if sequential {
            row.push("-".into());
        }
        row.extend(["-".into(), "control".into()]);
        t.row(row);
    }
    for c in &r.comparisons {
        let effect = match c.effect_label {
            EffectLabel::SignificantIncrease => out("significant increase", Style::BoldRed),
            EffectLabel::SignificantDecrease => out("significant decrease", Style::BoldGreen),
            EffectLabel::NoEffect => out("no effect", Style::Dim),
        };
        let ci = match (c.risk_difference, c.risk_difference_ci) {
            (None, _) => "-".into(),
            (Some(d), Some((lo, hi))) => {
                format!("{} [{}, {}]", signed_pct0(d), signed_pct0(lo), signed_pct0(hi))
            }
            (Some(d), None) => signed_pct0(d),
        };
        let mut row = vec![
            out(&c.condition_label, Style::Cyan),
            format!("{}/{}", c.treatment_failures, c.treatment_total),
            pct0(c.treatment_failure_rate()),
            ci,
        ];
        if sequential {
            let mut ev = c.e_value.map(|e| fmt_g(e, 3)).unwrap_or_else(|| "-".into());
            if let Some(p) = c.pairs {
                ev.push_str(&format!(
                    " ({p} pairs{}",
                    if c.stopped_early == Some(true) {
                        ", stopped early)"
                    } else {
                        ")"
                    }
                ));
            }
            row.push(ev);
        }
        row.push(c.p_value.map(|p| format!("{p:.4}")).unwrap_or_else(|| "-".into()));
        row.push(effect);
        t.row(row);
    }
    t
}

fn print_experiment(r: &ExperimentResult, mode: &str) {
    print!("{}", experiment_table(r).render());
    let style = match r.classification {
        Classification::EnvironmentCaused => Style::BoldRed,
        Classification::EnvironmentExposed => Style::BoldYellow,
        Classification::ApplicationInternal => Style::Magenta,
        Classification::NoEffect => Style::BoldGreen,
        Classification::Unknown => Style::Bold,
    };
    let mut body = out(r.classification.as_str(), style);
    if !r.strongest_condition.is_empty() && r.strongest_condition != "none" {
        body.push_str(&format!("  (strongest: {})", r.strongest_condition));
    }
    body.push_str(&format!("\n{}", r.summary));
    for note in &r.warnings {
        if !r.summary.contains(note.trim()) {
            body.push_str(&format!("\n{} {note}", out("note:", Style::Yellow)));
        }
    }
    print!("{}", panel(&format!("Verdict ({mode} mode)"), &body, style));
}

#[allow(clippy::too_many_arguments)]
fn experiment(
    command: Option<String>,
    project: Option<String>,
    profile: Option<PathBuf>,
    cwd: Option<String>,
    mode: Mode,
    trials: u32,
    max_rounds: u32,
    alpha: f64,
    latency: f64,
    loss: f64,
    timeout: f64,
    as_json: bool,
) -> Res {
    check_timeout(timeout, as_json)?;
    let (command, cwd) = resolve_project(project.as_deref(), command, cwd, as_json)?;
    let target = match &profile {
        Some(p) => load_profile(p, as_json)?,
        None => default_target_profile(latency, loss, None),
    };
    let mode_name = match mode {
        Mode::Sequential => "sequential",
        Mode::Batch => "batch",
    };
    let mut spec = IsolationSpec::new(command, Some(target));
    spec.cwd = cwd.map(Into::into);
    spec.timeout = timeout;
    spec.mode = mode_name.into();
    spec.trials = trials;
    spec.max_rounds = max_rounds;
    spec.alpha = alpha;
    let budget = if matches!(mode, Mode::Sequential) {
        format!("{max_rounds} rounds max")
    } else {
        format!("{trials} trials per condition")
    };
    eprintln!(
        "{}",
        err(
            &format!("Running causal experiment ({mode_name}, {budget})..."),
            Style::BoldCyan
        )
    );
    let mut result = run_isolation(&spec, &Controller::new(false), None, &mut progress)
        .map_err(|e| service_exit(e, as_json))?;
    if result.experiment_id.is_empty() {
        result.experiment_id = format!("exp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    }
    if as_json {
        emit_json(&result);
    } else {
        print_experiment(&result, mode_name);
    }
    Ok(if result.classification == Classification::NoEffect {
        EXIT_OK
    } else {
        EXIT_FAILURE
    })
}

/// `morph-demo` next to this binary, else on `PATH`.
fn demo_binary() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "morph-demo.exe"
    } else {
        "morph-demo"
    };
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(name)))
        .filter(|p| p.is_file());
    sibling.or_else(|| {
        std::env::var_os("PATH").and_then(|ps| {
            std::env::split_paths(&ps)
                .map(|d| d.join(name))
                .find(|p| p.is_file())
        })
    })
}

fn demo(max_rounds: u32, latency: f64, loss: f64, timeout: f64, as_json: bool) -> Res {
    let bin = demo_binary()
        .ok_or_else(|| usage("morph-demo is not installed next to morph or on PATH", as_json))?;
    let path = bin.display().to_string();
    // The Windows runner splits the program off the command line with
    // CreateProcess rules, which know double quotes only.
    let quoted = if cfg!(windows) {
        format!("\"{path}\"")
    } else {
        morph_remote::worker::sh_quote(&path)
    };
    let command = format!("{quoted} pool_retry test");
    eprintln!(
        "{} {} under {latency:.0} ms / {loss:.0} % loss (sequential, {max_rounds} rounds max)",
        err("Demo:", Style::BoldCyan),
        defaults::DEMO_COMMAND
    );
    experiment(
        Some(command),
        None,
        None,
        None,
        Mode::Sequential,
        defaults::TRIALS,
        max_rounds,
        defaults::ALPHA,
        latency,
        loss,
        timeout,
        as_json,
    )
}

#[allow(clippy::too_many_arguments)]
fn threshold(
    command: Option<String>,
    project: Option<String>,
    profile: Option<PathBuf>,
    cwd: Option<String>,
    parameter: String,
    low: f64,
    high: f64,
    method: Method,
    trials: u32,
    max_trials: u32,
    precision: Option<f64>,
    timeout: f64,
    as_json: bool,
) -> Res {
    check_timeout(timeout, as_json)?;
    let (command, cwd) = resolve_project(project.as_deref(), command, cwd, as_json)?;
    if high <= low {
        return Err(usage(
            &format!(
                "--high ({}) must be greater than --low ({})",
                morph_types::pyfmt::float_repr(high),
                morph_types::pyfmt::float_repr(low)
            ),
            as_json,
        ));
    }
    let base = match &profile {
        Some(p) => Some(load_profile(p, as_json)?),
        None => None,
    };
    let mut spec = ThresholdSpec::new(command, parameter.clone());
    spec.low = low;
    spec.high = high;
    spec.profile = base;
    spec.cwd = cwd.map(Into::into);
    spec.timeout = timeout;
    spec.method = match method {
        Method::Bayes => "bayes",
        Method::Bisect => "bisect",
    }
    .into();
    spec.trials = trials;
    spec.precision = precision;
    spec.max_trials = max_trials;
    eprintln!(
        "{}",
        err(
            &format!(
                "Searching threshold for '{parameter}' in [{}, {}] ({}, precision {})...",
                morph_types::pyfmt::float_repr(low),
                morph_types::pyfmt::float_repr(high),
                spec.method,
                g(spec.effective_precision())
            ),
            Style::BoldCyan
        )
    );
    let t = run_threshold(&spec, &Controller::new(false), None, &mut progress)
        .map_err(|e| service_exit(e, as_json))?;
    let found = t.outcome == ThresholdOutcome::BoundaryFound;
    if as_json {
        emit_json(&t);
        return Ok(if found { EXIT_OK } else { EXIT_NO_BOUNDARY });
    }
    let num = |v: Option<f64>| v.map(|x| format!("{x:.2}")).unwrap_or_else(|| "none".into());
    let method_name = if t.method == TMethod::ProbabilisticBisection {
        "probabilistic_bisection"
    } else {
        "bisection"
    };
    let mut lines = vec![
        format!("Parameter:         {}", t.parameter),
        format!("Method:            {method_name}"),
        format!("Outcome:           {}", t.outcome.as_str()),
        format!(
            "Boundary estimate: {}{}",
            num(t.boundary_estimate),
            if found { "" } else { "  (no boundary in range)" }
        ),
    ];
    if t.method == TMethod::ProbabilisticBisection {
        let mass = t
            .credible_mass
            .map(|m| format!("{:.0}%", m * 100.0))
            .unwrap_or_else(|| "credible".into());
        lines.push(format!(
            "{mass} credible interval: [{}, {}]",
            num(t.credible_low),
            num(t.credible_high)
        ));
        lines.push(format!(
            "P(boundary in range): {:.2}   P(never fails): {:.2}   P(always fails): {:.2}",
            t.probability_boundary_in_range.unwrap_or(0.0),
            t.probability_never_fails.unwrap_or(0.0),
            t.probability_always_fails.unwrap_or(0.0)
        ));
        lines.push(format!("Trials:            {}", t.trials.unwrap_or(0)));
    } else {
        lines.push(format!("Safe bound:        {}", num(t.safe_value)));
        lines.push(format!("Failing bound:     {}", num(t.failure_value)));
        lines.push(format!(
            "Probed points:     {} x {} trials",
            t.search_points.len(),
            t.trials.unwrap_or(trials)
        ));
    }
    if !found {
        let why = match t.outcome {
            ThresholdOutcome::NeverFails => format!(
                "the command passed across the whole range up to {}",
                morph_types::pyfmt::float_repr(high)
            ),
            ThresholdOutcome::AlwaysFails => format!(
                "the command already failed at {}",
                morph_types::pyfmt::float_repr(low)
            ),
            _ => "the evidence does not place a boundary inside the range".into(),
        };
        lines.push(format!("{} {why}.", out("No threshold in range:", Style::Yellow)));
    }
    print!(
        "{}",
        panel(
            "Threshold Search Result",
            &lines.join("\n"),
            if found {
                Style::BoldGreen
            } else {
                Style::BoldYellow
            }
        )
    );
    Ok(if found { EXIT_OK } else { EXIT_NO_BOUNDARY })
}

#[allow(clippy::too_many_arguments)]
fn minimize(
    command: Option<String>,
    project: Option<String>,
    profile: Option<PathBuf>,
    cwd: Option<String>,
    condition: Vec<String>,
    runs: u32,
    fail_rate: f64,
    latency: f64,
    loss: f64,
    timeout: f64,
    as_json: bool,
) -> Res {
    check_timeout(timeout, as_json)?;
    let (command, cwd) = resolve_project(project.as_deref(), command, cwd, as_json)?;
    let target = match &profile {
        Some(p) => load_profile(p, as_json)?,
        None => default_target_profile(latency, loss, None),
    };
    let spec = MinimizeSpec {
        command,
        target_profile: target,
        conditions: (!condition.is_empty()).then_some(condition),
        base_profile: None,
        cwd: cwd.map(Into::into),
        timeout,
        runs,
        failure_rate_threshold: fail_rate,
        probe: true,
    };
    eprintln!(
        "{}",
        err(
            &format!("Minimising the failing condition set ({runs} runs per subset)..."),
            Style::BoldCyan
        )
    );
    let o = run_minimize(&spec, &Controller::new(false), None).map_err(|e| service_exit(e, as_json))?;
    if as_json {
        emit_json(&o);
    } else {
        let mut t = Table::new("Subsets tried", &["#", "Conditions", "Fails"]).right_align(&[0]);
        for (i, h) in o.history.iter().enumerate() {
            let conds: Vec<String> = h["conditions"]
                .as_array()
                .map(|a| a.iter().filter_map(|c| c.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let fails = h["fails"].as_bool().unwrap_or(false);
            t.row(vec![
                (i + 1).to_string(),
                out(
                    &if conds.is_empty() {
                        "(none)".to_string()
                    } else {
                        conds.join(", ")
                    },
                    Style::Cyan,
                ),
                if fails {
                    out("yes", Style::Red)
                } else {
                    out("no", Style::Green)
                },
            ]);
        }
        print!("{}", t.render());
        let body = if o.reproduced {
            format!("{}\n{}", out(&o.minimal.join(", "), Style::Bold), o.summary)
        } else {
            o.summary.clone()
        };
        let (title, style) = if o.reproduced {
            ("Minimal failing condition set", Style::BoldRed)
        } else {
            ("Not reproduced", Style::BoldYellow)
        };
        print!("{}", panel(title, &body, style));
    }
    Ok(if o.reproduced { EXIT_OK } else { EXIT_FAILURE })
}

fn cloud(profile: Option<PathBuf>) -> Res {
    if let Some(p) = profile {
        let cap = morph_remote::assess_locally(&load_profile(&p, false)?);
        if cap.reproducible_locally() {
            println!(
                "{} - no worker needed.",
                out("Reproducible locally", Style::BoldGreen)
            );
        } else {
            let mut t = Table::new(
                "This host falls short of the profile",
                &[
                    "Resource",
                    "Requested",
                    "This host",
                    "Why it needs another machine",
                ],
            );
            for s in &cap.shortfalls {
                t.row(vec![
                    s.field_path.clone(),
                    morph_types::pyfmt::py_str(&s.requested),
                    morph_types::pyfmt::py_str(&s.available),
                    s.detail.clone(),
                ]);
            }
            print!("{}", t.render());
            println!(
                "{} - this run needs a worker.",
                out("NOT_REPRODUCIBLE_LOCALLY", Style::Yellow)
            );
        }
    }
    let cfg = morph_service::config::load_config(None).config;
    let worker = morph_remote::RemoteWorker::new(Some(&cfg.cloud));
    println!();
    if !worker.configured() {
        println!(
            "{}",
            out("No worker configured. Set cloud.host in morph.yaml, or the MORPH_CLOUD_HOST / MORPH_CLOUD_USER / MORPH_CLOUD_SSH_KEY variables.", Style::Dim)
        );
        return Ok(EXIT_OK);
    }
    if morph_remote::worker::network_disabled() {
        return Err(usage(
            "MORPH_NO_NETWORK is set: refusing to probe the worker",
            false,
        ));
    }
    eprintln!(
        "{} {} ...",
        err("Probing", Style::Cyan),
        worker.target().unwrap_or_default()
    );
    let info = worker.check();
    let mark = |ok: bool| {
        if ok {
            out("yes", Style::Green)
        } else {
            out("no", Style::Red)
        }
    };
    let mut lines = vec![
        format!("Reachable:       {}", mark(info.reachable)),
        format!(
            "Morph version:   {}",
            if info.morph_version.is_empty() {
                "-"
            } else {
                &info.morph_version
            }
        ),
        format!("Morph installed: {}", mark(info.morph_installed)),
        format!("Can shape net:   {}", mark(info.can_shape_network)),
    ];
    if !info.detail.is_empty() {
        lines.push(String::new());
        lines.push(info.detail.clone());
    }
    print!(
        "{}",
        panel(
            "Cloud worker",
            &lines.join("\n"),
            if info.usable() { Style::Green } else { Style::Red }
        )
    );
    Ok(if info.usable() { EXIT_OK } else { EXIT_FAILURE })
}

// ---------------------------------------------------------------- regressions

#[allow(clippy::too_many_arguments)]
fn save(
    id: &str,
    profile: &Path,
    command: &str,
    expected_exit: i32,
    max_rate: f64,
    signature: Option<String>,
    dir: &Path,
    force: bool,
) -> Res {
    if !morph_regress::bundle::is_valid_id(id) || id.len() > 64 {
        return Err(usage(&format!("Invalid regression id '{id}': use 1-64 letters, digits, '.', '_' or '-' (no path separators)."), false));
    }
    if !(0.0..=1.0).contains(&max_rate) {
        return Err(usage("--max-failure-rate must be between 0 and 1", false));
    }
    let artifact = morph_types::RegressionArtifact {
        regression_id: id.into(),
        environment: load_profile(profile, false)?,
        command: command.into(),
        expected_exit_code: expected_exit,
        expected_max_failure_rate: max_rate,
        failure_signature: signature,
        created_at: morph_types::now_iso(),
        metadata: Default::default(),
    };
    let out_dir = morph_regress::save(&artifact, Some(dir), force, &morph_runtime::morph_version()).map_err(
        |e| match e {
            morph_regress::BundleError::Exists(_) => {
                usage(&format!("{e}; pass --force to replace it"), false)
            }
            other => usage(&other.to_string(), false),
        },
    )?;
    println!(
        "{} {}",
        out("Saved regression bundle:", Style::BoldGreen),
        out_dir.display()
    );
    println!("  replay:  morph replay {id}");
    println!(
        "  export:  morph export {id} -o test_morph_{}.sh",
        morph_regress::export::safe_identifier(id)
    );
    Ok(EXIT_OK)
}

fn replay(regression: &str, trials: u32, timeout: f64, dir: &Path, as_json: bool) -> Res {
    check_timeout(timeout, as_json)?;
    if trials < 1 {
        return Err(usage("--trials must be at least 1", as_json));
    }
    eprintln!("{} {regression}", err("Replaying regression:", Style::BoldCyan));
    let artifact = morph_regress::load(regression, Some(dir)).map_err(|e| match e {
        morph_regress::BundleError::NotFound(_) => fail(
            &format!("regression bundle not found: {e}"),
            EXIT_USAGE,
            as_json,
            "not_found",
        ),
        other => usage(&format!("malformed regression bundle: {other}"), as_json),
    })?;
    let result = morph_regress::replay(&artifact, &Controller::new(false), trials, timeout, None);
    if !result.runs.is_empty() && result.runs.iter().all(is_setup_error) {
        return Err(fail(
            &setup_error_message(&result.runs[0], &result.regression.command, None),
            EXIT_USAGE,
            as_json,
            "setup_error",
        ));
    }
    if as_json {
        emit_json(&result);
        return Ok(if result.matches_expected {
            EXIT_OK
        } else {
            EXIT_FAILURE
        });
    }
    let mut t = Table::new(
        &format!("Replay Results: {}", result.regression_id),
        &["Metric", "Value"],
    );
    t.row(vec![
        out("Total Trials", Style::Cyan),
        result.total_runs.to_string(),
    ]);
    t.row(vec![out("Failures", Style::Cyan), result.failures.to_string()]);
    t.row(vec![
        out("Failure Rate", Style::Cyan),
        format!("{:.1}%", result.failure_rate * 100.0),
    ]);
    t.row(vec![
        out("Invariant Status", Style::Cyan),
        if result.matches_expected {
            out("COMPLIANT", Style::Green)
        } else {
            out("VIOLATION", Style::Red)
        },
    ]);
    print!("{}", t.render());
    Ok(if result.matches_expected {
        EXIT_OK
    } else {
        EXIT_FAILURE
    })
}

fn export(regression: &str, output: Option<PathBuf>, format: ExportFormat, dir: &Path) -> Res {
    let artifact = morph_regress::load(regression, Some(dir)).map_err(|e| match e {
        morph_regress::BundleError::NotFound(_) => usage(&format!("regression bundle not found: {e}"), false),
        other => usage(&format!("malformed regression bundle: {other}"), false),
    })?;
    let fmt = match format {
        ExportFormat::Sh => morph_regress::Format::Shell,
        ExportFormat::Pytest => morph_regress::Format::Pytest,
        ExportFormat::Github => morph_regress::Format::GithubActions,
    };
    let bundle_ref = if morph_regress::bundle::is_valid_id(regression) && !Path::new(regression).is_dir() {
        regression.to_string()
    } else {
        morph_regress::locate(regression, Some(dir))
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| regression.into())
    };
    let code = morph_regress::export_ci_test(&artifact, &bundle_ref, fmt);
    let path = output.unwrap_or_else(|| PathBuf::from(fmt.file_name(&artifact.regression_id)));
    if let Some(parent) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| usage(&e.to_string(), false))?;
    }
    std::fs::write(&path, code).map_err(|e| usage(&e.to_string(), false))?;
    #[cfg(unix)]
    if fmt == morph_regress::Format::Shell {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
    }
    println!(
        "{} {}",
        out("CI test generated successfully:", Style::BoldGreen),
        path.display()
    );
    Ok(EXIT_OK)
}

// --------------------------------------------------------- interfaces & health

fn serve(host: &str, port: u16, origin: Vec<String>, dashboard: Option<PathBuf>) -> Res {
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "::1");
    let mut opts = morph_daemon::ServeOptions::new();
    opts.origins = origin;
    opts.dashboard_dir = dashboard;
    if !loopback {
        opts.allowed_hosts = vec!["*".into()];
        eprint!(
            "{}",
            ui::panel(
                "WARNING",
                &format!("Binding to {host}: the Morph API runs arbitrary commands and has no authentication.\nAnyone who can reach this port can execute code on this machine. Only do this on a trusted network."),
                Style::BoldRed
            )
        );
    }
    let addr: std::net::SocketAddr =
        format!("{}:{port}", if host == "localhost" { "127.0.0.1" } else { host })
            .parse()
            .map_err(|e| usage(&format!("invalid --host: {e}"), false))?;
    eprintln!(
        "{}",
        err(
            &format!("Starting Morph API Server at http://{host}:{port}"),
            Style::BoldGreen
        )
    );
    let rt = tokio::runtime::Runtime::new().map_err(|e| usage(&e.to_string(), false))?;
    rt.block_on(morph_daemon::serve(addr, opts))
        .map_err(|e| usage(&format!("server failed: {e}"), false))?;
    Ok(EXIT_OK)
}

fn doctor(network: bool, as_json: bool) -> Res {
    let checks = morph_service::doctor::doctor(network);
    let failed = checks.iter().filter(|c| c.status == "fail").count();
    if as_json {
        emit_json(&json!({"ok": failed == 0, "checks": checks}));
        return Ok(if failed > 0 { EXIT_FAILURE } else { EXIT_OK });
    }
    let mut t = Table::new("morph doctor", &["Check", "Status", "Detail"]);
    for c in &checks {
        let mark = match c.status.as_str() {
            "ok" => out("ok", Style::Green),
            "warn" => out("warn", Style::Yellow),
            "fail" => out("FAIL", Style::BoldRed),
            "skip" => out("skip", Style::Dim),
            other => other.to_string(),
        };
        t.row(vec![out(&c.name, Style::Cyan), mark, c.detail.clone()]);
    }
    print!("{}", t.render());
    if failed > 0 {
        println!("{}", out(&format!("{failed} check(s) failed."), Style::BoldRed));
        return Ok(EXIT_FAILURE);
    }
    println!("{}", out("All checks passed.", Style::BoldGreen));
    Ok(EXIT_OK)
}

fn helper(cmd: HelperCmd) -> Res {
    use morph_shape_proto::{Request, Response};
    match cmd {
        HelperCmd::Install => {
            let bin = morph_shape::helper::shaperd_binary()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "/usr/local/bin/morph-shaperd".into());
            let sock = morph_shape::helper::socket_path().display().to_string();
            if cfg!(target_os = "macos") {
                println!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<!-- Save as /Library/LaunchDaemons/dev.morph.shaperd.plist, then: sudo launchctl load -w /Library/LaunchDaemons/dev.morph.shaperd.plist -->\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>dev.morph.shaperd</string>\n  <key>ProgramArguments</key><array><string>{bin}</string><string>--socket</string><string>{sock}</string></array>\n  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key><true/>\n</dict></plist>"
                );
            } else {
                println!(
                    "# Save as /etc/systemd/system/morph-shaperd.service, create the group (sudo groupadd morph;\n# sudo usermod -aG morph $USER), then: sudo systemctl enable --now morph-shaperd\n[Unit]\nDescription=Morph privileged shaping helper\n\n[Service]\nExecStartPre={bin} --cleanup\nExecStart={bin} --socket {sock}\nRestart=on-failure\nNoNewPrivileges=yes\nProtectHome=yes\nPrivateTmp=yes\n\n[Install]\nWantedBy=multi-user.target"
                );
            }
            Ok(EXIT_OK)
        }
        HelperCmd::Status { json } => {
            let Some(h) = morph_shape::helper::discover_fresh() else {
                if json {
                    emit_json(&json!({"available": false}));
                } else {
                    println!(
                        "{}",
                        out(
                            "helper not available: native shaping is off, the user-space proxy is used",
                            Style::Yellow
                        )
                    );
                }
                return Ok(EXIT_FAILURE);
            };
            let entries = match h.ask(&Request::Status) {
                Ok(Response::Status { entries }) => entries,
                _ => Vec::new(),
            };
            if json {
                emit_json(
                    &json!({"available": true, "via": h.via, "platform": h.platform, "capabilities": h.capabilities, "applied": entries}),
                );
            } else {
                println!(
                    "helper reachable via {} on {}: {}",
                    h.via, h.platform, h.capabilities.network_mechanism
                );
                println!(
                    "network={} cgroups={}",
                    h.capabilities.network, h.capabilities.cgroups
                );
                for e in entries {
                    println!(
                        "  {} {}: {} [helper pid {}]",
                        e.kind, e.run_id, e.detail, e.owner_pid
                    );
                }
            }
            Ok(EXIT_OK)
        }
        HelperCmd::Cleanup => {
            let local = morph_shape::journal::cleanup_stale(&morph_shape::journal::state_dir());
            for (e, ok) in &local {
                println!(
                    "{} {}: {}",
                    if *ok { "reverted" } else { "FAILED" },
                    e.kind,
                    e.detail
                );
            }
            let Some(h) = morph_shape::helper::discover_fresh() else {
                println!(
                    "helper not available; reverted {} user-level change(s)",
                    local.len()
                );
                return Ok(EXIT_OK);
            };
            match h.ask(&Request::CleanupAll) {
                Ok(Response::Reverted { count, failures }) => {
                    println!("helper reverted {count} change(s)");
                    for f in &failures {
                        println!("  failed: {f}");
                    }
                    Ok(if failures.is_empty() {
                        EXIT_OK
                    } else {
                        EXIT_FAILURE
                    })
                }
                Ok(Response::Error { message }) => Err(usage(&message, false)),
                other => Err(usage(&format!("unexpected reply {other:?}"), false)),
            }
        }
    }
}

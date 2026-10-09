//! Registry, detection, GitHub helpers and local connect.

use std::fs;

use morph_projects::github::{git_auth_env, normalize_repo, redact};
use morph_projects::setup::looks_like_repo;
use morph_projects::*;

fn dir_with(files: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (name, body) in files {
        let p = d.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    d
}

#[test]
fn detects_how_to_run_a_project() {
    type Case<'a> = (&'a [(&'a str, &'a str)], Option<&'a str>);
    let cases: &[Case] = &[
        (
            &[(
                "pyproject.toml",
                "[project]\nname='x'\n[project.scripts]\nsample = 'x:main'\n",
            )],
            Some("sample --help"),
        ),
        (&[("main.py", ""), ("app.py", "")], Some("python3 main.py")),
        (&[("manage.py", "")], Some("python3 manage.py check")),
        (
            &[("package.json", r#"{"scripts": {"test": "jest"}}"#)],
            Some("npm test"),
        ),
        (
            &[(
                "package.json",
                r#"{"scripts": {"start": "node s", "test": "jest"}}"#,
            )],
            Some("npm start"),
        ),
        (&[("Cargo.toml", "[package]")], Some("cargo test --quiet")),
        (&[("go.mod", "module x")], Some("go test ./...")),
        (&[("pom.xml", "<project/>")], Some("mvn -q test")),
        (&[("tool.py", "")], Some("python3 tool.py")),
        (
            &[("tests/test_a.py", "")],
            Some("python3 -m pytest -q -x -p no:cacheprovider -o addopts= tests"),
        ),
        (&[("README.md", "")], None),
    ];
    for (files, want) in cases {
        let want = want.map(|w| w.replace("python3", morph_projects::env::python_command()));
        let d = dir_with(files);
        let (cmd, cwd) = detect_command(d.path());
        assert_eq!(cmd, want, "{files:?}");
        assert_eq!(cwd.is_some(), want.is_some());
    }
}

#[test]
fn registry_round_trip() {
    let d = tempfile::tempdir().unwrap();
    let reg = Registry::new(d.path());
    let mut a = Project::new("alpha", "/tmp/a");
    a.created_at = "2026-01-01T00:00:00+00:00".into();
    let mut b = Project::new("beta", "/tmp/b");
    b.created_at = "2026-02-01T00:00:00+00:00".into();
    reg.save(&a).unwrap();
    reg.save(&b).unwrap();
    assert_eq!(
        reg.list().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        ["beta", "alpha"]
    );
    assert_eq!(reg.load(&a.id).unwrap(), a);
    assert_eq!(reg.load("beta").unwrap().id, b.id);
    assert!(reg.load("../etc/passwd").is_none());
    assert!(reg.delete("alpha"));
    assert!(!reg.delete("alpha"));
    assert_eq!(b.info().suggested_command, None);
}

#[test]
fn connect_a_local_directory() {
    let d = dir_with(&[
        ("main.py", "print(1)"),
        ("src/x.py", ""),
        ("node_modules/skip.js", ""),
    ]);
    let reg_dir = tempfile::tempdir().unwrap();
    let reg = Registry::new(reg_dir.path());
    let mut log = |_: &str| {};
    let p = connect(
        &d.path().display().to_string(),
        ConnectOptions {
            name: Some("demo"),
            ..Default::default()
        },
        &reg,
        &mut log,
    )
    .unwrap();
    assert_eq!(p.name, "demo");
    assert_eq!(p.source, "local");
    assert_eq!(
        p.command,
        Some(format!("{} main.py", morph_projects::env::python_command()))
    );
    assert_eq!(p.entrypoints, ["main.py"]);
    assert_eq!(p.file_count, 2, "node_modules is skipped");
    assert_eq!(reg.load("demo").unwrap(), p);
    assert!(connect("/definitely/not/here", ConnectOptions::default(), &reg, &mut log).is_err());
}

#[test]
fn github_names_and_secrets() {
    for ok in [
        "owner/repo",
        "https://github.com/owner/repo",
        "https://github.com/owner/repo.git",
        "git@github.com:owner/repo.git",
        "github.com/owner/repo/",
    ] {
        assert_eq!(
            normalize_repo(ok).unwrap(),
            ("owner".into(), "repo".into()),
            "{ok}"
        );
    }
    for bad in ["", "-x", "owner", "a/b/c", "own er/repo"] {
        assert!(normalize_repo(bad).is_err(), "{bad}");
    }
    assert!(looks_like_repo("owner/repo"));
    assert!(!looks_like_repo("./local"));
    assert!(!looks_like_repo("/abs/path"));
    let env = git_auth_env(Some("ghp_secret"));
    let header = &env.iter().find(|(k, _)| k == "GIT_CONFIG_VALUE_0").unwrap().1;
    assert!(header.starts_with("AUTHORIZATION: basic "));
    assert_eq!(
        redact(&format!("fatal ghp_secret {header}"), Some("ghp_secret")),
        "fatal *** AUTHORIZATION: basic ***"
    );
}

#[cfg(unix)]
#[test]
fn commands_point_at_the_environment() {
    use morph_projects::env::command_in_env;
    let venv = tempfile::tempdir().unwrap();
    fs::create_dir_all(venv.path().join("bin")).unwrap();
    fs::write(venv.path().join("bin/python"), "").unwrap();
    fs::write(venv.path().join("bin/sample"), "").unwrap();
    let py = venv.path().join("bin/python").display().to_string();
    assert_eq!(
        command_in_env("python3 main.py", Some(venv.path())),
        format!("\"{py}\" main.py")
    );
    assert_eq!(
        command_in_env("pytest -q", Some(venv.path())),
        format!("\"{py}\" -m pytest -q")
    );
    assert!(command_in_env("sample --help", Some(venv.path())).ends_with("bin/sample\" --help"));
    assert_eq!(command_in_env("npm test", Some(venv.path())), "npm test");
    // The Windows launcher and its version switch are replaced as one.
    assert_eq!(
        command_in_env("py -3 main.py", Some(venv.path())),
        format!("\"{py}\" main.py")
    );
    assert_eq!(command_in_env("py -3.12", Some(venv.path())), format!("\"{py}\""));
    assert_eq!(command_in_env("python3 x.py", None), "python3 x.py");
}

/// Talks to api.github.com; run with `cargo test -- --ignored`.
#[test]
#[ignore]
fn live_github_call_through_curl() {
    let v =
        morph_projects::github::http_json("GET", "https://api.github.com/rate_limit", None, None).unwrap();
    assert!(v.get("resources").is_some(), "{v}");
    let err = morph_projects::github::http_json(
        "GET",
        "https://api.github.com/repos/morph-proj/definitely-not-a-repo-xyz",
        None,
        None,
    )
    .unwrap_err();
    assert_eq!(err.0, 404, "{err:?}");
}

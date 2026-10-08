//! GitHub: repository names, token resolution, clone, and the device flow.
//!
//! A token is never put in a URL or on a command line. git gets it through
//! its env-only config (`GIT_CONFIG_COUNT`/`KEY`/`VALUE`), for one process.

use base64::Engine;
use regex::Regex;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const TOKEN_ENV_VARS: [&str; 3] = ["MORPH_GITHUB_TOKEN", "GITHUB_TOKEN", "GH_TOKEN"];

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct GitHubError(pub String);

/// A message for a user, plus the HTTP status the API should answer with.
impl GitHubError {
    pub fn status(&self) -> u16 {
        let m = self.0.to_lowercase();
        if m.contains("authentication") {
            401
        } else if m.contains("timed out") {
            408
        } else if m.contains("not found") {
            404
        } else {
            400
        }
    }
}

fn gh_cli_token() -> Option<String> {
    let out = Command::new("gh").args(["auth", "token"]).output().ok()?;
    let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!t.is_empty() && out.status.success()).then_some(t)
}

/// The best available token, or `None` if the user must sign in.
pub fn resolve_token(explicit: Option<&str>) -> Option<String> {
    if let Some(t) = explicit.map(str::trim).filter(|t| !t.is_empty()) {
        return Some(t.to_string());
    }
    for var in TOKEN_ENV_VARS {
        if let Some(v) = std::env::var(var)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
        {
            return Some(v);
        }
    }
    gh_cli_token()
}

/// Where [`resolve_token`] would find a token, for status display.
pub fn token_source(explicit: Option<&str>) -> String {
    if explicit.is_some_and(|t| !t.trim().is_empty()) {
        return "argument".into();
    }
    for var in TOKEN_ENV_VARS {
        if std::env::var(var).is_ok_and(|v| !v.trim().is_empty()) {
            return var.into();
        }
    }
    if gh_cli_token().is_some() {
        return "gh cli".into();
    }
    "none".into()
}

/// `(owner, repo)` from `owner/repo`, a URL, or an SSH remote.
pub fn normalize_repo(repo: &str) -> Result<(String, String), GitHubError> {
    static SSH: OnceLock<Regex> = OnceLock::new();
    static NAME: OnceLock<Regex> = OnceLock::new();
    let ssh =
        SSH.get_or_init(|| Regex::new(r"^git@github\.com:([\w.-]+)/([\w.-]+?)(?:\.git)?$").expect("valid"));
    let name_re = NAME.get_or_init(|| Regex::new(r"^[\w.-]+$").expect("valid"));
    let cleaned = repo.trim();
    if cleaned.is_empty() || cleaned.starts_with('-') {
        return Err(GitHubError(format!("Invalid repository: '{repo}'")));
    }
    let (owner, name) = if let Some(c) = ssh.captures(cleaned) {
        (c[1].to_string(), c[2].to_string())
    } else {
        let body = cleaned
            .trim_start_matches("https://")
            .trim_start_matches("http://");
        let body = body.strip_prefix("github.com/").unwrap_or(body);
        let body = body.strip_suffix(".git").unwrap_or(body).trim_matches('/');
        let parts: Vec<&str> = body.split('/').collect();
        if parts.len() != 2 || parts.iter().any(|p| p.is_empty()) {
            return Err(GitHubError(format!(
                "Invalid GitHub repository '{repo}'. Use 'owner/repo' or 'https://github.com/owner/repo'."
            )));
        }
        (parts[0].to_string(), parts[1].to_string())
    };
    if !name_re.is_match(&owner) || !name_re.is_match(&name) {
        return Err(GitHubError(format!("Invalid repository name: {owner}/{name}")));
    }
    Ok((owner, name))
}

/// The clone URL, with no credentials in it.
pub fn clone_url(owner: &str, name: &str) -> String {
    format!("https://github.com/{owner}/{name}.git")
}

/// Environment that authenticates git to github.com for one process, and
/// never prompts.
pub fn git_auth_env(token: Option<&str>) -> Vec<(String, String)> {
    let mut env = vec![("GIT_TERMINAL_PROMPT".to_string(), "0".to_string())];
    if let Some(t) = token.map(str::trim).filter(|t| !t.is_empty()) {
        let b64 = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{t}"));
        env.push(("GIT_CONFIG_COUNT".into(), "1".into()));
        env.push((
            "GIT_CONFIG_KEY_0".into(),
            "http.https://github.com/.extraheader".into(),
        ));
        env.push(("GIT_CONFIG_VALUE_0".into(), format!("AUTHORIZATION: basic {b64}")));
    }
    env
}

/// Remove the token (raw and encoded) from text shown to a user.
pub fn redact(text: &str, token: Option<&str>) -> String {
    let mut out = text.to_string();
    if let Some(t) = token.map(str::trim).filter(|t| !t.is_empty()) {
        out = out.replace(t, "***");
        let b64 = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{t}"));
        out = out.replace(&b64, "***");
    }
    static AUTH: OnceLock<Regex> = OnceLock::new();
    AUTH.get_or_init(|| Regex::new(r"AUTHORIZATION:\s*basic\s+\S+").expect("valid"))
        .replace_all(&out, "AUTHORIZATION: basic ***")
        .into_owned()
}

fn friendly_clone_error(stderr: &str, branch: Option<&str>) -> String {
    let low = stderr.to_lowercase();
    if [
        "Authentication failed",
        "could not read Username",
        "Invalid username or password",
    ]
    .iter()
    .any(|s| stderr.contains(s))
    {
        return "GitHub authentication failed. The repo may be private -- run `gh auth login`, or set MORPH_GITHUB_TOKEN.".into();
    }
    if let Some(b) = branch.filter(|_| low.contains("not found") && low.contains("branch")) {
        return format!("Branch '{b}' not found in the repository.");
    }
    if low.contains("repository not found") || low.contains("not found") {
        return "Repository not found (or private and not authorized).".into();
    }
    format!("git clone failed: {}", stderr.trim())
}

/// Shallow-clone `repo` into `dest/<name>`; returns the path and short SHA.
pub fn clone(
    repo: &str,
    dest: &Path,
    token: Option<&str>,
    branch: Option<&str>,
) -> Result<(PathBuf, String), GitHubError> {
    let (owner, name) = normalize_repo(repo)?;
    let token = resolve_token(token);
    let target = dest.join(&name);
    let mut cmd = Command::new("git");
    cmd.args(["clone", "--depth", "1"]);
    if let Some(b) = branch.map(str::trim).filter(|b| !b.is_empty()) {
        cmd.args(["--branch", b]);
    }
    cmd.arg(clone_url(&owner, &name)).arg(&target);
    for (k, v) in git_auth_env(token.as_deref()) {
        cmd.env(k, v);
    }
    let out = cmd.output().map_err(|e| {
        GitHubError(format!(
            "Could not run git clone: {}",
            redact(&e.to_string(), token.as_deref())
        ))
    })?;
    if !out.status.success() {
        let raw = if out.stderr.is_empty() {
            &out.stdout
        } else {
            &out.stderr
        };
        let err = redact(&String::from_utf8_lossy(raw), token.as_deref());
        return Err(GitHubError(friendly_clone_error(&err, branch)));
    }
    let head = Command::new("git")
        .arg("-C")
        .arg(&target)
        .args(["rev-parse", "--short", "HEAD"])
        .output();
    let sha = head
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    Ok((target, sha.unwrap_or_else(|| "unknown".into())))
}

/// An HTTP call to GitHub through the system `curl` (shipped with macOS,
/// Windows 10+ and every mainstream Linux), which keeps a TLS stack out of
/// Morph. The token travels in a header read from stdin, never in argv.
/// Errors carry the status the API should answer with.
pub fn http_json(
    method: &str,
    url: &str,
    form: Option<&[(&str, &str)]>,
    token: Option<&str>,
) -> Result<Value, (u16, String)> {
    if std::env::var("MORPH_NO_NETWORK").is_ok_and(|v| !v.is_empty() && v != "0") {
        return Err((503, "Network access disabled (MORPH_NO_NETWORK)".into()));
    }
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "--max-time",
        "20",
        "-X",
        method,
        "-H",
        "Accept: application/json",
        "-H",
        "User-Agent: morph",
        "-H",
        "@-",
    ]);
    for (k, v) in form.unwrap_or_default() {
        cmd.arg("--data-urlencode").arg(format!("{k}={v}"));
    }
    cmd.args(["-w", "\n%{http_code}", url]);
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| (502, format!("Failed to connect to GitHub: curl: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        let header = token
            .map(|t| format!("Authorization: Bearer {t}\n"))
            .unwrap_or_default();
        let _ = stdin.write_all(header.as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|e| (502, format!("Failed to connect to GitHub: {e}")))?;
    if !out.status.success() {
        let err = redact(&String::from_utf8_lossy(&out.stderr), token);
        return Err((502, format!("Failed to connect to GitHub: {}", err.trim())));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.trim_end().rsplit_once('\n').unwrap_or(("", text.trim()));
    let code: u16 = code.trim().parse().unwrap_or(502);
    let json: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if (200..300).contains(&code) {
        Ok(json)
    } else {
        let msg = json
            .get("message")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| body.to_string());
        Err((code, format!("GitHub request failed ({code}): {msg}")))
    }
}

# Connecting a project

Point Morph at a GitHub repository or a local directory once. Then run experiments against it from the CLI or the dashboard.

## Auth

The common case needs no setup. Morph resolves a GitHub token in this order:

1. an explicit `--token`, or the token field of an API request
2. `MORPH_GITHUB_TOKEN`, then `GITHUB_TOKEN`, then `GH_TOKEN`
3. `gh auth token`: whatever `gh auth login` already gave you

Only if all three miss does the dashboard fall back to the OAuth **device flow**: "Connect through GitHub", then "Sign in with a device code". A GitHub page opens, you type the short code it shows, and Morph picks the token up in memory. It is never written to disk or to localStorage.

GitHub requires a registered OAuth App for that flow, so set it up once per team:

1. Go to github.com/settings/developers, "OAuth Apps", "New OAuth App". Any name and homepage URL work. Tick **Enable Device Flow**. No client secret is needed.
2. Put the app's public client id under `github.client_id` in `morph.yaml`, or export `GITHUB_CLIENT_ID`. It is not a secret and can be committed.
3. Run `morph serve`, open the dashboard, Projects, "Connect through GitHub".

Without a client id the dialog explains exactly this instead of failing silently.

A token is never put in a URL or on a command line. `git` receives it through its env-only config (`GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_n`, `GIT_CONFIG_VALUE_n`) for one process. GitHub API calls go through the system `curl`.

## CLI

```bash
morph connect owner/repo                  # or a GitHub URL, or a local path
morph connect owner/repo --branch dev     # clone a branch
morph connect ./my/app --name app         # a local directory, with a registry name
morph connect owner/repo --no-install     # register only, skip the environment step

morph projects                            # list
morph projects --rm <id|name>             # remove
morph reinstall <id|name>                 # rebuild the project's environment

morph run        --project <id>
morph experiment --project <id>
morph threshold  --project <id> --parameter network.latency_ms --low 0 --high 400
```

`--project` fills in the command and working directory from the registry. An explicit `--command` still wins.

`--profile` is optional on `experiment` and `threshold`. Without it, `experiment` uses the captured host plus a 120 ms and 18 % network, the flagship operating point. `morph experiment` runs in sequential mode by default (`--mode batch` for the fixed-N design). `morph threshold` uses probabilistic bisection by default (`--method bisect` for plain halving). `morph minimize` finds the minimal failing condition set. See [how-it-works.md](./how-it-works.md).

## How the command is detected

`morph connect` looks at the project and picks the first command that fits (`crates/morph-projects/src/setup.rs`):

| Found in the project | Command |
|---|---|
| a script declared in `pyproject.toml` | `<script> --help` |
| `__main__.py` | `<python> __main__.py` |
| `main.py`, `app.py`, `run.py`, `server.py` or `cli.py` | `<python> <file>` |
| `manage.py` | `<python> manage.py check` |
| `package.json` with a `start` script | `npm start` |
| `package.json` with a `test` script | `npm test` |
| `Cargo.toml` | `cargo test --quiet` |
| `go.mod` | `go test ./...` |
| `pom.xml` | `mvn -q test` |
| `build.gradle` or `build.gradle.kts` | `./gradlew test`, or `gradle test` without a wrapper |
| exactly one top-level `.py` file | `<python> <file>` |
| `pytest.ini`, `tests/` or `test/` | `pytest -q -x`, run through `<python>` |

`<python>` is the interpreter actually present: `py -3`, `python` or `python3` on Windows, `python3` or `python` elsewhere. When nothing is recognised, Morph asks for the command.

You can change the command later from the dashboard, or pass `--command` on any run.

## The environment step

Unless you pass `--no-install`, connecting a project prepares it to run (`crates/morph-projects/src/env.rs`):

- **Python project.** A virtualenv under `~/.morph/venvs/<name>`, created with `uv` when it is installed and with the standard `venv` module otherwise. Dependencies come from `requirements.txt` or `pyproject.toml`. The run command is rewritten to use that virtualenv.
- **Node project.** `npm ci` in the project directory.

The step is best effort. A stage that keeps failing is recorded and the rest continue, because a partly installed project can still be useful. A failure that looks like a network hiccup is retried.

`morph reinstall <project>` repeats the step for a project that is already connected, after a dependency change or a broken environment. The API equivalent is `POST /projects/{id}/install`.

## Dashboard

The Projects screen has three ways in: GitHub (device flow, a personal access token, or the `gh` CLI's token), a local directory, and a folder upload. Uploads are limited to 50 MB. **Install dependencies after cloning** runs the environment step before you reach the Run screen.

Pick a project and open Run, Experiment or Threshold: the command is filled in, and every trial runs from the project's directory.

## Workspace

The Workspace screen (the dashboard's first screen) is a project's working view. The left pane is a tree of what the project holds, grouped by kind. Items open as tabs in the centre, the right pane shows details of whatever is selected, and running analyses sit along the bottom.

**Add file** (or dropping a file anywhere on the screen) imports a JSON file. Morph recognises what it is and shows that before anything is saved:

| File | Recognised by |
|---|---|
| environment profile | the `os`, `cpu`, `memory` and `locale` sections |
| regression bundle | `regression_id` and `environment` |
| experiment result | `classification` or `comparisons` |
| threshold result | `parameter` and `search_points` |

Anything else is refused with a reason. Nothing is executed or inspected beyond parsing the JSON.

**Analyze** runs, under a chosen profile and with the project's command:

1. a probe run, so a command that cannot start never spends trials;
2. sequential isolation;
3. the minimal failing set over the conditions that differ from this host;
4. a threshold search on up to two numeric conditions of that set, from the host value (or no shaping, for the network) to the profile's value.

Minimize and threshold are skipped, with the reason shown, when isolation finds no environmental cause or the full profile does not fail. Each step's result is saved the moment it finishes, so stopping an analysis keeps what it already learned. Progress streams on `/ws/analysis/{id}`.

Runs, experiments and threshold searches started from the other screens are filed too when the request carries a `project_id`.

The API: `GET /projects/{id}/items`, `GET` and `DELETE /projects/{id}/items/{item}`, `POST /projects/{id}/import` (`dry_run: true` to recognise only), `POST /projects/{id}/analyze`, `DELETE /analysis/{id}` to stop.

## Where things live

```
~/.morph/projects/<id>.json        registry entries (survive restarts)
~/.morph/checkouts/<owner>-<repo>/ cloned repositories
~/.morph/venvs/<name>/             per-project virtualenvs
~/.morph/workspaces/<id>/items/    a project's saved profiles and results, one JSON file each
```

`MORPH_HOME` moves `~/.morph` somewhere else. Tests use it to stay out of your real registry.

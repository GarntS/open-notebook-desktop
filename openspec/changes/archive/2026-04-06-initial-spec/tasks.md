# Tasks: Open Notebook Desktop

## 1. Project Scaffolding

- [x] 1.1 Initialize Cargo project with `cargo init` and configure `Cargo.toml` with all dependencies (tao, wry, tokio, reqwest, tar, flate2, zip, serde, serde_json, dirs, rand, libc, open)
- [x] 1.2 Create module file structure: `main.rs`, `bootstrap.rs`, `process.rs`, `ports.rs`, `config.rs`, and `splash.html`
- [x] 1.3 Add `#![windows_subsystem = "windows"]` attribute and set up conditional compilation flags for platform-specific code

## 2. Port Allocation (`ports.rs`)

- [x] 2.1 Implement `allocate_port()` function: bind-test random ports in range 49152–65000 with up to 100 retry attempts
- [x] 2.2 Implement `allocate_ports()` function that returns three unique ports (db, api, frontend)

## 3. Configuration Management (`config.rs`)

- [x] 3.1 Implement `.env` file parser: classify lines as Blank, Comment, KeyValue, or Other; handle quoted and unquoted values
- [x] 3.2 Implement `update_env_file()`: selective key update preserving comments, blank lines, and user-edited values; append missing keys
- [x] 3.3 Implement line ending detection and preservation (`\r\n` vs `\n`)
- [x] 3.4 Implement first-run `.env` initialization: copy `.env.example` from source, generate 32-char hex encryption key, set default SurrealDB credentials
- [x] 3.5 Implement every-launch `.env` update: update only `SURREAL_URL` with current session's db_port
- [x] 3.6 Implement encryption key validation: refuse to start if `OPEN_NOTEBOOK_ENCRYPTION_KEY` is missing, empty, or placeholder value

## 4. Bootstrap — Download & Extraction Helpers (`bootstrap.rs` part 1)

- [x] 4.1 Implement atomic download protocol: download to `.tmp` file, extract to `.extracting/` dir, rename to final path on success
- [x] 4.2 Implement streaming download with progress reporting (byte-counting wrapper, Content-Length via HEAD request)
- [x] 4.3 Implement `.tar.gz` extraction using `tar` + `flate2` crates with top-level directory stripping
- [x] 4.4 Implement `.zip` extraction using `zip` crate for Windows assets
- [x] 4.5 Implement bootstrap detection: check `{app_data}/runtimes/.version` file against expected version schema

## 5. Bootstrap — Runtime Downloads (`bootstrap.rs` part 2)

- [x] 5.1 Implement Python download: fetch latest cpython-3.12.x from python-build-standalone GitHub releases API, select platform-appropriate asset, extract to `{app_data}/runtimes/python/`
- [x] 5.2 Implement open-notebook source download: fetch v1.8.1 tarball from GitHub, extract with prefix stripping to `{app_data}/source/open-notebook/`, verify `pyproject.toml` and `run_api.py` exist
- [x] 5.3 Implement data directory symlink: create `{source_dir}/data` → `{app_data}/data/notebook_data/` (Unix symlink, Windows directory junction fallback)
- [x] 5.4 Implement Python dependency installation: `pip install uv`, then `uv sync`, then `uv pip install python-magic-bin` with controlled environment
- [x] 5.5 Implement Node.js download: resolve latest v22.x.x from nodejs.org, select platform asset, extract to `{app_data}/runtimes/node/` with prefix stripping
- [x] 5.6 Implement Node.js dependency installation: run `npm ci --prefix {source_dir}/frontend` with controlled environment
- [x] 5.7 Implement Next.js frontend build (conditional): skip if `server.js` exists, otherwise run `node ./node_modules/.bin/next build` in frontend directory
- [x] 5.8 Implement SurrealDB download: fetch latest v2.x.x from GitHub releases API, extract binary to `{app_data}/runtimes/surreal/`, set executable permissions on Unix
- [x] 5.9 Write `.version` file on bootstrap completion with exact resolved versions

## 6. Bootstrap — Resumability & Error Handling (`bootstrap.rs` part 3)

- [x] 6.1 Implement resumable bootstrap: check existence of each output before running its step (Python dir, .venv, Node dir, node_modules, server.js, SurrealDB binary, source pyproject.toml)
- [x] 6.2 Implement bootstrap error handling: capture subprocess stdout/stderr (last 50 lines), report via splash page `showError()`, support retry from failed step

## 7. Process Lifecycle — Startup (`process.rs` part 1)

- [x] 7.1 Implement environment construction: build controlled env with PATH (venv, node, surreal), HOME, TMPDIR/TEMP/TMP, .env values, and launcher-controlled overrides
- [x] 7.2 Implement log file management: create `{app_data}/logs/` directory, open files in append mode, write session separator, implement 10MB truncation to last 1MB on startup
- [x] 7.3 Implement Gate 1 — SurrealDB: spawn `surreal start` with correct args and env, health-check via TCP probe (500ms interval, 30s timeout)
- [x] 7.4 Implement Gate 2 — FastAPI + Worker: spawn both concurrently after Gate 1, health-check FastAPI via `GET /health` (1s interval, 30s timeout), verify worker liveness via `try_wait()`
- [x] 7.5 Implement Gate 3 — Next.js frontend: spawn `node start-server.js` with correct env, health-check via `GET /` (1s interval, 30s timeout)

## 8. Process Lifecycle — Shutdown & Monitoring (`process.rs` part 2)

- [x] 8.1 Implement shutdown sequence: signal processes in reverse order (Next.js → worker → FastAPI → SurrealDB) with per-process timeouts (5s each, 10s for SurrealDB), force-kill on timeout
- [x] 8.2 Implement platform-specific process group setup: `setsid()` on macOS, `setsid()` + `PR_SET_PDEATHSIG` on Linux, Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` on Windows
- [x] 8.3 Implement post-startup process monitoring: poll `try_wait()` on all children every 2s, on unexpected exit kill all remaining, navigate webview back to splash with error

## 9. Splash Page (`splash.html`)

- [x] 9.1 Create self-contained HTML/CSS/JS splash page: app name, loading indicator, step list with status icons (pending/active/complete/error), download progress bars
- [x] 9.2 Implement JS API functions: `updateStatus(message)`, `updateProgress(stepId, bytesDownloaded, bytesTotal)`, `stepComplete(stepId)`, `showError(serviceId, message, logTail)`
- [x] 9.3 Implement Retry/Quit buttons that post IPC messages: `{"action": "retry"}` and `{"action": "quit"}`

## 10. Window & Webview (`main.rs`)

- [x] 10.1 Implement tao window creation: 1280x800 default, 800x600 minimum, centered, titled "Open Notebook", platform-default decorations
- [x] 10.2 Implement wry webview: load embedded splash HTML via `with_html()`, disable context menu, set up IPC handler for retry/quit messages
- [x] 10.3 Implement navigation handler: allow `127.0.0.1` URLs, open all other URLs in system browser via `open` crate
- [x] 10.4 Implement single-instance enforcement: PID lock file at `{app_data}/open-notebook-desktop.lock`, check if existing PID is alive, show native message box if duplicate
- [x] 10.5 Implement WebView2 detection on Windows: show native message box with install instructions if missing
- [x] 10.6 Implement WebKitGTK missing detection on Linux: print human-readable error to stderr with per-distro install instructions

## 11. Main Application Flow (`main.rs`)

- [x] 11.1 Wire up the full startup sequence: single-instance check → create window → load splash → bootstrap (if needed) → allocate ports → update .env → validate encryption key → Gate 1 → Gate 2 → Gate 3 → load frontend URL
- [x] 11.2 Implement async orchestration: run bootstrap/startup on a tokio runtime, communicate progress to the tao event loop via proxy events, update splash page via `evaluate_script()`
- [x] 11.3 Implement retry flow: on IPC retry message, kill started processes, re-allocate ports, restart from appropriate step
- [x] 11.4 Implement quit flow: on IPC quit or window close or SIGTERM/SIGINT, run shutdown sequence, remove lock file, exit
- [x] 11.5 Implement `--update {version}` CLI flag: parse args, run update sequence in headless mode (download, backup, replace source, re-sync deps, update .version), with rollback on failure

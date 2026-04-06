# Spec: Process Lifecycle — Startup, Health Checks, and Shutdown

---

## Overview

The launcher manages four child processes. They are started in strict dependency order,
each gated by a health check. They are shut down in reverse order on app close.

All processes are spawned via `std::process::Command`. No intermediate shell is used.
Stdout and stderr from each process are piped to log files in `{app_data}/logs/`.

---

## Environment construction

Child processes are spawned with a **constructed** environment, not the inherited
user environment. This prevents pollution from user shell configuration.

**Base environment (all processes):**

```
PATH     = {venv_bin_dir}:{node_bin_dir}:{surreal_dir}:{user_original_PATH}
HOME     = {user_home}            # required by Python, Node, git internals
TMPDIR   = {platform_temp}        # macOS/Linux
TEMP     = {platform_temp}        # Windows
TMP      = {platform_temp}        # Windows
```

Where:
- `{venv_bin_dir}` = `{source_dir}/.venv/bin` (Unix) or `{source_dir}/.venv/Scripts` (Windows)
- `{node_bin_dir}` = `{app_data}/runtimes/node/bin` (Unix) or `{app_data}/runtimes/node` (Windows)
- `{surreal_dir}`  = `{app_data}/runtimes/surreal`

**Additional per-process variables are defined in each gate below.**

All user-defined variables from `{app_data}/config/.env` are loaded and added to the
environment. Launcher-set variables (ports, credentials, host) take precedence over
`.env` values if there is a conflict — the launcher sets these last.

---

## Gate 1: SurrealDB

### Command

```
{surreal_bin} start
  --log info
  --user root
  --pass root
  --bind 127.0.0.1:{db_port}
  rocksdb:{app_data}/data/surreal_data/mydatabase.db
```

Where:
- Unix: `{surreal_bin}` = `{app_data}/runtimes/surreal/surreal`
- Windows: `{surreal_bin}` = `{app_data}/runtimes/surreal/surreal.exe`

### Environment additions

```
SURREAL_PATH = {app_data}/data/surreal_data/
```

### Working directory

`{app_data}`

### Stdout/stderr

Piped to `{app_data}/logs/surrealdb.log` (append mode, created if absent).

### Health check

Poll TCP connectivity: attempt `std::net::TcpStream::connect("127.0.0.1:{db_port}")`
in a loop.

```
interval:  500ms
timeout:   30 seconds
on pass:   proceed to Gate 2
on timeout: show error splash with last 50 lines of surrealdb.log
```

### Splash status

```javascript
updateStatus("Starting database...");
```

---

## Gate 2: FastAPI server + surreal-commands worker

Gates 2a (FastAPI) and 2b (worker) start concurrently after Gate 1 passes.
The health check for Gate 2 only probes FastAPI's `/health` endpoint. The worker
has no HTTP health endpoint; it is considered ready once FastAPI is healthy (since
they share all dependencies).

### 2a: FastAPI server

**Command:**

```
{python_bin} {source_dir}/run_api.py
```

Where `run_api.py` reads `API_HOST` and `API_PORT` from the environment and starts
uvicorn programmatically.

**Environment additions:**

```
API_HOST    = 127.0.0.1
API_PORT    = {api_port}
API_RELOAD  = false         # REQUIRED: prevents watchfiles subprocesses
SURREAL_URL = ws://127.0.0.1:{db_port}/rpc
SURREAL_USER       = root
SURREAL_PASSWORD   = root
SURREAL_NAMESPACE  = open_notebook
SURREAL_DATABASE   = open_notebook
OPEN_NOTEBOOK_ENCRYPTION_KEY = {key_from_config}
```

Note: there is no `NOTEBOOK_DATA_PATH` env var. The upstream code uses a hardcoded
`DATA_FOLDER = "./data"` relative to the working directory. A symlink at
`{source_dir}/data` → `{app_data}/data/notebook_data/` (created during bootstrap)
ensures data is stored persistently outside the source tree.

**Working directory:** `{source_dir}`

**Stdout/stderr:** `{app_data}/logs/api.log`

### 2b: surreal-commands worker

**Command:**

```
{uv_bin} run surreal-commands-worker --import-modules commands
```

Where:
- Unix: `{uv_bin}` = `{app_data}/runtimes/python/bin/uv`
- Windows: `{uv_bin}` = `{app_data}/runtimes/python/Scripts/uv.exe`

The `--import-modules commands` flag refers to the `commands/` subdirectory within
the open-notebook source tree. The working directory must be `{source_dir}` for this
relative import to resolve.

**Environment additions:** Same as FastAPI (all SURREAL_* vars, ENCRYPTION_KEY, etc.)

**Working directory:** `{source_dir}`

**Stdout/stderr:** `{app_data}/logs/worker.log`

### Health check for Gate 2

Two checks must both pass:

**Check 2a: FastAPI health endpoint**

```
GET http://127.0.0.1:{api_port}/health  →  expect HTTP 200
interval:  1 second
timeout:   30 seconds
on timeout: show error splash with last 50 lines of api.log
```

Use `reqwest` (not a shell command) for this HTTP check.

**Check 2b: Worker liveness**

After the HTTP check passes, call `Child::try_wait()` on the worker process:
- If `Ok(None)`: worker is still running — proceed to Gate 3.
- If `Ok(Some(status))`: worker has already exited — treat as Gate 2 failure.
  Show error splash with last 50 lines of worker.log.
- If `Err(e)`: treat as Gate 2 failure.

This catches early worker crashes (e.g., import errors, missing modules) without
needing a dedicated health endpoint on the worker.

### Splash status

```javascript
updateStatus("Starting API server and background worker...");
```

---

## Gate 3: Next.js frontend

### Command

```
{node_bin} start-server.js
```

Where:
- Unix: `{node_bin}` = `{app_data}/runtimes/node/bin/node`
- Windows: `{node_bin}` = `{app_data}/runtimes/node/node.exe`

### Working directory

`{source_dir}/frontend/`

The upstream `start-server.js` sets `PORT` from the environment and requires
`.next/standalone/server.js`. Running from the `frontend/` directory (rather than
from inside `.next/standalone/`) keeps `.next/static/` and `public/` in their
correct relative positions for Next.js to serve them.

### Environment additions

```
NODE_ENV          = production
PORT              = {frontend_port}
HOSTNAME          = 127.0.0.1
INTERNAL_API_URL  = http://127.0.0.1:{api_port}
```

`INTERNAL_API_URL` is consumed by `next.config.ts`'s rewrite rule, which proxies
all `/api/*` requests server-side to the FastAPI backend.

### Stdout/stderr

`{app_data}/logs/frontend.log`

### Health check

```
GET http://127.0.0.1:{frontend_port}/  →  expect HTTP 200
interval:  1 second
timeout:   30 seconds
on pass:   load frontend URL in webview
on timeout: show error splash with last 50 lines of frontend.log
```

### Splash status

```javascript
updateStatus("Starting frontend...");
```

---

## Gate 4: Load frontend in webview

After Gate 3 passes:

```rust
webview.load_url(&format!("http://127.0.0.1:{}", frontend_port));
```

The splash page is replaced by the live Open Notebook frontend. From this point,
the app is in normal operation.

---

## Splash page status messages

| Phase | `updateStatus()` message |
|-------|--------------------------|
| Checking bootstrap | "Checking dependencies..." |
| Downloading Python | "Downloading Python 3.12... ({pct}%)" |
| Installing Python deps | "Installing Python dependencies (this may take a minute)..." |
| Downloading Node | "Downloading Node.js 22... ({pct}%)" |
| Installing Node deps | "Installing frontend dependencies..." |
| Building frontend | "Building frontend (first run only, ~5 minutes)..." |
| Downloading SurrealDB | "Downloading SurrealDB... ({pct}%)" |
| Downloading source | "Downloading Open Notebook {version}..." |
| Bootstrap complete | "Starting services..." |
| Gate 1 | "Starting database..." |
| Gate 2 | "Starting API server and background worker..." |
| Gate 3 | "Starting frontend..." |
| Error | Error message + last log lines + Retry / Quit |

---

## Shutdown sequence

Triggered by any of:
- tao `WindowEvent::CloseRequested`
- OS signals (`SIGTERM`, `SIGINT` on Unix; `CTRL_C_EVENT` on Windows — handled via
  `ctrlc` crate or platform signal handler)
- "Quit" button on the splash page (IPC message `{"action": "quit"}`)

**Reverse startup order with timeouts:**

```
1. Signal Next.js:          SIGTERM (Unix) / TerminateProcess (Windows)
   Wait up to:              5 seconds
   If not exited:           Child::kill()

2. Signal worker:           SIGTERM / TerminateProcess
   Wait up to:              5 seconds
   If not exited:           Child::kill()

3. Signal FastAPI:          SIGTERM / TerminateProcess
   Wait up to:              5 seconds
   If not exited:           Child::kill()

4. Signal SurrealDB:        SIGTERM / TerminateProcess
   Wait up to:              10 seconds  (RocksDB needs time to flush WAL)
   If not exited:           Child::kill()

5. Remove lock file:        {app_data}/open-notebook-desktop.lock

6. Exit with code 0
```

Total maximum shutdown time: ~25 seconds before forced kill of all processes.

If a process was never successfully started (e.g., error before Gate 2), only started
processes are included in the shutdown sequence.

---

## Process group / Job Object setup

### Linux

Before spawning each child, use `CommandExt::pre_exec` to:

```rust
use libc::{setsid, prctl, PR_SET_PDEATHSIG, SIGTERM};

// Create new session (new process group, detached from launcher's group)
setsid();

// If parent dies, receive SIGTERM
prctl(PR_SET_PDEATHSIG, SIGTERM as u64, 0, 0, 0);
```

On shutdown: send signal to the **process group** (negative PID) to reach all
descendants:
```rust
libc::kill(-(child.id() as i32), libc::SIGTERM);
```

### macOS

Before spawning each child, use `CommandExt::pre_exec` to call `setsid()` only.
(`PR_SET_PDEATHSIG` is Linux-specific.)

On shutdown: signal the process group as above.

### Windows

At launcher startup (before spawning any child), create a single Job Object:

```rust
// CreateJobObject(null, null) → HANDLE
// SetInformationJobObject with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
```

After each `Command::spawn()` succeeds, assign the child to the Job Object:
```rust
// AssignProcessToJobObject(job_handle, child_process_handle)
```

When the launcher process exits for any reason (including crash, OOM kill, or
Task Manager termination), the OS closes the Job Object handle and automatically
terminates all assigned child processes.

Implementation uses the `windows` crate or raw `winapi` FFI.

---

## Log file behavior

- Log files are opened in **append mode**, created if they don't exist.
- **Truncation on startup:** On each launch, before opening log files for the new
  session, check each log file's size. If any exceeds **10 MB**, truncate it to the
  last **1 MB** (preserving the tail end of the file). This prevents unbounded growth
  for a desktop app that may run daily for months.
- On each launch, a separator line is written at the top of each log:
  ```
  ════════════════════════════════════════
  Launch: 2026-04-01T23:15:00Z
  ════════════════════════════════════════
  ```
- This allows distinguishing output from multiple launches in the same log file.

---

## Error state behavior

When a health check times out:

1. Read the last 50 lines from the relevant log file.
2. Call:
   ```javascript
   showError("{service_id}", "{timeout_message}", "{log_tail}");
   ```
3. Present "Retry" and "Quit" buttons.
4. **Retry:** kill any started processes, re-allocate ports, restart from Gate 1.
5. **Quit:** run shutdown sequence for any started processes, exit 1.

Service IDs: `surrealdb`, `api`, `worker`, `frontend`

---

## Post-startup process monitoring

After all gates pass and the frontend is loaded in the webview, the launcher enters
normal operation. During this phase, the launcher periodically polls all four child
processes via `Child::try_wait()` (e.g., every 2 seconds on the tao event loop timer).

If any child process exits unexpectedly:

1. Record which service crashed and its exit code.
2. Initiate the shutdown sequence for all remaining processes.
3. Navigate the webview back to the splash page (load the embedded HTML again).
4. Read the last 50 lines from the crashed service's log file.
5. Display the error on the splash page with Retry/Quit buttons.
6. **Retry:** re-allocate ports, restart all services from Gate 1.
7. **Quit:** exit 1.

No automatic restart in v1. All unexpected process exits are treated as fatal.

---

## Resolved decisions

- **Gate 2 worker check:** Yes — `try_wait()` on the worker after `/health` passes.
  Catches early crashes without a dedicated health endpoint.
- **Post-startup crash handling:** Fatal. Monitor all processes; show error splash on
  any unexpected exit. No automatic restart in v1.
- **`NOTEBOOK_DATA_PATH`:** This env var does not exist in the upstream code. The
  upstream hardcodes `DATA_FOLDER = "./data"`. A symlink at `{source_dir}/data`
  → `{app_data}/data/notebook_data/` handles data persistence.
- **Worker invocation:** Uses `{app_data}/runtimes/python/bin/uv` (the `uv` binary
  installed into the base python-build-standalone via `pip install uv`).

# Design: Open Notebook Desktop

---

## Architecture overview

The Rust binary is a purpose-built **process manager + window host**. There is no
framework layer, no plugin system, and no IPC protocol between the webview and the
Rust process (except two buttons on the splash page).

The binary's sole responsibilities are:

1. **Bootstrap** — download runtimes and source on first run
2. **Startup** — start four services in order, gate on health checks
3. **Window** — host a native webview pointed at `http://127.0.0.1:{frontend_port}`
4. **Shutdown** — tear down services cleanly in reverse order

```
┌────────────────────────────────────────────────────────────────────┐
│                     open-notebook-desktop                          │
│                   Rust binary (wry + tao)                          │
├────────────────────────────────────────────────────────────────────┤
│                                                                    │
│   tao event loop                                                   │
│   ┌─────────────────────────────────────────────────────────┐     │
│   │                                                         │     │
│   │   wry WebView                  Process Manager          │     │
│   │   ┌───────────────┐            ┌───────────────────┐   │     │
│   │   │               │◀─script──  │                   │   │     │
│   │   │  Phase 1:     │            │  1. SurrealDB     │   │     │
│   │   │  splash.html  │  ipc ────▶ │     tcp probe     │   │     │
│   │   │  (bootstrap + │  (retry/   │                   │   │     │
│   │   │   startup     │   quit     │  2a. FastAPI      │   │     │
│   │   │   progress)   │   only)    │  2b. worker       │   │     │
│   │   │               │            │     /health probe  │   │     │
│   │   │  Phase 2:     │            │                   │   │     │
│   │   │  http://      │            │  3. Next.js       │   │     │
│   │   │  127.0.0.1    │            │     / probe       │   │     │
│   │   │  :{port}      │            └───────────────────┘   │     │
│   │   └───────────────┘                                     │     │
│   └─────────────────────────────────────────────────────────┘     │
│                                                                    │
│   ┌──────────┐ ┌──────────┐ ┌──────────┐ ┌──────────┐           │
│   │bootstrap │ │process.rs│ │ ports.rs │ │config.rs │           │
│   │   .rs    │ │          │ │          │ │          │           │
│   └──────────┘ └──────────┘ └──────────┘ └──────────┘           │
└────────────────────────────────────────────────────────────────────┘
         │              │               │             │
         ▼              ▼               ▼             ▼
  {app_data}/    SurrealDB      FastAPI+worker    Next.js
  runtimes/      :db_port       :api_port         :frontend_port
  source/
  data/
  config/
  logs/
```

---

## Module layout

| File | Responsibility |
|------|---------------|
| `main.rs` | Entry point, argument parsing, single-instance check, tao event loop, window/webview creation, IPC handler for splash Retry/Quit |
| `bootstrap.rs` | First-run detection; download Python, Node, SurrealDB, open-notebook source; install Python deps; build Next.js frontend |
| `process.rs` | Spawn child processes with controlled env; health-check retry loops; shutdown sequence with timeouts; process group / Job Object setup |
| `ports.rs` | Ephemeral port allocation in range 49152–65000 |
| `config.rs` | `.env` file line-by-line parse, selective key update, write-back |
| `splash.html` | Embedded HTML/CSS/JS splash page (`include_str!`); renders progress bars and error states; posts IPC messages for Retry/Quit |

---

## Crate selections

| Crate | Version constraint | Purpose |
|-------|--------------------|---------|
| `tao` | latest | Window management, event loop, OS integration |
| `wry` | latest | Webview (WKWebView / WebView2 / WebKitGTK) |
| `tokio` | 1.x, features = ["full"] | Async runtime for concurrent downloads and health-check polling |
| `reqwest` | 0.12.x, features = ["rustls-tls", "stream"] | HTTP downloads and health-check GETs; no OpenSSL system dep |
| `tar` | 0.4.x | `.tar` archive reading |
| `flate2` | 1.x | gzip decompression (used with `tar`) |
| `zip` | 2.x | `.zip` extraction (Windows Python/Node builds) |
| `serde` | 1.x, features = ["derive"] | Derive macros for JSON structs |
| `serde_json` | 1.x | JSON parsing for version manifests and IPC messages |
| `dirs` | 5.x | Platform app data directory |
| `rand` | 0.8.x | Encryption key generation (32 hex chars) on first run |

**Explicitly excluded:**
- No `openssl` or `openssl-sys` (use `rustls` backend via reqwest)
- No C library dependencies beyond what `wry`/`tao` require for the platform webview
- No proc macros beyond `serde`'s derive
- No build-time code generation
- No custom `build.rs` beyond what `wry`/`tao` require

---

## Key design decisions

### D1: No IPC for application logic

The `wry` `ipc_handler` is wired only to the splash page for two actions:
- `{"action": "retry"}` — re-attempt the last failed bootstrap or startup step
- `{"action": "quit"}` — initiate shutdown

Once the Open Notebook frontend loads at Phase 2, the IPC handler remains registered
but is effectively a no-op (the frontend never posts to it).

### D2: Splash page as the sole communication channel

`webview.evaluate_script()` is the only mechanism for updating splash page status.
The Rust side calls JS functions like `updateStatus(message)` and
`updateProgress(step, bytes, total)` to modify the DOM. This keeps the Rust/JS
boundary minimal, temporary, and one-directional.

### D3: Sequential startup with hard gates

Services start in strict dependency order. Each gate must pass before the next service
starts. There is no optimistic parallelism in the startup sequence (except that FastAPI
and the worker both start concurrently after Gate 1). Gate 2 requires FastAPI's
`/health` to return 200 AND the worker process to still be alive (via `try_wait()`).

Hard timeout: 30 seconds per gate.

### D4: Dynamic port allocation, no hardcoding

All three service ports are allocated at runtime from the ephemeral range 49152–65000.
Port numbers are communicated to each service via environment variables and CLI flags.
No port number is hardcoded anywhere in the launcher.

### D5: `API_RELOAD=false` forced

The launcher always passes `API_RELOAD=false` to the FastAPI process. Hot-reload mode
spawns file-watching subprocesses (`watchfiles`) that complicate process group
management and are unnecessary in the desktop context.

### D6: `python-magic-bin` where wheels are available

`python-magic` requires the `libmagic` native library, which is not bundled in
python-build-standalone. `python-magic-bin` bundles a pre-compiled `libmagic` as a
wheel — no system dependency — but only publishes wheels for a subset of platforms.

The launcher installs `python-magic-bin` only where wheels exist:

| Platform | Package installed |
|----------|-------------------|
| Windows (any arch) | `python-magic-bin` |
| macOS x86_64 | `python-magic-bin` |
| macOS aarch64 | *(none — system libmagic at `/usr/lib/libmagic.dylib`)* |
| Linux (any arch) | *(none — system libmagic via `libmagic1` or equivalent)* |

On macOS aarch64 and Linux, `python-magic` (already a transitive dependency of the
upstream project) finds the system-provided `libmagic` at runtime. This is the only
runtime where the launcher relies on a host system library beyond what `wry`/`tao`
require.

Note: NixOS users may need `nix-ld` or a compatible FHS layer for pre-compiled wheels
to function, which is a standard requirement for any pre-compiled Python wheel on NixOS.

### D7: Frontend runs via `start-server.js`, build on first run

The upstream provides `frontend/start-server.js` which sets `PORT` and requires
`.next/standalone/server.js`. The launcher runs the frontend as:

```
{node_bin} start-server.js
```

Working directory: `{source_dir}/frontend/`

After the frontend build (or on every bootstrap when a pre-built standalone exists),
the launcher creates directory symlinks (Unix) or junctions (Windows) so the
standalone server can find its assets:

- `.next/standalone/.next/static` → `.next/static`
- `.next/standalone/public` → `frontend/public`

If a target already exists (as a real directory from a previous run or as an
existing symlink), it is replaced. This avoids a full recursive copy and uses no
extra disk space.

The build step (`npm run build`) is required to produce `.next/standalone/server.js`.
The launcher:

1. Checks for `{source_dir}/frontend/.next/standalone/server.js`.
2. If present: skip the build step (supports pre-built release tarballs).
3. If absent: run `npm ci` then `npm run build` (full bootstrap path).

This supports both development workflows (with pre-built artifacts) and fresh installs.

### D8: Process groups / Job Objects for crash safety

If the Rust launcher is killed by the OS (OOM killer, `kill -9`, Task Manager), child
processes must not be orphaned.

- **Linux:** `setsid()` via `CommandExt::pre_exec` creates a new process session per
  child. `prctl(PR_SET_PDEATHSIG, SIGTERM)` ensures the child receives SIGTERM if the
  launcher dies. On shutdown, `kill(-pgid, SIGTERM)` terminates the entire process group.
- **macOS:** `setsid()` only (no `PR_SET_PDEATHSIG`). Best available mechanism; not as
  airtight as Linux or Windows.
- **Windows:** Create one Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` at
  launcher startup. Assign every child process to the Job Object immediately after
  spawn. When the launcher process exits for any reason, the kernel closes the Job
  Object handle and terminates all assigned processes.

### D9: Python 3.12.x, not 3.13

`pyproject.toml` specifies `requires-python = ">=3.11,<3.13"`. Python 3.13 is out of
range. The launcher must download **Python 3.12.x** from python-build-standalone.

### D10: Controlled environment for child processes

Child processes are spawned with a **constructed** environment, not
`std::process::Command`'s default environment inheritance. The launcher builds the
environment explicitly:

```
PATH = {venv_bin}:{node_bin_dir}:{surreal_dir}:{original_PATH}
HOME = {user_home}
TMPDIR / TEMP / TMP = {platform_temp}
+ service-specific vars (ports, credentials, data paths)
+ user vars from {app_data}/config/.env
```

Launcher-set vars (ports, credentials) take precedence over `.env` values.

### D11: Atomic bootstrap with `.tmp` filenames

All downloads write to `{target}.tmp` first. On successful extraction, the final path
is created via rename. This ensures a failed or interrupted bootstrap leaves no
partially-written files in the final location, and re-running bootstrap correctly
detects what needs to be re-done.

### D12: Data directory symlink

The upstream `open_notebook/config.py` hardcodes `DATA_FOLDER = "./data"` relative to
the working directory, with no env var override. Since the FastAPI working directory is
`{source_dir}`, data would land at `{source_dir}/data/` — inside the source tree. This
is problematic because source updates could destroy user data.

Solution: during bootstrap, create a symlink:
```
{source_dir}/data → {app_data}/data/notebook_data/
```

On Windows, use a directory junction (`CreateSymbolicLinkW` or `junction` command) if
symlinks require elevated privileges. User data physically lives in `{app_data}/data/`
where it is safe from source replacement.

### D13: Pin major versions, resolve minor dynamically

Runtime versions are pinned at the major level but resolve to the latest compatible
minor/patch at download time:

- **Python:** 3.12.x (latest 3.12 from python-build-standalone)
- **Node.js:** 22.x.x (latest from `https://nodejs.org/dist/latest-v22.x/`)
- **SurrealDB:** 2.x.x (latest v2 from GitHub releases)
- **uv:** latest (unpinned; installed via `pip install uv`)

The `.version` file records the exact resolved versions for the current installation.
A re-bootstrap is triggered only when the major version requirement changes (e.g.,
Python 3.12 → 3.13), not on every minor/patch release.

### D14: Worker liveness check at Gate 2

After FastAPI's `/health` endpoint returns 200, the launcher also calls
`Child::try_wait()` on the worker process. If the worker has already exited (exit code
available), Gate 2 fails with the worker's log tail. This catches early worker crashes
(e.g., import errors) without needing a dedicated health endpoint.

### D15: Post-startup process monitoring (fatal on crash)

After all gates pass and the frontend is loaded, the launcher continues to poll all
four child processes via `Child::try_wait()` on the tao event loop. If any process
exits unexpectedly, the launcher:

1. Kills all remaining processes (shutdown sequence).
2. Navigates the webview back to the splash page.
3. Displays the crashed service's log tail with Retry/Quit buttons.

No automatic restart in v1. Crashes are treated as fatal.

### D16: Encryption key validation

Before spawning services, the launcher reads `OPEN_NOTEBOOK_ENCRYPTION_KEY` from the
`.env` file and validates it is present and non-empty. If missing or empty, the launcher
refuses to start and displays an error on the splash page:

> "Encryption key is missing. Please check {app_data}/config/.env and ensure
> OPEN_NOTEBOOK_ENCRYPTION_KEY is set."

This prevents silent data corruption — without the key, stored API credentials in
SurrealDB cannot be decrypted, causing hard-to-diagnose failures.

### D17: Log truncation on startup

On each launch, before opening log files for the new session, check each log file's
size. If any exceeds 10 MB, truncate it to the last 1 MB (preserving the tail). This
prevents unbounded log growth for a desktop app that may run daily for months.

---

## File system layout

All app state lives under the platform app data directory (located via `dirs` crate):

- **Linux:** `~/.local/share/open-notebook-desktop/`
- **macOS:** `~/Library/Application Support/open-notebook-desktop/`
- **Windows:** `%APPDATA%\open-notebook-desktop\`

```
open-notebook-desktop/
├── open-notebook-desktop.lock      # Single-instance PID lock file
├── runtimes/
│   ├── python/                     # python-build-standalone 3.12.x
│   ├── node/                       # Node.js 22 LTS binary distribution
│   ├── surreal/                    # SurrealDB v2 binary
│   └── .version                    # Bootstrap completion marker
├── source/
│   └── open-notebook/              # Extracted open-notebook source
│       ├── .venv/                  # uv-managed Python virtual environment
│       └── data → ../../data/notebook_data/  # Symlink to persistent data
├── data/
│   ├── surreal_data/               # SurrealDB RocksDB data (persistent)
│   └── notebook_data/             # Uploaded files, generated podcasts, etc.
│       ├── uploads/               # User-uploaded content
│       └── sqlite-db/             # LangGraph checkpoint SQLite
├── config/
│   └── .env                        # Open Notebook environment configuration
└── logs/
    ├── surrealdb.log
    ├── api.log
    ├── worker.log
    └── frontend.log
```

---

## Startup state machine

```
  LAUNCH
    │
    ▼
  ┌─────────────────┐
  │  Single instance │
  │  lock check      │
  └────────┬────────┘
           │ pass
           ▼
  ┌─────────────────┐
  │  Create window  │
  │  Load splash    │
  └────────┬────────┘
           │
           ▼
  ┌─────────────────┐     no     ┌─────────────────────┐
  │  .version file  │──────────▶│  Bootstrap sequence  │
  │  valid?         │           │  (download/extract/  │
  └────────┬────────┘           │   build)             │
           │ yes                └──────────┬──────────┘
           │                              │ done
           ◀──────────────────────────────┘
           │
           ▼
  ┌─────────────────┐
  │  Allocate 3     │
  │  ports          │
  └────────┬────────┘
           │
           ▼
  ┌─────────────────┐
  │  Update .env    │
  │  SURREAL_URL    │
  └────────┬────────┘
           │
           ▼
  ┌─────────────────┐     timeout/err    ┌───────────┐
  │  Gate 1:        │───────────────────▶│   Error   │
  │  Start SurrealDB│                    │   splash  │
  │  TCP probe      │                    │  Retry/   │
  └────────┬────────┘                    │   Quit    │
           │ pass                        └───────────┘
           ▼                                   ▲
  ┌─────────────────┐     timeout/err          │
  │  Gate 2:        │──────────────────────────┘
  │  Start FastAPI  │                          ▲
  │  Start worker   │                          │
  │  /health probe  │──────────────────────────┘
  └────────┬────────┘     timeout/err
           │ pass
           ▼                                   ▲
  ┌─────────────────┐     timeout/err          │
  │  Gate 3:        │──────────────────────────┘
  │  Start Next.js  │
  │  / probe        │
  └────────┬────────┘
           │ pass
           ▼
  ┌─────────────────┐
  │  WebView loads  │
  │  frontend URL   │
  └────────┬────────┘
           │
           ▼
       RUNNING
           │
           │  CloseRequested / SIGTERM / Quit IPC
           ▼
  ┌─────────────────┐
  │  Shutdown       │
  │  (reverse order)│
  └────────┬────────┘
           │
           ▼
        EXIT 0
```

---

## IPC protocol (splash page only)

Messages from the splash page webview to the Rust IPC handler:

```json
{"action": "retry"}
{"action": "quit"}
```

Messages from Rust to the splash page (via `evaluate_script`):

```javascript
// Update status text
updateStatus("Starting database...");

// Update download progress (0–100)
updateProgress("python", 42, 104857600, 250000000);
// args: step_id, bytes_downloaded, bytes_total

// Mark a step complete
stepComplete("python");

// Show error state
showError("surrealdb", "Process exited with code 1\n\nLast log lines:\n...");
```

The exact JS function signatures are implementation details of `splash.html` and must
remain consistent between the embedded HTML and the Rust `evaluate_script` call sites.

# Spec: Bootstrap — First-Run Dependency Installation

---

## Overview

On first launch (or when the bootstrap marker is absent or stale), the launcher
downloads and installs all runtime dependencies before starting any services. The
tao window and wry webview are created **immediately** at process start and display
`splash.html`. All bootstrap progress is reported to the splash page via
`webview.evaluate_script()`.

All downloads and extractions are performed entirely in Rust using compiled-in crates.
No external tools (`curl`, `tar`, `unzip`, `git`, etc.) are invoked during bootstrap.
The only external binaries invoked are the downloaded Python/Node executables (via
`std::process::Command`) for dependency installation steps.

---

## Bootstrap detection

```
CHECK {app_data}/runtimes/.version
  absent    → run full bootstrap
  present   → read contents
              compare to EXPECTED_VERSION constant embedded in binary
              mismatch  → run full bootstrap
              match     → skip to startup sequence
```

The `.version` file format (plain text, one key per line):

```
schema: open-notebook-desktop-runtimes/1
python: 3.12.10-20250409
node: 22.14.0
surreal: 2.3.3
open-notebook: 1.8.1
```

The `EXPECTED_VERSION` constant in the binary encodes the **major** version
requirements (Python 3.12, Node 22, SurrealDB 2). The exact minor/patch versions
are resolved dynamically at download time. A re-bootstrap is triggered only when the
major version requirement changes (e.g., Python 3.12 → 3.13), not on minor/patch
updates.

---

## Resumable bootstrap

Bootstrap is designed to be resumable. Each step checks whether its output already
exists before running:

- If `{app_data}/runtimes/python/` contains a Python binary → skip Python download
- If `{app_data}/source/open-notebook/.venv/` exists → skip Python dep installation
- If `{app_data}/runtimes/node/` contains a Node binary → skip Node download
- If `{source_dir}/frontend/node_modules/` exists → skip `npm ci`
- If `{source_dir}/frontend/.next/standalone/server.js` exists → skip `npm run build`
- If `{app_data}/runtimes/surreal/` contains a surreal binary → skip SurrealDB download
- If `{app_data}/source/open-notebook/pyproject.toml` exists → skip source download

On a retry after failure, only the failed step and everything after it are re-run.

---

## Atomic download protocol

For every download:

1. Write to `{target_path}.tmp` during download.
2. Extract/copy from the `.tmp` file to a `{target_dir}.extracting/` temporary
   directory.
3. On successful extraction: rename `{target_dir}.extracting/` → `{target_dir}`.
4. Delete the `.tmp` file.
5. On any error: leave `.tmp` and `.extracting/` in place (next retry will overwrite).

This ensures no partial state is left in final paths.

---

## Step 1: Download Python (python-build-standalone)

**Purpose:** Provide a self-contained Python 3.12.x interpreter.

**CRITICAL:** Use Python **3.12.x**. The `pyproject.toml` specifies
`requires-python = ">=3.11,<3.13"`. Python 3.13 is out of range and must not be used.

**Source:** `https://github.com/indygreg/python-build-standalone/releases/`

Fetch the latest release JSON from the GitHub Releases API to find the newest
release containing a `cpython-3.12.*` asset:
```
GET https://api.github.com/repos/indygreg/python-build-standalone/releases/latest
```

Filter the release assets for one matching `cpython-3.12.*` and the current
platform. The exact minor/patch version is resolved dynamically (not pinned).

**Asset selection by platform:**

| `std::env::consts::OS` | `std::env::consts::ARCH` | Asset suffix pattern |
|------------------------|--------------------------|----------------------|
| `macos` | `aarch64` | `cpython-3.12.*-aarch64-apple-darwin-install_only_stripped*.tar.gz` |
| `macos` | `x86_64` | `cpython-3.12.*-x86_64-apple-darwin-install_only_stripped*.tar.gz` |
| `linux` | `x86_64` | `cpython-3.12.*-x86_64-unknown-linux-gnu-install_only_stripped*.tar.gz` |
| `linux` | `aarch64` | `cpython-3.12.*-aarch64-unknown-linux-gnu-install_only_stripped*.tar.gz` |
| `windows` | `x86_64` | `cpython-3.12.*-x86_64-pc-windows-msvc-install_only_stripped*.zip` |
| `windows` | `aarch64` | `cpython-3.12.*-aarch64-pc-windows-msvc-install_only_stripped*.zip` |

Use `install_only_stripped` variants (smallest download; no build tools, no debug info).

**Extraction:**
- Unix: `tar` + `flate2` crates → extract to `{app_data}/runtimes/python/`
- Windows: `zip` crate → extract to `{app_data}/runtimes/python/`

The tarball extracts with a top-level `python/` directory. Final layout:
- Unix: `{app_data}/runtimes/python/bin/python3`
- Windows: `{app_data}/runtimes/python/python.exe`

**Approximate compressed download size:** ~35–45 MB

---

## Step 2: Download open-notebook source

**Purpose:** Provide the upstream Python application and Next.js frontend.

**Source:**
```
https://github.com/lfnovo/open-notebook/archive/refs/tags/v{version}.tar.gz
```

Where `{version}` matches `EXPECTED_VERSION.open-notebook` (e.g., `1.8.1`).

**Extraction:** `tar` + `flate2` → extract to a temp dir, then move contents
(stripping the `open-notebook-{version}/` top-level prefix) to
`{app_data}/source/open-notebook/`.

**Verification:** After extraction, check that `pyproject.toml` and `run_api.py`
exist in `{app_data}/source/open-notebook/`. If absent, treat as a failed extraction.

**Data directory symlink:** After extraction, create a symlink for the data directory:

```
{source_dir}/data → {app_data}/data/notebook_data/
```

The upstream code hardcodes `DATA_FOLDER = "./data"` in `open_notebook/config.py`
with no env var override. This symlink ensures user data (uploads, SQLite checkpoints,
tiktoken cache) physically lives in `{app_data}/data/notebook_data/` where it is safe
from source replacement during updates.

- **Unix:** `std::os::unix::fs::symlink({app_data}/data/notebook_data, {source_dir}/data)`
- **Windows:** Use `std::os::windows::fs::symlink_dir()` to create a directory symlink.
  If this fails (requires SeCreateSymbolicLinkPrivilege), fall back to a directory
  junction via `CreateSymbolicLinkW` with `SYMBOLIC_LINK_FLAG_DIRECTORY`.

Ensure `{app_data}/data/notebook_data/` exists before creating the symlink (create
it with `fs::create_dir_all` if absent).

If `{source_dir}/data` already exists as a symlink pointing to the correct target,
skip this step. If it exists as a real directory (e.g., leftover from a previous
non-symlink run), move its contents to `{app_data}/data/notebook_data/` first, then
replace with the symlink.

---

## Step 3: Install Python dependencies

**Purpose:** Create a virtual environment with all open-notebook Python dependencies.

All commands run via `std::process::Command` (not through a shell).

```
# Paths
python_bin  = {app_data}/runtimes/python/bin/python3   (Unix)
            = {app_data}/runtimes/python/python.exe     (Windows)
source_dir  = {app_data}/source/open-notebook/
venv_dir    = {source_dir}/.venv/

# Step 3a: Install uv into the base Python
{python_bin} -m pip install --quiet uv

# Step 3b: Create venv and sync all dependencies from pyproject.toml
# uv sync creates .venv/ inside the project directory by default
{python_bin} -m uv sync --directory {source_dir}

# Step 3c: Install python-magic-bin (bundles libmagic; no system dep needed)
{python_bin} -m uv pip install --directory {source_dir} python-magic-bin
```

**Working directory** for all commands: `{source_dir}`

**Environment** for these commands (minimal, not inheriting user's full env):
```
PATH = {app_data}/runtimes/python/bin:{original_PATH}
HOME = {user_home}
TMPDIR / TEMP / TMP = {platform_temp}
```

**Virtual environment location after completion:**
`{app_data}/source/open-notebook/.venv/`

**Python interpreter for process spawning** (used in `process.rs`):
- Unix: `{source_dir}/.venv/bin/python3`
- Windows: `{source_dir}/.venv/Scripts/python.exe`

**uv binary location after `pip install uv`:**
- Unix: `{app_data}/runtimes/python/bin/uv`
- Windows: `{app_data}/runtimes/python/Scripts/uv.exe`

**Approximate installed size with all deps:** ~500 MB

---

## Step 4: Download Node.js

**Purpose:** Provide a self-contained Node.js 22 LTS runtime.

**Source:** `https://nodejs.org/dist/latest-v22.x/`

The exact minor/patch version is resolved dynamically. Fetch the directory listing
or use the known URL pattern:
```
GET https://nodejs.org/dist/latest-v22.x/
```

Parse the HTML listing (or use `SHASUMS256.txt`) to determine the current `v22.x.x`
version, then construct the download URL.

**Asset selection:**

| `OS` | `ARCH` | Asset |
|------|--------|-------|
| `macos` | `aarch64` | `node-v22.x.x-darwin-arm64.tar.gz` |
| `macos` | `x86_64` | `node-v22.x.x-darwin-x64.tar.gz` |
| `linux` | `x86_64` | `node-v22.x.x-linux-x64.tar.gz` |
| `linux` | `aarch64` | `node-v22.x.x-linux-arm64.tar.gz` |
| `windows` | `x86_64` | `node-v22.x.x-win-x64.zip` |
| `windows` | `aarch64` | `node-v22.x.x-win-arm64.zip` |

**Extraction:**
- Unix: `tar` + `flate2` → extract to `{app_data}/runtimes/node/`
- Windows: `zip` → extract to `{app_data}/runtimes/node/`

The archive extracts with a top-level `node-v22.x.x-{platform}-{arch}/` directory.
Strip this prefix; final layout:
- Unix: `{app_data}/runtimes/node/bin/node`, `{app_data}/runtimes/node/bin/npm`
- Windows: `{app_data}/runtimes/node/node.exe`, `{app_data}/runtimes/node/npm.cmd`

**Approximate compressed download size:** ~25 MB

---

## Step 5: Install Node.js dependencies

**Purpose:** Install `frontend/node_modules/` from the lockfile.

```
{npm_bin} ci --prefix {source_dir}/frontend
```

- Unix npm: `{app_data}/runtimes/node/bin/npm`
- Windows npm: `{app_data}/runtimes/node/npm.cmd`

**Environment:**
```
PATH = {app_data}/runtimes/node/bin:{original_PATH}
HOME = {user_home}
```

**Working directory:** `{source_dir}`

---

## Step 6: Build Next.js frontend (conditional)

**Detection:** Check if `{source_dir}/frontend/.next/standalone/server.js` exists.

- **Exists:** Skip build. Log "Pre-built frontend found, skipping build."
- **Absent:** Run the build.

**Build command:**
```
{node_bin} ./node_modules/.bin/next build
```

- Unix node: `{app_data}/runtimes/node/bin/node`
- Windows node: `{app_data}/runtimes/node/node.exe`

**Working directory:** `{source_dir}/frontend/`

**Environment:**
```
NODE_ENV = production
PATH = {app_data}/runtimes/node/bin:{original_PATH}
HOME = {user_home}
```

**Expected output:** `{source_dir}/frontend/.next/standalone/server.js`

**Verification:** After build completes, check that `server.js` exists. If absent,
treat as a failed build.

**Approximate build time:** 3–8 minutes on a modern machine (first run only).

**Approximate installed size (node_modules + .next):** ~300 MB

---

## Step 7: Download SurrealDB

**Purpose:** Provide the SurrealDB v2 database binary.

**Source:** `https://github.com/surrealdb/surrealdb/releases/`

Fetch releases from the GitHub API and find the latest release with a tag matching
`v2.*`. The exact minor/patch version is resolved dynamically.

**Asset selection:**

| `OS` | `ARCH` | Asset |
|------|--------|-------|
| `macos` | `aarch64` | `surreal-v2.x.x.darwin-arm64.tar.gz` |
| `macos` | `x86_64` | `surreal-v2.x.x.darwin-amd64.tar.gz` |
| `linux` | `x86_64` | `surreal-v2.x.x.linux-amd64.tar.gz` |
| `linux` | `aarch64` | `surreal-v2.x.x.linux-arm64.tar.gz` |
| `windows` | `x86_64` | `surreal-v2.x.x.windows-amd64.exe` (no archive) |

**Extraction:**
- Unix: `tar` + `flate2` → extract `surreal` binary to `{app_data}/runtimes/surreal/surreal`
- Windows: Direct download (no archive) → copy to `{app_data}/runtimes/surreal/surreal.exe`

**Post-extraction (Unix):** Set executable bit:
```rust
std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
```

**Approximate compressed download size:** ~50 MB

---

## Bootstrap completion

After all steps succeed:

1. Write `{app_data}/runtimes/.version` with the current version manifest.
2. Call `updateStatus("Bootstrap complete. Starting services...")` on the splash page.
3. Proceed to the startup sequence (port allocation, process spawning).

---

## Progress reporting

For each download step, the launcher:

1. Issues a HEAD request for `Content-Length` (fall back to indeterminate if absent).
2. Streams the response body through a byte-counting wrapper.
3. Every 250ms (or every 1 MB, whichever comes first), calls:
   ```javascript
   updateProgress("{step_id}", {bytes_downloaded}, {bytes_total});
   ```
4. On completion, calls:
   ```javascript
   stepComplete("{step_id}");
   ```

Step IDs for splash page rendering:

| Step ID | Description |
|---------|-------------|
| `python-download` | Downloading Python runtime |
| `python-deps` | Installing Python dependencies |
| `node-download` | Downloading Node.js |
| `node-deps` | Installing Node.js dependencies |
| `node-build` | Building frontend (progress indeterminate) |
| `surreal-download` | Downloading SurrealDB |
| `source-download` | Downloading Open Notebook source |

---

## Error handling

On any step failure:

1. Capture the error message and (where applicable) the last 50 lines of the
   subprocess stdout/stderr.
2. Call on the splash page:
   ```javascript
   showError("{step_id}", "{error_message}", "{log_tail}");
   ```
3. Display Retry and Quit buttons.
4. **Retry:** re-run bootstrap from the failed step (resumable; skip completed steps).
5. **Quit:** initiate shutdown sequence, exit 1.

---

## Resolved decisions

- **`uv` version:** Not pinned. `pip install uv` installs the latest. `uv` maintains
  strong backward compatibility; unpinned is acceptable.
- **Runtime version pinning:** Major versions pinned (Python 3.12, Node 22, SurrealDB 2),
  minor/patch resolved dynamically at download time. The `.version` file records the
  exact versions installed.
- **`package-lock.json`:** Confirmed present in upstream source tarball as of v1.8.1.
  `npm ci` will work.

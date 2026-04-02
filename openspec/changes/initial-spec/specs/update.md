# Spec: Upstream Updates (Optional --update CLI)

---

## Overview

Updating the open-notebook source is a manual operation. The launcher may optionally
support a `--update {version}` CLI flag for developer/power-user use.

This is **optional for v1**. The minimum viable implementation is documentation-only:
manual extraction of a new source tarball.

---

## Manual update process (always supported)

Without any tooling, a user can update by:

1. Downloading the new open-notebook release tarball from GitHub.
2. Extracting it over `{app_data}/source/open-notebook/` (replacing existing files).
3. Running `uv sync` in the source directory to pick up changed Python deps.
4. Running `npm ci --prefix frontend/` to pick up changed Node deps.
5. Deleting `{app_data}/source/open-notebook/frontend/.next/` to force a frontend rebuild.
6. Restarting the app (which detects the missing `.next/standalone/server.js` and rebuilds).

The launcher handles step 6 automatically (bootstrap detection of missing pre-built
frontend).

---

## `--update {version}` CLI flag (optional)

When invoked as:
```
open-notebook-desktop --update 1.9.0
```

The launcher runs in CLI (non-GUI) mode and performs the following steps. No window
is created.

### Step 1: Validate current installation

Check that `{app_data}/runtimes/.version` exists. If not, prompt the user to run the
app normally first to complete the initial bootstrap.

### Step 2: Download new source

Download:
```
https://github.com/lfnovo/open-notebook/archive/refs/tags/v{version}.tar.gz
```

Extract to `{app_data}/source/open-notebook-{version}.tmp/`.

Verify that `pyproject.toml` and `run_api.py` exist in the extracted directory.

### Step 3: Backup current source

Move `{app_data}/source/open-notebook/` to `{app_data}/source/open-notebook.bak/`.

If a `.bak` directory already exists (from a previous failed update), remove it first.

### Step 4: Install new source

Move `{app_data}/source/open-notebook-{version}.tmp/` to
`{app_data}/source/open-notebook/`.

### Step 4a: Recreate data symlink

The new source directory will not have the `data` symlink. Recreate it:

```
{source_dir}/data → {app_data}/data/notebook_data/
```

This is the same symlink creation logic used during initial bootstrap. User data in
`{app_data}/data/notebook_data/` is untouched by the source replacement.

### Step 5: Update Python dependencies

```
{uv_bin} sync --directory {source_dir}
{uv_bin} pip install --directory {source_dir} python-magic-bin
```

### Step 6: Update Node dependencies

```
{npm_bin} ci --prefix {source_dir}/frontend
```

### Step 7: Rebuild frontend

Remove `{source_dir}/frontend/.next/` if it exists.

The next app launch will detect the missing `.next/standalone/server.js` and run
`npm run build` automatically (via the bootstrap detection logic).

### Step 8: Update .version marker

Update `{app_data}/runtimes/.version` with the new open-notebook version while
keeping Python, Node, and SurrealDB versions unchanged.

### Step 9: Confirm and exit

Print to stdout:
```
Update complete: open-notebook v{version}
Restart the app to apply the update.
```

Exit with code 0.

---

## Rollback on failure

If any step from Step 3 onward fails:

1. If `{app_data}/source/open-notebook.bak/` exists and
   `{app_data}/source/open-notebook/` is in a bad state:
   - Remove the bad `open-notebook/` directory.
   - Move `.bak/` back to `open-notebook/`.
2. Print error to stderr and exit with code 1.

This ensures the app remains in a runnable state after a failed update.

---

## Version compatibility

The launcher's process-spawning logic must remain compatible with any open-notebook
version that maintains the same entry points:

- `run_api.py` (FastAPI server entry point)
- `surreal-commands-worker` (CLI command, invoked via `uv run`)
- `frontend/start-server.js` (Next.js production entry point)
- `frontend/.next/standalone/server.js` (Next.js standalone server, produced by build)

If a new open-notebook version changes these entry points, the launcher must be
updated. The spec does not attempt to handle this automatically.

---

## Constraints

- The `--update` flag uses the same Rust-native download and extraction code as
  `bootstrap.rs`. No new crates are needed.
- No GUI is shown during `--update`. All output is to stdout/stderr.
- The flag is not exposed in the app's UI. It is for developer/power-user use only.
- The launcher binary itself is not updated by this mechanism. Binary updates are
  distributed through normal installer/package channels.

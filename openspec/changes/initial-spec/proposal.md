# Proposal: Open Notebook Desktop

**Change name:** `initial-spec`
**Status:** Draft
**Upstream:** [lfnovo/open-notebook](https://github.com/lfnovo/open-notebook) v1.8.1
**License:** MIT

---

## What

Open Notebook Desktop is a native desktop application that packages the open-source
[Open Notebook](https://github.com/lfnovo/open-notebook) project — a privacy-focused,
self-hosted alternative to Google Notebook LM — as a zero-prerequisite desktop app for
macOS, Windows, and Linux.

The app is a single Rust binary that:

1. On first launch, downloads all runtime dependencies (Python 3.12, Node.js 22 LTS,
   SurrealDB v2) and the upstream open-notebook source into an app-local directory —
   no system-level installation, nothing touching the user's PATH.
2. On every launch, starts four backend services in dependency order, waits for health
   checks, then opens a native window with an embedded webview pointed at the local
   frontend URL.
3. On close, tears down all services cleanly in reverse order.

The upstream open-notebook source is treated as a **vendored dependency**: cloned/extracted
into the app data directory and run as-is. No source modifications are made.

---

## Why

Open Notebook's existing distribution story requires Docker, which carries a heavy
installation footprint and poor UX on macOS/Windows for non-developers. A native wrapper
removes that barrier entirely:

- Download a single binary / installer
- Double-click to launch
- Configure AI provider API keys
- Done

No Docker, no Python, no Node.js, no SurrealDB required on the host system.

---

## Non-goals

- **No modification of upstream source code.** Configuration is via environment variables
  and the `.env` file only.
- **No webview-to-Rust IPC for application logic.** The `ipc_handler` is used only for
  the splash page's Retry/Quit buttons during startup. Once the Open Notebook frontend
  loads, there is zero communication between the webview and the Rust process.
- **No auto-update mechanism** for the open-notebook source or the launcher binary.
  Updates are manual (or via a `--update` CLI flag for power users).
- **No Docker dependency.** All services run as native processes.
- **No system-wide runtime installation.** Python, Node.js, and SurrealDB are fully
  contained within the app's data directory.
- **No shelling out for launcher operations.** The Rust binary does not invoke `sh`,
  `cmd`, `bash`, `curl`, `wget`, `tar`, `unzip`, `git`, `sed`, or any other system
  utility for its own operations.
- **No framework.** No Tauri, no Electron, no Neutralino. The binary uses `wry` and
  `tao` directly with no intermediary abstraction layer.

---

## Managed services

The launcher manages exactly four child processes:

| # | Service | Technology | Entry point |
|---|---------|------------|-------------|
| 1 | SurrealDB | Standalone binary | `surreal start` |
| 2 | FastAPI server | Python/uvicorn | `run_api.py` |
| 3 | surreal-commands worker | Python background job processor | `uv run surreal-commands-worker` |
| 4 | Next.js frontend | Node.js standalone | `node start-server.js` |

---

## Codebase size target

~1000–2000 lines of Rust, organized into six modules:

| Module | Responsibility |
|--------|---------------|
| `main.rs` | Entry point, tao event loop, window/webview setup |
| `bootstrap.rs` | First-run download, extraction, and build logic |
| `process.rs` | Child process spawning, health checks, teardown |
| `ports.rs` | Ephemeral port allocation |
| `config.rs` | `.env` file selective read/update |
| `splash.html` | Embedded splash page (via `include_str!`) |

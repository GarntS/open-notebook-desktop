# Spec: Window and Webview

---

## Overview

The launcher creates one tao window with one wry webview. The window uses
platform-default chrome. The webview first loads an embedded splash page, then
navigates to the Open Notebook frontend URL once all services are up.

There is no custom IPC protocol, no injected JavaScript, and no navigation
restrictions for the frontend URL. The splash page uses a minimal IPC channel
(Retry/Quit only) that is active only during startup.

---

## Window configuration

| Property | Value |
|----------|-------|
| Title | `"Open Notebook"` |
| Default size | 1280 × 800 logical pixels |
| Minimum size | 800 × 600 logical pixels |
| Resizable | Yes |
| Initial position | Centered on primary monitor |
| Decorations | Platform default (title bar, close/minimize/maximize buttons) |
| Frameless | No |
| Always on top | No |
| Transparent | No |
| Theme | Follow system |

---

## Webview configuration

| Property | Value |
|----------|-------|
| Initial content | Embedded splash page (see below) |
| User agent | Platform default (wry's default) |
| Injected JavaScript | None |
| Custom URI schemes | None |
| Context menu | Disabled (no right-click menu) |
| DevTools | Disabled in release builds; optionally enabled in debug builds |

---

## Splash page

The splash page is embedded in the binary via `include_str!`:

```rust
const SPLASH_HTML: &str = include_str!("splash.html");
```

It is loaded as an HTML string at webview creation:

```rust
webview_builder.with_html(SPLASH_HTML)
```

The splash page must:
- Display the "Open Notebook" name and a simple loading indicator.
- Render a list of startup steps with status icons (pending / active / complete / error).
- Show download progress bars for bootstrap steps.
- On error: display the error message, log tail, and Retry/Quit buttons.
- Post IPC messages to the Rust handler:
  ```javascript
  window.ipc.postMessage(JSON.stringify({"action": "retry"}));
  window.ipc.postMessage(JSON.stringify({"action": "quit"}));
  ```
- Expose JS functions callable from Rust via `evaluate_script`:
  - `updateStatus(message)`
  - `updateProgress(stepId, bytesDownloaded, bytesTotal)`
  - `stepComplete(stepId)`
  - `showError(serviceId, message, logTail)`

The splash page is self-contained HTML/CSS/JS (no external resources, no CDN).
It must work without a network connection.

---

## IPC handler (splash page only)

```rust
webview_builder.with_ipc_handler(|msg| {
    match serde_json::from_str::<IpcMessage>(&msg.body()) {
        Ok(IpcMessage { action: Action::Retry }) => {
            // Signal the startup task to retry
        }
        Ok(IpcMessage { action: Action::Quit }) => {
            // Initiate shutdown
        }
        _ => {} // ignore unknown messages
    }
})
```

Once the frontend URL is loaded (Phase 2), this handler remains registered but is
effectively inactive — the Open Notebook frontend never posts to it.

---

## Phase 2: Loading the frontend

After Gate 3 (Next.js health check passes):

```rust
webview.load_url(&format!("http://127.0.0.1:{}", frontend_port));
```

The splash page is replaced by the live frontend. No JavaScript injection occurs
at this point. The user interacts directly with the unmodified Open Notebook UI.

---

## External link handling

The webview navigation handler must intercept all navigation events. If the
destination URL's host is not `127.0.0.1`, open it in the system's default browser
and cancel the webview navigation:

```rust
webview_builder.with_navigation_handler(|url| {
    let parsed = Url::parse(&url).ok();
    match parsed {
        Some(u) if u.host_str() == Some("127.0.0.1") => true,  // allow
        _ => {
            // open in system browser
            let _ = open::that(&url);
            false  // cancel webview navigation
        }
    }
})
```

This prevents the webview from navigating away from the local app when the user
clicks external links (e.g., links to AI provider documentation, GitHub, etc.).

---

## Single-instance enforcement

On startup, before creating the window:

1. Determine lock file path: `{app_data}/open-notebook-desktop.lock`
2. If file exists:
   a. Read the PID from the file.
   b. Check if the process is alive:
      - Unix: `kill(pid, 0)` — if returns 0, process is running
      - Windows: `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid)` — if
        non-null, process is running
   c. If **alive**: show native message box (see below) and exit with code 0.
   d. If **not alive** (stale lock): delete the file and proceed.
3. Write current PID to the lock file:
   ```
   {pid}
   ```
4. On clean shutdown: delete the lock file.

**Message box for duplicate instance:**

Use tao's `MessageDialog` (or platform native equivalent):

> Title: "Open Notebook"
> Body: "Open Notebook is already running."
> Button: "OK"

---

## WebView2 detection (Windows only)

At startup on Windows, before creating the webview, check if WebView2 is installed.
WebView2 is required for wry to create a webview on Windows.

**Detection method:** Attempt to call
`CreateCoreWebView2EnvironmentWithOptions` (or the equivalent wry initialization
path). If it fails with a "WebView2 runtime not found" error, handle explicitly.

**On detection failure:**

Show a native Win32 message box (not a webview) using `MessageBoxW`:

> Title: "Open Notebook — Missing Dependency"
> Body: "Open Notebook Desktop requires Microsoft Edge WebView2.\n\n
>        Please download and install it from:\n
>        https://developer.microsoft.com/en-us/microsoft-edge/webview2/\n\n
>        After installation, relaunch the app."
> Button: "OK"

Exit with code 1 after the user dismisses the dialog.

The app does **not** silently download or install WebView2. No elevated privileges
or network access occurs in response to this error.

---

## WebKitGTK missing (Linux only)

If wry fails to create the webview due to a missing WebKitGTK system library,
the launcher catches the error and writes a human-readable message to stderr:

```
Error: Failed to create webview. The WebKitGTK library is not installed.

Please install it with your package manager:
  Ubuntu/Debian:  sudo apt install libwebkitgtk-6.0-dev
  Fedora:         sudo dnf install webkitgtk6.0
  Arch Linux:     sudo pacman -S webkit2gtk-4.1
  openSUSE:       sudo zypper install libwebkit2gtk-4_1-0

Then relaunch the application.
```

Exit with code 1.

---

## Window close behavior

When the user closes the window (tao `WindowEvent::CloseRequested`):

1. Initiate the shutdown sequence (see `specs/process.md`).
2. The window closes as part of the event loop exit — do not call `window.set_visible(false)` or similar; let the event loop terminate naturally after shutdown completes.

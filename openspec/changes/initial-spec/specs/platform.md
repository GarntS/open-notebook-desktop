# Spec: Platform-Specific Notes

---

## macOS

### Webview

WKWebView, provided by the system. Always available on supported macOS versions
(10.15+ Catalina). No runtime installation required.

### Python

python-build-standalone provides separate `aarch64-apple-darwin` and
`x86_64-apple-darwin` builds. Select by `std::env::consts::ARCH`. No universal2
build is needed; selecting the native architecture is preferred.

### Process cleanup

Use `setsid()` via `CommandExt::pre_exec` to create a new session for each child.
`PR_SET_PDEATHSIG` is Linux-specific and must not be used on macOS.

On shutdown, send `SIGTERM` to the process group:
```rust
libc::kill(-(child.id() as i32), libc::SIGTERM);
```

This is the best available mechanism on macOS. It is not as airtight as Linux's
`PR_SET_PDEATHSIG` or Windows Job Objects: if the launcher is force-killed before
signaling children, they may be orphaned. This is a known limitation.

### Distribution

Package as a `.app` bundle inside a `.dmg`. No Xcode project is required.

Minimum `.app` bundle structure:
```
Open Notebook.app/
└── Contents/
    ├── Info.plist
    ├── MacOS/
    │   └── open-notebook-desktop    (the Rust binary)
    └── Resources/
        └── AppIcon.icns             (optional)
```

Minimum `Info.plist` keys:
```xml
<key>CFBundleIdentifier</key>       <string>ai.opennotebook.desktop</string>
<key>CFBundleName</key>             <string>Open Notebook</string>
<key>CFBundleVersion</key>          <string>{version}</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleExecutable</key>       <string>open-notebook-desktop</string>
<key>CFBundlePackageType</key>      <string>APPL</string>
<key>LSMinimumSystemVersion</key>   <string>10.15</string>
<key>NSHighResolutionCapable</key>  <true/>
```

**Code signing and notarization** are required for Gatekeeper to allow distribution
to end users (i.e., users who didn't download from the Mac App Store). This is a
release-engineering concern outside the scope of the launcher code itself. The build
pipeline must:

1. Sign the binary and `.app` bundle with a Developer ID certificate.
2. Submit to Apple for notarization.
3. Staple the notarization ticket to the `.dmg`.

Without notarization, users on macOS 10.15+ will see a Gatekeeper quarantine warning
and may not be able to open the app without manual override.

### macOS-specific binary flags

No special entitlements are needed for the launcher itself. If the app is sandboxed
(Mac App Store distribution), the following entitlements would be required:

- `com.apple.security.network.client` (for downloads)
- `com.apple.security.files.user-selected.read-write` (for app data directory)

**Recommendation:** Do not sandbox for initial distribution. Use Developer ID +
notarization without the sandbox.

---

## Windows

### Webview

WebView2 (Chromium-based). Requires the WebView2 Runtime to be installed on the
user's system. As of Windows 11 and recent Windows 10 updates, it is pre-installed.
On older Windows 10 installations, it may be absent.

See `specs/window.md` for the WebView2 detection and error flow.

### Python

python-build-standalone provides `x86_64-pc-windows-msvc` and
`aarch64-pc-windows-msvc` builds. Archives are `.zip` format (not `.tar.gz`).

### Node.js

Official Node.js Windows distributions are `.zip` format. The binary is `node.exe`
at the root of the extracted directory.

### Path construction

All path construction must use `std::path::PathBuf` and `Path` methods, never
string concatenation with `/`. Windows uses `\` as the path separator.

### Process cleanup

Create a single Windows Job Object at launcher startup:

```rust
use windows::Win32::System::JobObjects::*;

let job = unsafe { CreateJobObjectW(None, None)? };

let info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
        LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        ..Default::default()
    },
    ..Default::default()
};
unsafe {
    SetInformationJobObject(
        job,
        JobObjectExtendedLimitInformation,
        &info as *const _ as *const _,
        size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
    )?;
}
```

After each `Command::spawn()` succeeds, assign the child:
```rust
unsafe {
    AssignProcessToJobObject(job, child_handle)?;
}
```

The Job Object handle is held for the lifetime of the launcher process. When the
launcher exits (any reason), the OS closes the handle and kills all assigned processes.

### Console window

The binary should be built with `#![windows_subsystem = "windows"]` to suppress the
console window that would otherwise appear on launch.

For the `--update` CLI mode (see `specs/update.md`), a console window is acceptable.
Consider building two targets: a GUI subsystem binary for normal launch and a console
subsystem binary for CLI operations. Alternatively, use a single binary with
`FreeConsole()` / `AllocConsole()` at runtime based on CLI args.

### Shell execution

`Command::new("npm.cmd")` requires a shell on Windows because `.cmd` files are not
directly executable via `CreateProcess`. Use `Command::new("cmd").args(["/C", "npm.cmd", ...])`
only when the Node.js `npm` executable is a `.cmd` file. Alternatively, invoke
`node.exe ./node_modules/.bin/npm` directly to avoid the shell.

**Preferred:** Use the `npx` approach or invoke `node.exe` with the npm CLI script
path directly to avoid any shell invocation:
```
{node_bin} {node_dir}/node_modules/npm/bin/npm-cli.js ci --prefix {frontend_dir}
```

### Distribution

Build an MSI installer (WiX Toolset) or NSIS installer. No Tauri CLI involvement.

Minimum installer behavior:
- Copy the `open-notebook-desktop.exe` binary to `%PROGRAMFILES%\Open Notebook\`
- Create a Start Menu shortcut
- Create an uninstaller

The app data directory (`%APPDATA%\open-notebook-desktop\`) is created by the launcher
on first run, not by the installer.

---

## Linux

### Webview

WebKitGTK. This is a system dependency that must be installed by the user or package
manager. The exact package depends on the wry version:

| wry version targets | Package name |
|--------------------|--------------|
| GTK4 / WebKit 6.0 | `libwebkitgtk-6.0` (`libwebkitgtk-6.0-dev` to build) |
| GTK3 / WebKit 4.1 | `libwebkit2gtk-4.1` (`libwebkit2gtk-4.1-dev` to build) |

The spec targets the WebKitGTK version that matches the chosen `wry` release.
Verify before finalizing the wry dependency version.

On missing WebKitGTK, the binary fails to start (wry returns an error at webview
creation time). Handle this with a human-readable error message to stderr. See
`specs/window.md` for the exact error text.

### Process cleanup

Use `setsid()` + `PR_SET_PDEATHSIG`:

```rust
use std::os::unix::process::CommandExt;

command.pre_exec(|| {
    // New session
    libc::setsid();
    // Die when parent dies
    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as u64, 0, 0, 0);
    Ok(())
});
```

On shutdown, signal the process group:
```rust
libc::kill(-(child.id() as i32), libc::SIGTERM);
```

### NixOS

Pre-compiled Python wheels (including `python-magic-bin`) require a standard FHS
filesystem layout with dynamically linked libraries in expected paths. NixOS uses a
non-FHS layout by default.

NixOS users need one of:
- `nix-ld` (recommended): provides an FHS-compatible loader for pre-compiled binaries
- `steam-run`: runs binaries in an FHS environment
- Manual `patchelf` of downloaded binaries

This is a **known limitation** for NixOS. The spec does not attempt to solve it
within the launcher. Document it in the README.

Additionally, WebKitGTK must be available via `nix-shell` or a NixOS module.

### AppImage distribution

Package as an AppImage for broad Linux distribution compatibility.

**AppImage contents:**
- The `open-notebook-desktop` binary
- A minimal AppDir structure with `AppRun`, `.desktop` file, and icon

**WebKitGTK is NOT bundled** in the AppImage. It is too large, has too many system
library dependencies, and varies significantly between distributions. The AppImage
relies on the host system's WebKitGTK installation.

**AppDir structure:**
```
Open_Notebook-{version}-{arch}.AppDir/
├── AppRun                          (shell script or symlink to binary)
├── open-notebook.desktop
├── open-notebook.png
└── usr/
    └── bin/
        └── open-notebook-desktop
```

**AppImage build tool:** `appimagetool` or `linuxdeploy` (invoked as part of the
release CI pipeline, not by the launcher itself).

### `.deb` / `.rpm` packages (optional)

For distributions with package managers, provide `.deb` (Debian/Ubuntu) and `.rpm`
(Fedora/RHEL) packages that:
- Install the binary to `/usr/local/bin/`
- Declare `libwebkitgtk-6.0 | libwebkit2gtk-4.1` as a package dependency
- Create a `.desktop` entry for the application launcher

This is optional for v1; AppImage covers the broad case.

---

## Build matrix summary

| Platform | Arch | Rust target | Python asset | Node asset | SurrealDB asset |
|----------|------|-------------|--------------|------------|----------------|
| macOS | arm64 | `aarch64-apple-darwin` | `aarch64-apple-darwin` `.tar.gz` | `darwin-arm64` `.tar.gz` | `darwin-arm64` `.tar.gz` |
| macOS | x86_64 | `x86_64-apple-darwin` | `x86_64-apple-darwin` `.tar.gz` | `darwin-x64` `.tar.gz` | `darwin-amd64` `.tar.gz` |
| Linux | x86_64 | `x86_64-unknown-linux-gnu` | `x86_64-unknown-linux-gnu` `.tar.gz` | `linux-x64` `.tar.gz` | `linux-amd64` `.tar.gz` |
| Linux | arm64 | `aarch64-unknown-linux-gnu` | `aarch64-unknown-linux-gnu` `.tar.gz` | `linux-arm64` `.tar.gz` | `linux-arm64` `.tar.gz` |
| Windows | x86_64 | `x86_64-pc-windows-msvc` | `x86_64-pc-windows-msvc` `.zip` | `win-x64` `.zip` | `windows-amd64` `.exe` |

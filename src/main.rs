#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod bootstrap;
mod config;
mod ports;
mod process;

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use bootstrap::{ProgressSink, StepFailure, ensure_bootstrap, source_env_example, update_upstream};
use config::{initialize_env_file, read_env_values, refresh_surreal_url, validate_encryption_key};
use ports::allocate_ports;
use process::{
    ManagedChildren, ServiceId, ServiceLogPaths, build_environment, prepare_log_files,
    read_log_tail, shutdown_all, start_api_and_worker, start_frontend, start_surrealdb,
};
use rfd::{MessageButtons, MessageDialog, MessageLevel};
use serde::Deserialize;
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Window, WindowBuilder};
use url::Url;
use wry::{PageLoadEvent, WebView, WebViewBuilder};

#[cfg(target_os = "linux")]
use tao::platform::unix::WindowExtUnix;
#[cfg(target_os = "linux")]
use wry::WebViewBuilderExtUnix;
#[cfg(target_os = "windows")]
use wry::WebViewBuilderExtWindows;

pub const APP_NAME: &str = "Open Notebook";
pub const APP_DIR_NAME: &str = "open-notebook-desktop";
pub const UPSTREAM_VERSION: &str = "1.8.1";
pub const VERSION_SCHEMA: &str = "open-notebook-desktop-runtimes/1";
pub const EXPECTED_PYTHON_MAJOR: &str = "3.12";
pub const EXPECTED_NODE_MAJOR: &str = "22";
pub const EXPECTED_SURREAL_MAJOR: &str = "2";
const SPLASH_HTML: &str = include_str!("splash.html");
const MONITOR_INTERVAL: Duration = Duration::from_secs(2);

pub type AppResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub app_data_dir: PathBuf,
    pub runtimes_dir: PathBuf,
    pub version_file: PathBuf,
    pub source_root: PathBuf,
    pub source_dir: PathBuf,
    pub config_dir: PathBuf,
    pub env_file: PathBuf,
    pub logs_dir: PathBuf,
    pub data_dir: PathBuf,
    pub notebook_data_dir: PathBuf,
    pub surreal_data_dir: PathBuf,
    pub lock_file: PathBuf,
}

impl AppPaths {
    pub fn detect() -> AppResult<Self> {
        let app_data_dir = dirs::data_local_dir()
            .ok_or_else(|| std::io::Error::other("unable to determine application data directory"))?
            .join(APP_DIR_NAME);
        Ok(Self::from_base_dir(app_data_dir))
    }

    pub fn from_base_dir(app_data_dir: impl AsRef<Path>) -> Self {
        let app_data_dir = app_data_dir.as_ref().to_path_buf();
        let runtimes_dir = app_data_dir.join("runtimes");
        let version_file = runtimes_dir.join(".version");
        let source_root = app_data_dir.join("source");
        let source_dir = source_root.join("open-notebook");
        let config_dir = app_data_dir.join("config");
        let env_file = config_dir.join(".env");
        let logs_dir = app_data_dir.join("logs");
        let data_dir = app_data_dir.join("data");
        let notebook_data_dir = data_dir.join("notebook_data");
        let surreal_data_dir = data_dir.join("surreal_data");
        let lock_file = app_data_dir.join("open-notebook-desktop.lock");

        Self {
            app_data_dir,
            runtimes_dir,
            version_file,
            source_root,
            source_dir,
            config_dir,
            env_file,
            logs_dir,
            data_dir,
            notebook_data_dir,
            surreal_data_dir,
            lock_file,
        }
    }
}

#[derive(Debug, Deserialize)]
struct IpcMessage {
    action: String,
}

#[derive(Debug)]
struct RunningState {
    children: ManagedChildren,
    logs: ServiceLogPaths,
    frontend_url: String,
}

#[derive(Debug, Clone)]
struct UiFailure {
    step_id: String,
    message: String,
    log_tail: String,
}

impl UiFailure {
    fn new(
        step_id: impl Into<String>,
        message: impl Into<String>,
        log_tail: impl Into<String>,
    ) -> Self {
        Self {
            step_id: step_id.into(),
            message: message.into(),
            log_tail: log_tail.into(),
        }
    }

    fn from_error(default_step: &str, error: Box<dyn Error + Send + Sync>) -> Self {
        if let Some(step) = error.downcast_ref::<StepFailure>() {
            return Self::new(
                step.step_id.clone(),
                step.message.clone(),
                step.log_tail.clone(),
            );
        }

        Self::new(default_step, error.to_string(), "")
    }
}

#[derive(Debug)]
enum LauncherEvent {
    EvalScript(String),
    PageLoadFinished,
    StartupFinished(Result<RunningState, UiFailure>),
    RetryRequested,
    QuitRequested,
}

#[derive(Clone)]
struct ProxyProgressSink {
    proxy: EventLoopProxy<LauncherEvent>,
}

impl ProgressSink for ProxyProgressSink {
    fn update_status(&self, message: &str) {
        eprintln!("{message}");
        if let Some(step_id) = status_step_id(message) {
            let _ = self.proxy.send_event(LauncherEvent::EvalScript(js_call(
                "activateStep",
                &[step_id],
            )));
        }
        let _ = self.proxy.send_event(LauncherEvent::EvalScript(js_call(
            "updateStatus",
            &[message],
        )));
    }

    fn update_progress(&self, step_id: &str, downloaded: u64, total: Option<u64>) {
        match total {
            Some(total) => eprintln!("[{step_id}] {downloaded}/{total} bytes"),
            None => eprintln!("[{step_id}] {downloaded} bytes"),
        }
        let _ = self.proxy.send_event(LauncherEvent::EvalScript(format!(
            "window.updateProgress({}, {}, {});",
            json_arg(step_id),
            downloaded,
            total
                .map(|value| value.to_string())
                .unwrap_or_else(|| "null".to_string())
        )));
    }

    fn step_complete(&self, step_id: &str) {
        eprintln!("[{step_id}] complete");
        let _ = self.proxy.send_event(LauncherEvent::EvalScript(js_call(
            "stepComplete",
            &[step_id],
        )));
    }
}

fn main() -> AppResult<()> {
    let args: Vec<String> = std::env::args().collect();
    let paths = AppPaths::detect()?;

    if args.len() == 3 && args[1] == "--update" {
        let runtime = tokio::runtime::Runtime::new()?;
        runtime.block_on(update_upstream(&paths, &args[2]))?;
        println!("Update complete: open-notebook v{}", args[2]);
        println!("Restart the app to apply the update.");
        return Ok(());
    }

    if !acquire_single_instance_lock(&paths)? {
        return Ok(());
    }

    let event_loop = EventLoopBuilder::<LauncherEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let signal_stop = Arc::new(AtomicBool::new(false));
    spawn_signal_listener(proxy.clone(), signal_stop.clone());

    let window = build_window(&event_loop)?;
    let webview = create_webview(&window, proxy.clone())?;
    let runtime = tokio::runtime::Runtime::new()?;

    let mut active: Option<RunningState> = None;
    let mut startup_in_progress = true;
    let mut last_monitor = Instant::now();
    let mut splash_visible = true;
    let mut splash_ready = false;
    let mut pending_splash_scripts = Vec::new();

    spawn_startup(proxy.clone(), paths.clone());

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::WaitUntil(Instant::now() + MONITOR_INTERVAL);

        match event {
            Event::NewEvents(StartCause::Init) => {
                queue_splash_script(
                    &webview,
                    splash_visible,
                    splash_ready,
                    &mut pending_splash_scripts,
                    js_call("updateStatus", &["Checking dependencies..."]),
                );
            }
            Event::UserEvent(LauncherEvent::PageLoadFinished) => {
                if splash_visible {
                    splash_ready = true;
                    flush_splash_scripts(&webview, &mut pending_splash_scripts);
                }
            }
            Event::UserEvent(LauncherEvent::EvalScript(script)) => {
                queue_splash_script(
                    &webview,
                    splash_visible,
                    splash_ready,
                    &mut pending_splash_scripts,
                    script,
                );
            }
            Event::UserEvent(LauncherEvent::StartupFinished(result)) => {
                startup_in_progress = false;
                match result {
                    Ok(state) => {
                        splash_visible = false;
                        splash_ready = false;
                        pending_splash_scripts.clear();
                        if let Err(error) = webview.load_url(&state.frontend_url) {
                            show_failure(
                                &webview,
                                UiFailure::new("frontend", error.to_string(), ""),
                                &mut splash_visible,
                                &mut splash_ready,
                                &mut pending_splash_scripts,
                            );
                        } else {
                            active = Some(state);
                            last_monitor = Instant::now();
                        }
                    }
                    Err(failure) => show_failure(
                        &webview,
                        failure,
                        &mut splash_visible,
                        &mut splash_ready,
                        &mut pending_splash_scripts,
                    ),
                }
            }
            Event::UserEvent(LauncherEvent::RetryRequested) => {
                if startup_in_progress {
                    return;
                }

                if let Some(mut state) = active.take() {
                    let _ = runtime.block_on(shutdown_all(&mut state.children, &paths.lock_file));
                }

                load_splash(
                    &webview,
                    &mut splash_visible,
                    &mut splash_ready,
                    &mut pending_splash_scripts,
                );
                spawn_startup(proxy.clone(), paths.clone());
                startup_in_progress = true;
            }
            Event::UserEvent(LauncherEvent::QuitRequested) => {
                signal_stop.store(true, Ordering::Relaxed);
                if let Some(mut state) = active.take() {
                    let _ = runtime.block_on(shutdown_all(&mut state.children, &paths.lock_file));
                } else if paths.lock_file.exists() {
                    let _ = fs::remove_file(&paths.lock_file);
                }
                std::process::exit(0);
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                signal_stop.store(true, Ordering::Relaxed);
                if let Some(mut state) = active.take() {
                    let _ = runtime.block_on(shutdown_all(&mut state.children, &paths.lock_file));
                } else if paths.lock_file.exists() {
                    let _ = fs::remove_file(&paths.lock_file);
                }
                std::process::exit(0);
            }
            Event::MainEventsCleared => {
                if let Some(state) = active.as_mut() {
                    if last_monitor.elapsed() >= MONITOR_INTERVAL {
                        last_monitor = Instant::now();
                        match state.children.any_unexpected_exit() {
                            Ok(Some((service, status))) => {
                                let failure = UiFailure::new(
                                    service.step_id(),
                                    format!(
                                        "{} exited unexpectedly: {status}",
                                        service.display_name()
                                    ),
                                    read_log_tail(state.logs.path_for(service), 50)
                                        .unwrap_or_default(),
                                );
                                let _ = runtime
                                    .block_on(shutdown_all(&mut state.children, &paths.lock_file));
                                active = None;
                                show_failure(
                                    &webview,
                                    failure,
                                    &mut splash_visible,
                                    &mut splash_ready,
                                    &mut pending_splash_scripts,
                                );
                            }
                            Ok(None) => {}
                            Err(error) => {
                                show_failure(
                                    &webview,
                                    UiFailure::new("monitor", error.to_string(), ""),
                                    &mut splash_visible,
                                    &mut splash_ready,
                                    &mut pending_splash_scripts,
                                );
                                active = None;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    });
}

fn spawn_startup(proxy: EventLoopProxy<LauncherEvent>, paths: AppPaths) {
    thread::spawn(move || {
        let runtime = match tokio::runtime::Runtime::new() {
            Ok(runtime) => runtime,
            Err(error) => {
                let _ = proxy.send_event(LauncherEvent::StartupFinished(Err(UiFailure::new(
                    "startup",
                    error.to_string(),
                    "",
                ))));
                return;
            }
        };

        let sink = ProxyProgressSink {
            proxy: proxy.clone(),
        };
        let result = runtime.block_on(run_startup(paths, sink));
        let _ = proxy.send_event(LauncherEvent::StartupFinished(result));
    });
}

async fn run_startup(paths: AppPaths, sink: ProxyProgressSink) -> Result<RunningState, UiFailure> {
    ensure_bootstrap(&paths, &sink)
        .await
        .map_err(|error| UiFailure::from_error("bootstrap", error))?;

    let ports = allocate_ports().map_err(|error| UiFailure::new("ports", error.to_string(), ""))?;
    initialize_env_file(&source_env_example(&paths), &paths.env_file, ports.db)
        .map_err(|error| UiFailure::new("config", error.to_string(), ""))?;
    refresh_surreal_url(&paths.env_file, ports.db)
        .map_err(|error| UiFailure::new("config", error.to_string(), ""))?;

    let env_values = read_env_values(&paths.env_file)
        .map_err(|error| UiFailure::new("config", error.to_string(), ""))?;
    validate_encryption_key(&env_values).map_err(|_| {
        UiFailure::new(
            "config",
            format!(
                "Encryption key is missing or invalid. Please check {} and ensure OPEN_NOTEBOOK_ENCRYPTION_KEY is set to a secret value.",
                paths.env_file.display()
            ),
            "",
        )
    })?;

    let logs =
        prepare_log_files(&paths).map_err(|error| UiFailure::new("logs", error.to_string(), ""))?;
    let env = build_environment(&paths, &ports, &env_values)
        .map_err(|error| UiFailure::new("env", error.to_string(), ""))?;

    sink.update_status("Starting database...");
    let surrealdb = start_surrealdb(&paths, &ports, &env, &logs)
        .await
        .map_err(|error| gate_failure("surrealdb", &logs.surrealdb, error))?;
    sink.step_complete("surrealdb");

    sink.update_status("Starting API server and background worker...");
    let (api, worker) = start_api_and_worker(&paths, &ports, &env, &logs)
        .await
        .map_err(|error| {
            let message = error.to_string();
            if message.contains("worker exited") {
                gate_failure("worker", &logs.worker, error)
            } else {
                gate_failure("api", &logs.api, error)
            }
        })?;
    sink.step_complete("api");
    sink.step_complete("worker");

    sink.update_status("Starting frontend...");
    let frontend = start_frontend(&paths, &ports, &env, &logs)
        .await
        .map_err(|error| gate_failure("frontend", &logs.frontend, error))?;
    sink.step_complete("frontend");

    Ok(RunningState {
        children: ManagedChildren {
            surrealdb: Some(surrealdb),
            api: Some(api),
            worker: Some(worker),
            frontend: Some(frontend),
        },
        logs,
        frontend_url: format!("http://127.0.0.1:{}", ports.frontend),
    })
}

fn gate_failure(step_id: &str, log_path: &Path, error: Box<dyn Error + Send + Sync>) -> UiFailure {
    UiFailure::new(
        step_id,
        error.to_string(),
        read_log_tail(log_path, 50).unwrap_or_default(),
    )
}

fn show_failure(
    webview: &WebView,
    failure: UiFailure,
    splash_visible: &mut bool,
    splash_ready: &mut bool,
    pending_splash_scripts: &mut Vec<String>,
) {
    eprintln!("Startup failed [{}]: {}", failure.step_id, failure.message);
    if !failure.log_tail.trim().is_empty() {
        eprintln!("{}", failure.log_tail);
    }
    load_splash(
        webview,
        splash_visible,
        splash_ready,
        pending_splash_scripts,
    );
    queue_splash_script(
        webview,
        *splash_visible,
        *splash_ready,
        pending_splash_scripts,
        js_call(
            "showError",
            &[&failure.step_id, &failure.message, &failure.log_tail],
        ),
    );
}

fn js_call(name: &str, args: &[&str]) -> String {
    let args = args
        .iter()
        .map(|value| json_arg(value))
        .collect::<Vec<_>>()
        .join(", ");
    format!("window.{name}({args});")
}

fn json_arg(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

fn load_splash(
    webview: &WebView,
    splash_visible: &mut bool,
    splash_ready: &mut bool,
    pending_splash_scripts: &mut Vec<String>,
) {
    *splash_visible = true;
    *splash_ready = false;
    pending_splash_scripts.clear();
    let _ = webview.load_html(SPLASH_HTML);
}

fn queue_splash_script(
    webview: &WebView,
    splash_visible: bool,
    splash_ready: bool,
    pending_splash_scripts: &mut Vec<String>,
    script: String,
) {
    if !splash_visible {
        return;
    }

    if splash_ready {
        let _ = webview.evaluate_script(&script);
    } else {
        pending_splash_scripts.push(script);
    }
}

fn flush_splash_scripts(webview: &WebView, pending_splash_scripts: &mut Vec<String>) {
    for script in pending_splash_scripts.drain(..) {
        let _ = webview.evaluate_script(&script);
    }
}

fn status_step_id(message: &str) -> Option<&'static str> {
    if message.starts_with("Downloading Python") {
        Some("python-download")
    } else if message.starts_with("Downloading Open Notebook source") {
        Some("source-download")
    } else if message.starts_with("Installing Python dependencies") {
        Some("python-deps")
    } else if message.starts_with("Downloading Node.js") {
        Some("node-download")
    } else if message.starts_with("Installing frontend dependencies") {
        Some("node-deps")
    } else if message.starts_with("Building frontend") {
        Some("node-build")
    } else if message.starts_with("Downloading SurrealDB") {
        Some("surreal-download")
    } else if message.starts_with("Starting database") {
        Some("surrealdb")
    } else if message.starts_with("Starting API server and background worker") {
        Some("api")
    } else if message.starts_with("Starting frontend") {
        Some("frontend")
    } else {
        None
    }
}

fn build_window<T>(event_loop: &tao::event_loop::EventLoopWindowTarget<T>) -> AppResult<Window>
where
    T: 'static,
{
    let size = LogicalSize::new(1280.0, 800.0);
    let min_size = LogicalSize::new(800.0, 600.0);
    let mut builder = WindowBuilder::new()
        .with_title(APP_NAME)
        .with_inner_size(size)
        .with_min_inner_size(min_size)
        .with_resizable(true);

    if let Some(monitor) = event_loop.primary_monitor() {
        let scale = monitor.scale_factor();
        let monitor_size = monitor.size();
        let monitor_position = monitor.position();
        let width = (size.width * scale) as i32;
        let height = (size.height * scale) as i32;
        let x = monitor_position.x + ((monitor_size.width as i32 - width) / 2);
        let y = monitor_position.y + ((monitor_size.height as i32 - height) / 2);
        builder = builder.with_position(PhysicalPosition::new(x, y));
    }

    Ok(builder.build(event_loop)?)
}

fn create_webview(window: &Window, proxy: EventLoopProxy<LauncherEvent>) -> AppResult<WebView> {
    let ipc_proxy = proxy.clone();
    let navigation_builder = WebViewBuilder::new()
        .with_html(SPLASH_HTML)
        .with_devtools(cfg!(debug_assertions))
        .with_ipc_handler(move |request| {
            if let Ok(message) = serde_json::from_str::<IpcMessage>(request.body()) {
                let _ = match message.action.as_str() {
                    "retry" => ipc_proxy.send_event(LauncherEvent::RetryRequested),
                    "quit" => ipc_proxy.send_event(LauncherEvent::QuitRequested),
                    _ => Ok(()),
                };
            }
        })
        .with_on_page_load_handler(move |event, _url| {
            if matches!(event, PageLoadEvent::Finished) {
                let _ = proxy.send_event(LauncherEvent::PageLoadFinished);
            }
        })
        .with_navigation_handler(|url| allow_navigation(&url));

    #[cfg(target_os = "windows")]
    let navigation_builder = navigation_builder.with_default_context_menus(false);

    #[cfg(not(target_os = "linux"))]
    let webview = navigation_builder.build(window);

    #[cfg(target_os = "linux")]
    let webview = {
        let vbox = window
            .default_vbox()
            .ok_or_else(|| std::io::Error::other("failed to get GTK container from tao window"))?;
        navigation_builder.build_gtk(vbox)
    };

    match webview {
        Ok(webview) => Ok(webview),
        Err(error) => handle_webview_creation_error(error),
    }
}

fn allow_navigation(url: &str) -> bool {
    if matches!(url.chars().next(), Some('/' | '#' | '?')) {
        return true;
    }

    match Url::parse(url) {
        Ok(parsed) => match parsed.scheme() {
            "http" | "https" => {
                if matches!(parsed.host_str(), Some("127.0.0.1" | "localhost")) {
                    true
                } else {
                    let _ = open::that(url);
                    false
                }
            }
            _ => true,
        },
        Err(_) => {
            let _ = open::that(url);
            false
        }
    }
}

fn acquire_single_instance_lock(paths: &AppPaths) -> AppResult<bool> {
    fs::create_dir_all(&paths.app_data_dir)?;

    if paths.lock_file.exists() {
        let existing_pid = fs::read_to_string(&paths.lock_file)
            .ok()
            .and_then(|content| content.trim().parse::<u32>().ok());
        if let Some(pid) = existing_pid {
            if is_process_running(pid) {
                let _ = MessageDialog::new()
                    .set_title(APP_NAME)
                    .set_description("Open Notebook is already running.")
                    .set_level(MessageLevel::Info)
                    .set_buttons(MessageButtons::Ok)
                    .show();
                return Ok(false);
            }
        }
        let _ = fs::remove_file(&paths.lock_file);
    }

    fs::write(&paths.lock_file, std::process::id().to_string())?;
    Ok(true)
}

#[cfg(unix)]
fn is_process_running(pid: u32) -> bool {
    unsafe {
        let result = libc::kill(pid as i32, 0);
        result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

#[cfg(target_os = "windows")]
fn is_process_running(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(not(any(unix, target_os = "windows")))]
fn is_process_running(_pid: u32) -> bool {
    false
}

fn spawn_signal_listener(proxy: EventLoopProxy<LauncherEvent>, stop: Arc<AtomicBool>) {
    thread::spawn(move || {
        let runtime = match tokio::runtime::Runtime::new() {
            Ok(runtime) => runtime,
            Err(_) => return,
        };

        let _ = runtime.block_on(async {
            #[cfg(unix)]
            {
                use tokio::signal::unix::{SignalKind, signal};

                let mut term = signal(SignalKind::terminate())?;
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }

            #[cfg(not(unix))]
            {
                tokio::signal::ctrl_c().await?;
            }

            if !stop.load(Ordering::Relaxed) {
                let _ = proxy.send_event(LauncherEvent::QuitRequested);
            }

            Ok::<(), std::io::Error>(())
        });
    });
}

fn handle_webview_creation_error(error: wry::Error) -> AppResult<WebView> {
    #[cfg(target_os = "windows")]
    {
        let text = error.to_string();
        if text.to_ascii_lowercase().contains("webview2") {
            show_windows_webview2_error_dialog();
            return Err(std::io::Error::other(text).into());
        }
    }

    #[cfg(target_os = "linux")]
    {
        eprintln!(
            "Error: Failed to create webview. The WebKitGTK library is not installed.\n\nPlease install it with your package manager:\n  Ubuntu/Debian:  sudo apt install libwebkitgtk-6.0-dev\n  Fedora:         sudo dnf install webkitgtk6.0\n  Arch Linux:     sudo pacman -S webkit2gtk-4.1\n  openSUSE:       sudo zypper install libwebkit2gtk-4_1-0\n\nThen relaunch the application."
        );
    }

    Err(error.into())
}

#[cfg(target_os = "windows")]
fn show_windows_webview2_error_dialog() {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::PCWSTR;

    let title: Vec<u16> = "Open Notebook - Missing Dependency\0"
        .encode_utf16()
        .collect();
    let body: Vec<u16> = "Open Notebook Desktop requires Microsoft Edge WebView2.\n\nPlease download and install it from:\nhttps://developer.microsoft.com/en-us/microsoft-edge/webview2/\n\nAfter installation, relaunch the app.\0"
        .encode_utf16()
        .collect();

    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
fn show_windows_webview2_error_dialog() {}

impl ServiceId {
    fn step_id(self) -> &'static str {
        match self {
            Self::SurrealDb => "surrealdb",
            Self::Api => "api",
            Self::Worker => "worker",
            Self::Frontend => "frontend",
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::SurrealDb => "Database",
            Self::Api => "API server",
            Self::Worker => "Background worker",
            Self::Frontend => "Frontend",
        }
    }
}

impl ServiceLogPaths {
    fn path_for(&self, service: ServiceId) -> &Path {
        match service {
            ServiceId::SurrealDb => &self.surrealdb,
            ServiceId::Api => &self.api,
            ServiceId::Worker => &self.worker,
            ServiceId::Frontend => &self.frontend,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{allow_navigation, status_step_id};

    #[test]
    fn navigation_allows_internal_splash_and_local_app_urls() {
        assert!(allow_navigation("about:blank"));
        assert!(allow_navigation("data:text/html,<html></html>"));
        assert!(allow_navigation("http://127.0.0.1:3000"));
        assert!(allow_navigation("http://localhost:3000"));
        assert!(allow_navigation("/notebooks"));
        assert!(allow_navigation("?tab=settings"));
        assert!(allow_navigation("#credentials"));
    }

    #[test]
    fn status_messages_map_to_splash_steps() {
        assert_eq!(
            status_step_id("Installing frontend dependencies..."),
            Some("node-deps")
        );
        assert_eq!(
            status_step_id("Downloading SurrealDB..."),
            Some("surreal-download")
        );
        assert_eq!(status_step_id("Starting frontend..."), Some("frontend"));
        assert_eq!(
            status_step_id("Bootstrap complete. Starting services..."),
            None
        );
    }
}

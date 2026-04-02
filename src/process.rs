use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use reqwest::Client;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::bootstrap::{frontend_dir, node_bin, surreal_bin, uv_bin, venv_dir};
use crate::ports::AllocatedPorts;
use crate::{AppPaths, AppResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServiceId {
    SurrealDb,
    Api,
    Worker,
    Frontend,
}

#[derive(Debug, Clone)]
pub struct ServiceLogPaths {
    pub surrealdb: PathBuf,
    pub api: PathBuf,
    pub worker: PathBuf,
    pub frontend: PathBuf,
}

#[derive(Debug, Default)]
pub struct ManagedChildren {
    pub surrealdb: Option<Child>,
    pub api: Option<Child>,
    pub worker: Option<Child>,
    pub frontend: Option<Child>,
}

#[derive(Debug, Clone)]
pub struct RuntimeEnvironment {
    pub base: HashMap<String, String>,
    pub api: HashMap<String, String>,
    pub worker: HashMap<String, String>,
    pub frontend: HashMap<String, String>,
    pub surrealdb: HashMap<String, String>,
}

impl ServiceLogPaths {
    pub fn new(paths: &AppPaths) -> Self {
        Self {
            surrealdb: paths.logs_dir.join("surrealdb.log"),
            api: paths.logs_dir.join("api.log"),
            worker: paths.logs_dir.join("worker.log"),
            frontend: paths.logs_dir.join("frontend.log"),
        }
    }
}

impl ManagedChildren {
    pub fn any_unexpected_exit(&mut self) -> AppResult<Option<(ServiceId, ExitStatus)>> {
        for (service, child) in [
            (ServiceId::SurrealDb, self.surrealdb.as_mut()),
            (ServiceId::Api, self.api.as_mut()),
            (ServiceId::Worker, self.worker.as_mut()),
            (ServiceId::Frontend, self.frontend.as_mut()),
        ] {
            if let Some(child) = child {
                if let Some(status) = child.try_wait()? {
                    return Ok(Some((service, status)));
                }
            }
        }

        Ok(None)
    }
}

pub fn build_environment(
    paths: &AppPaths,
    ports: &AllocatedPorts,
    env_values: &HashMap<String, String>,
) -> AppResult<RuntimeEnvironment> {
    let mut base = HashMap::new();
    let original_paths: Vec<PathBuf> = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .collect();
    base.insert(
        "PATH".to_string(),
        std::env::join_paths(
            [venv_bin_dir(paths), node_bin_dir(paths), surreal_dir(paths)]
                .into_iter()
                .chain(original_paths.into_iter()),
        )?
        .to_string_lossy()
        .into_owned(),
    );

    if let Some(home) = dirs::home_dir() {
        base.insert("HOME".to_string(), home.to_string_lossy().into_owned());
    }
    let temp = std::env::temp_dir().to_string_lossy().into_owned();
    base.insert("TMPDIR".to_string(), temp.clone());
    base.insert("TEMP".to_string(), temp.clone());
    base.insert("TMP".to_string(), temp);

    let mut surrealdb = base.clone();
    surrealdb.extend(env_values.clone());
    surrealdb.insert(
        "SURREAL_PATH".to_string(),
        paths.surreal_data_dir.to_string_lossy().into_owned(),
    );

    let mut api = base.clone();
    api.extend(env_values.clone());
    apply_service_defaults(&mut api, ports);
    api.insert("API_HOST".to_string(), "127.0.0.1".to_string());
    api.insert("API_PORT".to_string(), ports.api.to_string());
    api.insert("API_RELOAD".to_string(), "false".to_string());

    let worker = api.clone();

    let mut frontend = base.clone();
    frontend.extend(env_values.clone());
    frontend.insert("NODE_ENV".to_string(), "production".to_string());
    frontend.insert("PORT".to_string(), ports.frontend.to_string());
    frontend.insert("HOSTNAME".to_string(), "127.0.0.1".to_string());
    frontend.insert(
        "API_URL".to_string(),
        format!("http://127.0.0.1:{}", ports.api),
    );
    frontend.insert(
        "INTERNAL_API_URL".to_string(),
        format!("http://127.0.0.1:{}", ports.api),
    );

    Ok(RuntimeEnvironment {
        base,
        api,
        worker,
        frontend,
        surrealdb,
    })
}

pub fn prepare_log_files(paths: &AppPaths) -> AppResult<ServiceLogPaths> {
    fs::create_dir_all(&paths.logs_dir)?;
    let logs = ServiceLogPaths::new(paths);

    for path in [&logs.surrealdb, &logs.api, &logs.worker, &logs.frontend] {
        truncate_log_if_needed(path)?;
        append_log_separator(path)?;
    }

    Ok(logs)
}

pub async fn start_surrealdb(
    paths: &AppPaths,
    ports: &AllocatedPorts,
    env: &RuntimeEnvironment,
    logs: &ServiceLogPaths,
) -> AppResult<Child> {
    let mut command = Command::new(surreal_bin(paths));
    command.args([
        "start",
        "--log",
        "info",
        "--user",
        "root",
        "--pass",
        "root",
        "--bind",
        &format!("127.0.0.1:{}", ports.db),
        &format!(
            "rocksdb:{}/mydatabase.db",
            paths.surreal_data_dir.to_string_lossy()
        ),
    ]);
    configure_command(
        &mut command,
        &paths.app_data_dir,
        &env.surrealdb,
        &logs.surrealdb,
    )?;
    let mut child = spawn_command(command)?;
    if let Err(error) = wait_for_tcp(("127.0.0.1", ports.db), Duration::from_secs(30)).await {
        let _ = terminate_child(&mut child);
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok(child)
}

pub async fn start_api_and_worker(
    paths: &AppPaths,
    ports: &AllocatedPorts,
    env: &RuntimeEnvironment,
    logs: &ServiceLogPaths,
) -> AppResult<(Child, Child)> {
    let mut api_command = Command::new(venv_python(paths));
    api_command.arg(paths.source_dir.join("run_api.py"));
    configure_command(&mut api_command, &paths.source_dir, &env.api, &logs.api)?;

    let mut worker_command = Command::new(uv_bin(paths));
    worker_command.args([
        "run",
        "surreal-commands-worker",
        "--import-modules",
        "commands",
    ]);
    configure_command(
        &mut worker_command,
        &paths.source_dir,
        &env.worker,
        &logs.worker,
    )?;

    let api_child = spawn_command(api_command)?;
    let mut worker_child = spawn_command(worker_command)?;
    if let Err(error) = wait_for_http_200(
        &format!("http://127.0.0.1:{}/health", ports.api),
        Duration::from_secs(30),
        Duration::from_secs(1),
    )
    .await
    {
        let _ = terminate_child(&mut worker_child);
        let _ = worker_child.kill();
        let _ = worker_child.wait();
        let mut api_child = api_child;
        let _ = terminate_child(&mut api_child);
        let _ = api_child.kill();
        let _ = api_child.wait();
        return Err(error);
    }

    if let Some(status) = worker_child.try_wait()? {
        return Err(std::io::Error::other(format!(
            "worker exited before FastAPI became healthy: {status}"
        ))
        .into());
    }

    Ok((api_child, worker_child))
}

pub async fn start_frontend(
    paths: &AppPaths,
    ports: &AllocatedPorts,
    env: &RuntimeEnvironment,
    logs: &ServiceLogPaths,
) -> AppResult<Child> {
    let mut command = Command::new(node_bin(paths));
    command.arg("start-server.js");
    configure_command(
        &mut command,
        &frontend_dir(paths),
        &env.frontend,
        &logs.frontend,
    )?;
    let mut child = spawn_command(command)?;
    if let Err(error) = wait_for_http_200(
        &format!("http://127.0.0.1:{}/", ports.frontend),
        Duration::from_secs(30),
        Duration::from_secs(1),
    )
    .await
    {
        let _ = terminate_child(&mut child);
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok(child)
}

pub async fn shutdown_all(children: &mut ManagedChildren, lock_file: &Path) -> AppResult<()> {
    shutdown_slot(&mut children.frontend, Duration::from_secs(5)).await?;
    shutdown_slot(&mut children.worker, Duration::from_secs(5)).await?;
    shutdown_slot(&mut children.api, Duration::from_secs(5)).await?;
    shutdown_slot(&mut children.surrealdb, Duration::from_secs(10)).await?;

    if lock_file.exists() {
        fs::remove_file(lock_file)?;
    }

    Ok(())
}

pub fn read_log_tail(path: &Path, lines: usize) -> AppResult<String> {
    if !path.exists() {
        return Ok(String::new());
    }
    Ok(tail_lines(&fs::read_to_string(path)?, lines))
}

fn apply_service_defaults(env: &mut HashMap<String, String>, ports: &AllocatedPorts) {
    env.insert(
        "SURREAL_URL".to_string(),
        format!("ws://127.0.0.1:{}/rpc", ports.db),
    );
    env.insert("SURREAL_USER".to_string(), "root".to_string());
    env.insert("SURREAL_PASSWORD".to_string(), "root".to_string());
    env.insert("SURREAL_NAMESPACE".to_string(), "open_notebook".to_string());
    env.insert("SURREAL_DATABASE".to_string(), "open_notebook".to_string());
}

fn configure_command(
    command: &mut Command,
    working_dir: &Path,
    env: &HashMap<String, String>,
    log_path: &Path,
) -> AppResult<()> {
    command.current_dir(working_dir);
    command.env_clear();
    command.envs(env.iter());

    let stdout = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    let stderr = stdout.try_clone()?;
    command.stdout(Stdio::from(stdout));
    command.stderr(Stdio::from(stderr));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;

        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                #[cfg(target_os = "linux")]
                {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as u64, 0, 0, 0) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }

    Ok(())
}

fn spawn_command(mut command: Command) -> AppResult<Child> {
    let child = command.spawn()?;

    #[cfg(target_os = "windows")]
    assign_job_object(&child)?;

    Ok(child)
}

async fn wait_for_tcp(address: (&str, u16), timeout: Duration) -> AppResult<()> {
    let deadline = Instant::now() + timeout;
    let socket: SocketAddr = format!("{}:{}", address.0, address.1).parse()?;

    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&socket, Duration::from_millis(250)).is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("timed out waiting for TCP service at {socket}"),
    )
    .into())
}

async fn wait_for_http_200(url: &str, timeout: Duration, interval: Duration) -> AppResult<()> {
    let client = Client::builder().build()?;
    let deadline = Instant::now() + timeout;

    while Instant::now() < deadline {
        if let Ok(response) = client.get(url).send().await {
            if response.status().is_success() {
                return Ok(());
            }
        }
        tokio::time::sleep(interval).await;
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("timed out waiting for HTTP 200 from {url}"),
    )
    .into())
}

async fn shutdown_slot(slot: &mut Option<Child>, timeout: Duration) -> AppResult<()> {
    let Some(child) = slot.as_mut() else {
        return Ok(());
    };

    terminate_child(child)?;
    let deadline = Instant::now() + timeout;

    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            child.kill()?;
            let _ = child.wait();
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    *slot = None;
    Ok(())
}

fn terminate_child(child: &mut Child) -> AppResult<()> {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        unsafe {
            if libc::kill(-pid, libc::SIGTERM) == -1 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error.into());
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        child.kill()?;
    }

    Ok(())
}

fn truncate_log_if_needed(path: &Path) -> AppResult<()> {
    const MAX_SIZE: u64 = 10 * 1024 * 1024;
    const KEEP_SIZE: u64 = 1024 * 1024;

    if !path.exists() {
        return Ok(());
    }

    let metadata = fs::metadata(path)?;
    if metadata.len() <= MAX_SIZE {
        return Ok(());
    }

    let mut file = OpenOptions::new().read(true).open(path)?;
    let start = metadata.len().saturating_sub(KEEP_SIZE);
    file.seek(SeekFrom::Start(start))?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer)?;
    drop(file);
    fs::write(path, buffer)?;
    Ok(())
}

fn append_log_separator(path: &Path) -> AppResult<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    let timestamp = OffsetDateTime::now_utc().format(&Rfc3339)?;
    writeln!(file, "════════════════════════════════════════")?;
    writeln!(file, "Launch: {timestamp}")?;
    writeln!(file, "════════════════════════════════════════")?;
    Ok(())
}

fn tail_lines(content: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

fn venv_bin_dir(paths: &AppPaths) -> PathBuf {
    if cfg!(target_os = "windows") {
        venv_dir(paths).join("Scripts")
    } else {
        venv_dir(paths).join("bin")
    }
}

fn node_bin_dir(paths: &AppPaths) -> PathBuf {
    node_bin(paths)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| paths.runtimes_dir.join("node"))
}

fn surreal_dir(paths: &AppPaths) -> PathBuf {
    surreal_bin(paths)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| paths.runtimes_dir.join("surreal"))
}

fn venv_python(paths: &AppPaths) -> PathBuf {
    if cfg!(target_os = "windows") {
        venv_dir(paths).join("Scripts/python.exe")
    } else {
        venv_dir(paths).join("bin/python3")
    }
}

#[cfg(target_os = "windows")]
fn assign_job_object(child: &Child) -> AppResult<()> {
    use std::mem::size_of;
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    static JOB: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let raw = *JOB.get_or_try_init(|| unsafe {
        let handle = CreateJobObjectW(None, None)?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation = JOBOBJECT_BASIC_LIMIT_INFORMATION {
            LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            ..Default::default()
        };
        SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )?;
        Ok::<isize, windows::core::Error>(handle.0)
    })?;
    let job = HANDLE(raw);
    let process = HANDLE(child.as_raw_handle() as isize);

    unsafe {
        AssignProcessToJobObject(job, process)?;
    }

    struct JobGuard(isize);
    impl Drop for JobGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(HANDLE(self.0));
            }
        }
    }

    static _JOB_GUARD: std::sync::OnceLock<JobGuard> = std::sync::OnceLock::new();
    let _ = _JOB_GUARD.set(JobGuard(raw));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use tempfile::tempdir;

    #[test]
    fn build_environment_applies_launcher_overrides() {
        let paths = AppPaths::from_base_dir("/tmp/open-notebook-desktop-tests");
        let ports = AllocatedPorts {
            db: 50100,
            api: 50101,
            frontend: 50102,
        };
        let mut env_values = HashMap::new();
        env_values.insert(
            "SURREAL_URL".to_string(),
            "ws://example.invalid/rpc".to_string(),
        );
        env_values.insert("OPENAI_API_KEY".to_string(), "test".to_string());

        let env = build_environment(&paths, &ports, &env_values).unwrap();

        assert_eq!(
            env.api.get("SURREAL_URL"),
            Some(&"ws://127.0.0.1:50100/rpc".to_string())
        );
        assert_eq!(env.api.get("API_PORT"), Some(&"50101".to_string()));
        assert_eq!(
            env.frontend.get("INTERNAL_API_URL"),
            Some(&"http://127.0.0.1:50101".to_string())
        );
        assert_eq!(
            env.frontend.get("API_URL"),
            Some(&"http://127.0.0.1:50101".to_string())
        );
        assert_eq!(env.api.get("OPENAI_API_KEY"), Some(&"test".to_string()));
    }

    #[test]
    fn truncate_log_if_needed_keeps_recent_tail() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("app.log");
        let oversized = "a".repeat(10 * 1024 * 1024 + 128);
        fs::write(&path, oversized).unwrap();

        truncate_log_if_needed(&path).unwrap();

        let metadata = fs::metadata(&path).unwrap();
        assert!(metadata.len() <= 1024 * 1024);
    }

    #[test]
    fn read_log_tail_returns_requested_lines() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("app.log");
        fs::write(&path, "one\ntwo\nthree\nfour\n").unwrap();

        let tail = read_log_tail(&path, 2).unwrap();
        assert_eq!(tail, "three\nfour");
    }
}

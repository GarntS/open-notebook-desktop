use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use futures_util::StreamExt;
use reqwest::header::CONTENT_LENGTH;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;

use crate::{
    APP_NAME, AppPaths, AppResult, EXPECTED_NODE_MAJOR, EXPECTED_PYTHON_MAJOR,
    EXPECTED_SURREAL_MAJOR, UPSTREAM_VERSION, VERSION_SCHEMA,
};

const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const PROGRESS_BYTES: u64 = 1_048_576;
const PYTHON_RELEASE_URL: &str =
    "https://api.github.com/repos/indygreg/python-build-standalone/releases/latest";
const SURREAL_RELEASES_URL: &str =
    "https://api.github.com/repos/surrealdb/surrealdb/releases?per_page=20";
const NODE_SHASUMS_URL: &str = "https://nodejs.org/dist/latest-v22.x/SHASUMS256.txt";

#[derive(Debug, Clone)]
pub struct BootstrapOutcome {
    pub performed_bootstrap: bool,
    pub versions: VersionManifest,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubRelease {
    tag_name: String,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Clone)]
struct ResolvedAsset {
    version: String,
    url: Url,
}

#[derive(Debug, Clone)]
struct SurrealAssetMatcher {
    platform_tokens: &'static [&'static str],
    arch_tokens: &'static [&'static str],
    extensions: &'static [&'static str],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepFailure {
    pub step_id: String,
    pub message: String,
    pub log_tail: String,
}

impl StepFailure {
    pub fn new(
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
}

impl std::fmt::Display for StepFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.log_tail.trim().is_empty() {
            write!(formatter, "{}: {}", self.step_id, self.message)
        } else {
            write!(
                formatter,
                "{}: {}\n{}",
                self.step_id, self.message, self.log_tail
            )
        }
    }
}

impl std::error::Error for StepFailure {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VersionManifest {
    pub schema: String,
    pub python: String,
    pub node: String,
    pub surreal: String,
    #[serde(rename = "open-notebook")]
    pub open_notebook: String,
}

impl VersionManifest {
    pub fn expected_major_versions() -> Self {
        Self {
            schema: VERSION_SCHEMA.to_string(),
            python: EXPECTED_PYTHON_MAJOR.to_string(),
            node: EXPECTED_NODE_MAJOR.to_string(),
            surreal: EXPECTED_SURREAL_MAJOR.to_string(),
            open_notebook: UPSTREAM_VERSION.to_string(),
        }
    }

    pub fn matches_expected_schema(&self) -> bool {
        self.schema == VERSION_SCHEMA
            && self.python.starts_with(EXPECTED_PYTHON_MAJOR)
            && self.node.starts_with(EXPECTED_NODE_MAJOR)
            && self.surreal.starts_with(EXPECTED_SURREAL_MAJOR)
            && self.open_notebook == UPSTREAM_VERSION
    }

    pub fn to_text(&self) -> String {
        format!(
            "schema: {}\npython: {}\nnode: {}\nsurreal: {}\nopen-notebook: {}\n",
            self.schema, self.python, self.node, self.surreal, self.open_notebook
        )
    }

    pub fn from_text(content: &str) -> AppResult<Self> {
        let mut schema = None;
        let mut python = None;
        let mut node = None;
        let mut surreal = None;
        let mut open_notebook = None;

        for line in content.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim().to_string();
            match key.trim() {
                "schema" => schema = Some(value),
                "python" => python = Some(value),
                "node" => node = Some(value),
                "surreal" => surreal = Some(value),
                "open-notebook" => open_notebook = Some(value),
                _ => {}
            }
        }

        Ok(Self {
            schema: schema
                .ok_or_else(|| std::io::Error::other("missing schema in version file"))?,
            python: python
                .ok_or_else(|| std::io::Error::other("missing python in version file"))?,
            node: node.ok_or_else(|| std::io::Error::other("missing node in version file"))?,
            surreal: surreal
                .ok_or_else(|| std::io::Error::other("missing surreal in version file"))?,
            open_notebook: open_notebook
                .ok_or_else(|| std::io::Error::other("missing open-notebook in version file"))?,
        })
    }
}

pub trait ProgressSink: Send + Sync {
    fn update_status(&self, _message: &str) {}
    fn update_progress(&self, _step_id: &str, _downloaded: u64, _total: Option<u64>) {}
    fn step_complete(&self, _step_id: &str) {}
}

#[derive(Debug, Default)]
pub struct NullProgressSink;

impl ProgressSink for NullProgressSink {}

#[derive(Debug, Clone)]
pub struct DownloadResult {
    pub archive_path: PathBuf,
    pub total_bytes: Option<u64>,
}

pub fn bootstrap_required(paths: &AppPaths) -> AppResult<bool> {
    if !paths.version_file.exists() {
        return Ok(true);
    }

    let manifest = read_version_manifest(&paths.version_file)?;
    Ok(!manifest.matches_expected_schema())
}

pub fn read_version_manifest(path: &Path) -> AppResult<VersionManifest> {
    let content = fs::read_to_string(path)?;
    VersionManifest::from_text(&content)
}

pub fn write_version_manifest(path: &Path, manifest: &VersionManifest) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, manifest.to_text())?;
    Ok(())
}

pub async fn fetch_content_length(client: &Client, url: &Url) -> AppResult<Option<u64>> {
    let response = client.head(url.clone()).send().await?;
    let Some(length) = response.headers().get(CONTENT_LENGTH) else {
        return Ok(None);
    };

    Ok(length
        .to_str()
        .ok()
        .and_then(|value| value.parse::<u64>().ok()))
}

pub async fn download_to_temp(
    client: &Client,
    url: &Url,
    target_path: &Path,
    step_id: &str,
    sink: &dyn ProgressSink,
) -> AppResult<DownloadResult> {
    if let Some(parent) = target_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let total_bytes = fetch_content_length(client, url).await?;
    let response = client.get(url.clone()).send().await?.error_for_status()?;
    let temp_path = with_suffix(target_path, "tmp");
    let mut file = File::create(&temp_path).await?;
    let mut stream = response.bytes_stream();
    let mut downloaded = 0u64;
    let mut last_report_bytes = 0u64;
    let mut last_report_time = Instant::now();

    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        downloaded += chunk.len() as u64;
        file.write_all(&chunk).await?;

        if downloaded - last_report_bytes >= PROGRESS_BYTES
            || last_report_time.elapsed() >= PROGRESS_INTERVAL
        {
            sink.update_progress(step_id, downloaded, total_bytes);
            last_report_bytes = downloaded;
            last_report_time = Instant::now();
        }
    }

    file.flush().await?;
    sink.update_progress(step_id, downloaded, total_bytes);

    Ok(DownloadResult {
        archive_path: temp_path,
        total_bytes,
    })
}

pub fn install_tar_gz(
    archive_path: &Path,
    target_dir: &Path,
    strip_first_component: bool,
) -> AppResult<()> {
    let extracting_dir = with_suffix(target_dir, "extracting");
    if extracting_dir.exists() {
        fs::remove_dir_all(&extracting_dir)?;
    }
    fs::create_dir_all(&extracting_dir)?;

    let archive_file = fs::File::open(archive_path)?;
    let reader = GzDecoder::new(archive_file);
    extract_tar(reader, &extracting_dir, strip_first_component)?;

    if target_dir.exists() {
        fs::remove_dir_all(target_dir)?;
    }
    fs::rename(&extracting_dir, target_dir)?;
    Ok(())
}

pub fn install_zip(
    archive_path: &Path,
    target_dir: &Path,
    strip_first_component: bool,
) -> AppResult<()> {
    let extracting_dir = with_suffix(target_dir, "extracting");
    if extracting_dir.exists() {
        fs::remove_dir_all(&extracting_dir)?;
    }
    fs::create_dir_all(&extracting_dir)?;

    let bytes = fs::read(archive_path)?;
    let reader = Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(reader)?;

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let entry_name = entry.name().to_string();
        let Some(relative_path) = normalize_archive_path(&entry_name, strip_first_component) else {
            continue;
        };
        let destination = extracting_dir.join(relative_path);

        if entry.is_dir() {
            fs::create_dir_all(&destination)?;
            continue;
        }

        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut out = fs::File::create(&destination)?;
        std::io::copy(&mut entry, &mut out)?;
    }

    if target_dir.exists() {
        fs::remove_dir_all(target_dir)?;
    }
    fs::rename(&extracting_dir, target_dir)?;
    Ok(())
}

pub async fn download_and_install_archive(
    client: &Client,
    url: &Url,
    target_dir: &Path,
    step_id: &str,
    sink: &dyn ProgressSink,
    archive_kind: ArchiveKind,
    strip_first_component: bool,
) -> AppResult<DownloadResult> {
    let target_archive = target_dir.with_extension(match archive_kind {
        ArchiveKind::TarGz => "tar.gz",
        ArchiveKind::Zip => "zip",
    });
    let result = download_to_temp(client, url, &target_archive, step_id, sink).await?;

    match archive_kind {
        ArchiveKind::TarGz => {
            install_tar_gz(&result.archive_path, target_dir, strip_first_component)?
        }
        ArchiveKind::Zip => install_zip(&result.archive_path, target_dir, strip_first_component)?,
    }

    let _ = fs::remove_file(&result.archive_path);
    sink.step_complete(step_id);
    Ok(result)
}

pub async fn ensure_bootstrap(
    paths: &AppPaths,
    sink: &dyn ProgressSink,
) -> AppResult<BootstrapOutcome> {
    fs::create_dir_all(&paths.app_data_dir)?;
    fs::create_dir_all(&paths.runtimes_dir)?;
    fs::create_dir_all(&paths.source_root)?;
    fs::create_dir_all(&paths.config_dir)?;
    fs::create_dir_all(&paths.logs_dir)?;
    fs::create_dir_all(&paths.notebook_data_dir)?;
    fs::create_dir_all(&paths.surreal_data_dir)?;

    if !bootstrap_required(paths)? {
        return Ok(BootstrapOutcome {
            performed_bootstrap: false,
            versions: read_version_manifest(&paths.version_file)?,
        });
    }

    let client = build_http_client()?;
    let python_version = ensure_python_runtime(&client, paths, sink).await?;
    let source_version = ensure_open_notebook_source(&client, paths, sink).await?;
    ensure_data_symlink(paths)?;
    ensure_python_dependencies(paths, sink)?;
    let node_version = ensure_node_runtime(&client, paths, sink).await?;
    ensure_node_dependencies(paths, sink)?;
    ensure_frontend_build(paths, sink)?;
    let surreal_version = ensure_surreal_runtime(&client, paths, sink).await?;

    let manifest = VersionManifest {
        schema: VERSION_SCHEMA.to_string(),
        python: python_version,
        node: node_version,
        surreal: surreal_version,
        open_notebook: source_version,
    };
    write_version_manifest(&paths.version_file, &manifest)?;
    sink.update_status("Bootstrap complete. Starting services...");

    Ok(BootstrapOutcome {
        performed_bootstrap: true,
        versions: manifest,
    })
}

pub async fn update_upstream(paths: &AppPaths, version: &str) -> AppResult<()> {
    if !paths.version_file.exists() {
        return Err(std::io::Error::other(
            "current installation is missing runtimes/.version; run the app normally first",
        )
        .into());
    }

    fs::create_dir_all(&paths.source_root)?;
    let client = build_http_client()?;
    let existing_manifest = read_version_manifest(&paths.version_file)?;
    let new_source_dir = paths
        .source_root
        .join(format!("open-notebook-{version}.tmp"));
    let backup_dir = paths.source_root.join("open-notebook.bak");
    let next_dir = paths.source_root.join("open-notebook");

    if backup_dir.exists() {
        fs::remove_dir_all(&backup_dir)?;
    }
    if new_source_dir.exists() {
        fs::remove_dir_all(&new_source_dir)?;
    }

    let update_result = async {
        download_open_notebook_version(&client, &new_source_dir, version, &NullProgressSink)
            .await?;

        if next_dir.exists() {
            fs::rename(&next_dir, &backup_dir)?;
        }
        fs::rename(&new_source_dir, &next_dir)?;
        ensure_data_symlink(paths)?;

        let source_dir = &paths.source_dir;
        let python_env = bootstrap_env(paths, &[python_bin_dir(paths)])?;
        let node_env = bootstrap_env(paths, &[node_bin_dir(paths)])?;

        run_command(
            "update-python-deps",
            &uv_bin(paths),
            &uv_sync_args(source_dir),
            source_dir,
            &python_env,
        )?;

        let npm_cli = npm_cli_path(paths)?;
        run_command(
            "update-node-deps",
            &node_bin(paths),
            &[
                npm_cli.display().to_string(),
                "ci".to_string(),
                "--prefix".to_string(),
                frontend_dir(paths).display().to_string(),
            ],
            source_dir,
            &node_env,
        )?;

        let next_output = frontend_dir(paths).join(".next");
        if next_output.exists() {
            fs::remove_dir_all(next_output)?;
        }

        write_version_manifest(
            &paths.version_file,
            &VersionManifest {
                open_notebook: version.to_string(),
                ..existing_manifest
            },
        )?;

        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    }
    .await;

    match update_result {
        Ok(()) => {
            if backup_dir.exists() {
                fs::remove_dir_all(backup_dir)?;
            }
            Ok(())
        }
        Err(error) => {
            if next_dir.exists() && backup_dir.exists() {
                let _ = fs::remove_dir_all(&next_dir);
                let _ = fs::rename(&backup_dir, &next_dir);
            }
            if new_source_dir.exists() {
                let _ = fs::remove_dir_all(&new_source_dir);
            }
            Err(error)
        }
    }
}

pub fn source_env_example(paths: &AppPaths) -> PathBuf {
    paths.source_dir.join(".env.example")
}

pub fn python_runtime_dir(paths: &AppPaths) -> PathBuf {
    paths.runtimes_dir.join("python")
}

pub fn node_runtime_dir(paths: &AppPaths) -> PathBuf {
    paths.runtimes_dir.join("node")
}

pub fn surreal_runtime_dir(paths: &AppPaths) -> PathBuf {
    paths.runtimes_dir.join("surreal")
}

pub fn expected_runtime_message() -> String {
    format!(
        "{APP_NAME} expects Python {EXPECTED_PYTHON_MAJOR}.x, Node.js {EXPECTED_NODE_MAJOR}.x, SurrealDB {EXPECTED_SURREAL_MAJOR}.x, and Open Notebook v{UPSTREAM_VERSION}"
    )
}

pub fn python_bin(paths: &AppPaths) -> PathBuf {
    if cfg!(target_os = "windows") {
        python_runtime_dir(paths).join("python.exe")
    } else {
        python_runtime_dir(paths).join("bin/python3")
    }
}

pub fn uv_bin(paths: &AppPaths) -> PathBuf {
    if cfg!(target_os = "windows") {
        python_runtime_dir(paths).join("Scripts/uv.exe")
    } else {
        python_runtime_dir(paths).join("bin/uv")
    }
}

pub fn node_bin(paths: &AppPaths) -> PathBuf {
    if cfg!(target_os = "windows") {
        node_runtime_dir(paths).join("node.exe")
    } else {
        node_runtime_dir(paths).join("bin/node")
    }
}

pub fn surreal_bin(paths: &AppPaths) -> PathBuf {
    if cfg!(target_os = "windows") {
        surreal_runtime_dir(paths).join("surreal.exe")
    } else {
        surreal_runtime_dir(paths).join("surreal")
    }
}

pub fn venv_dir(paths: &AppPaths) -> PathBuf {
    paths.source_dir.join(".venv")
}

pub fn venv_python_bin(paths: &AppPaths) -> PathBuf {
    if cfg!(target_os = "windows") {
        venv_dir(paths).join("Scripts/python.exe")
    } else {
        venv_dir(paths).join("bin/python3")
    }
}

pub fn frontend_dir(paths: &AppPaths) -> PathBuf {
    paths.source_dir.join("frontend")
}

pub fn frontend_node_modules(paths: &AppPaths) -> PathBuf {
    frontend_dir(paths).join("node_modules")
}

pub fn frontend_server_js(paths: &AppPaths) -> PathBuf {
    frontend_dir(paths).join(".next/standalone/server.js")
}

pub fn frontend_standalone_dir(paths: &AppPaths) -> PathBuf {
    frontend_dir(paths).join(".next/standalone")
}

pub fn frontend_static_dir(paths: &AppPaths) -> PathBuf {
    frontend_dir(paths).join(".next/static")
}

pub fn frontend_standalone_static_dir(paths: &AppPaths) -> PathBuf {
    frontend_standalone_dir(paths).join(".next/static")
}

fn npm_cli_path(paths: &AppPaths) -> AppResult<PathBuf> {
    let candidates = if cfg!(target_os = "windows") {
        vec![
            node_runtime_dir(paths).join("node_modules/npm/bin/npm-cli.js"),
            node_runtime_dir(paths).join("lib/node_modules/npm/bin/npm-cli.js"),
        ]
    } else {
        vec![
            node_runtime_dir(paths).join("lib/node_modules/npm/bin/npm-cli.js"),
            node_runtime_dir(paths).join("node_modules/npm/bin/npm-cli.js"),
        ]
    };

    candidates
        .into_iter()
        .find(|path| path.exists())
        .ok_or_else(|| {
            StepFailure::new(
                "node-deps",
                format!(
                    "unable to locate npm-cli.js under {}",
                    node_runtime_dir(paths).display()
                ),
                "",
            )
            .into()
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    TarGz,
    Zip,
}

fn extract_tar<R: Read>(
    reader: R,
    destination: &Path,
    strip_first_component: bool,
) -> AppResult<()> {
    let mut archive = tar::Archive::new(reader);

    for entry in archive.entries()? {
        let mut entry = entry?;
        let entry_path = entry.path()?;
        let Some(relative_path) =
            normalize_components(entry_path.components(), strip_first_component)
        else {
            continue;
        };
        let output_path = destination.join(relative_path);

        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent)?;
        }

        entry.unpack(output_path)?;
    }

    Ok(())
}

fn normalize_archive_path(path: &str, strip_first_component: bool) -> Option<PathBuf> {
    normalize_components(Path::new(path).components(), strip_first_component)
}

fn normalize_components<'a>(
    components: impl IntoIterator<Item = Component<'a>>,
    strip_first_component: bool,
) -> Option<PathBuf> {
    let mut path = PathBuf::new();

    for (index, component) in components.into_iter().enumerate() {
        if strip_first_component && index == 0 {
            continue;
        }

        match component {
            Component::Normal(segment) => path.push(segment),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }

    if path.as_os_str().is_empty() {
        None
    } else {
        Some(path)
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let path_str = path.as_os_str().to_string_lossy();
    PathBuf::from(format!("{path_str}.{suffix}"))
}

fn build_http_client() -> AppResult<Client> {
    Ok(Client::builder()
        .user_agent(format!(
            "open-notebook-desktop/{}",
            env!("CARGO_PKG_VERSION")
        ))
        .build()?)
}

async fn ensure_python_runtime(
    client: &Client,
    paths: &AppPaths,
    sink: &dyn ProgressSink,
) -> AppResult<String> {
    let python = python_bin(paths);
    if python.exists() {
        return detect_python_version(paths).or_else(|_| Ok(EXPECTED_PYTHON_MAJOR.to_string()));
    }

    sink.update_status("Downloading Python 3.12...");
    let release = client
        .get(PYTHON_RELEASE_URL)
        .send()
        .await?
        .error_for_status()?
        .json::<GithubRelease>()
        .await?;
    let asset = select_python_asset(&release)?;
    let archive_kind = if asset.url.path().ends_with(".zip") {
        ArchiveKind::Zip
    } else {
        ArchiveKind::TarGz
    };

    download_and_install_archive(
        client,
        &asset.url,
        &python_runtime_dir(paths),
        "python-download",
        sink,
        archive_kind,
        true,
    )
    .await?;
    Ok(asset.version)
}

async fn ensure_open_notebook_source(
    client: &Client,
    paths: &AppPaths,
    sink: &dyn ProgressSink,
) -> AppResult<String> {
    let pyproject = paths.source_dir.join("pyproject.toml");
    let run_api = paths.source_dir.join("run_api.py");
    if pyproject.exists() && run_api.exists() {
        return Ok(UPSTREAM_VERSION.to_string());
    }

    sink.update_status(&format!("Downloading Open Notebook {UPSTREAM_VERSION}..."));
    download_open_notebook_version(client, &paths.source_dir, UPSTREAM_VERSION, sink).await?;

    if !pyproject.exists() || !run_api.exists() {
        return Err(std::io::Error::other(
            "open-notebook source extraction did not produce pyproject.toml and run_api.py",
        )
        .into());
    }

    Ok(UPSTREAM_VERSION.to_string())
}

fn ensure_data_symlink(paths: &AppPaths) -> AppResult<()> {
    fs::create_dir_all(&paths.notebook_data_dir)?;
    let link_path = paths.source_dir.join("data");

    if !link_path.exists() {
        return create_directory_link(&paths.notebook_data_dir, &link_path);
    }

    let metadata = fs::symlink_metadata(&link_path)?;
    if metadata.file_type().is_symlink() {
        if let Ok(existing_target) = fs::read_link(&link_path) {
            if existing_target == paths.notebook_data_dir {
                return Ok(());
            }
        }
        fs::remove_file(&link_path)?;
        return create_directory_link(&paths.notebook_data_dir, &link_path);
    }

    if metadata.is_dir() {
        move_directory_contents(&link_path, &paths.notebook_data_dir)?;
        fs::remove_dir_all(&link_path)?;
        return create_directory_link(&paths.notebook_data_dir, &link_path);
    }

    Err(std::io::Error::other("source data path exists but is not a directory").into())
}

fn ensure_python_dependencies(paths: &AppPaths, sink: &dyn ProgressSink) -> AppResult<()> {
    if venv_python_bin(paths).exists() {
        return Ok(());
    }

    sink.update_status("Installing Python dependencies (this may take a minute)...");
    let env = bootstrap_env(paths, &[python_bin_dir(paths)])?;
    let python = python_bin(paths);
    let source_dir = &paths.source_dir;

    run_command(
        "python-deps",
        &python,
        &install_uv_args(),
        source_dir,
        &env,
    )?;
    run_command(
        "python-deps",
        &python,
        &python_uv_sync_args(source_dir),
        source_dir,
        &env,
    )?;
    sink.step_complete("python-deps");
    Ok(())
}

fn install_uv_args() -> Vec<String> {
    vec![
        "-m".to_string(),
        "pip".to_string(),
        "install".to_string(),
        "--quiet".to_string(),
        "uv".to_string(),
    ]
}

fn python_uv_sync_args(source_dir: &Path) -> Vec<String> {
    let mut args = vec!["-m".to_string(), "uv".to_string()];
    args.extend(uv_sync_args(source_dir));
    args
}

fn uv_sync_args(source_dir: &Path) -> Vec<String> {
    vec![
        "sync".to_string(),
        "--directory".to_string(),
        source_dir.display().to_string(),
    ]
}

async fn ensure_node_runtime(
    client: &Client,
    paths: &AppPaths,
    sink: &dyn ProgressSink,
) -> AppResult<String> {
    let node = node_bin(paths);
    if node.exists() {
        return detect_node_version(paths).or_else(|_| Ok(EXPECTED_NODE_MAJOR.to_string()));
    }

    sink.update_status("Downloading Node.js 22...");
    let shasums = client
        .get(NODE_SHASUMS_URL)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let asset = select_node_asset(&shasums)?;

    download_and_install_archive(
        client,
        &asset.url,
        &node_runtime_dir(paths),
        "node-download",
        sink,
        asset_archive_kind(&asset.url),
        true,
    )
    .await?;
    Ok(asset.version)
}

fn ensure_node_dependencies(paths: &AppPaths, sink: &dyn ProgressSink) -> AppResult<()> {
    if frontend_node_modules(paths).exists() {
        return Ok(());
    }

    sink.update_status("Installing frontend dependencies...");
    let env = bootstrap_env(paths, &[node_bin_dir(paths)])?;
    let node = node_bin(paths);
    let npm_cli = npm_cli_path(paths)?;
    let frontend = frontend_dir(paths);
    run_command(
        "node-deps",
        &node,
        &[
            npm_cli.display().to_string(),
            "ci".to_string(),
            "--prefix".to_string(),
            frontend.display().to_string(),
        ],
        &paths.source_dir,
        &env,
    )?;
    sink.step_complete("node-deps");
    Ok(())
}

fn ensure_frontend_build(paths: &AppPaths, sink: &dyn ProgressSink) -> AppResult<()> {
    if frontend_server_js(paths).exists() {
        stage_frontend_standalone_assets(paths)?;
        return Ok(());
    }

    sink.update_status("Building frontend (first run only, ~5 minutes)...");
    let mut env = bootstrap_env(paths, &[node_bin_dir(paths)])?;
    env.insert("NODE_ENV".to_string(), "production".to_string());
    let node = node_bin(paths);
    let next_cli = frontend_dir(paths).join("node_modules/next/dist/bin/next");

    run_command(
        "node-build",
        &node,
        &[next_cli.display().to_string(), "build".to_string()],
        &frontend_dir(paths),
        &env,
    )?;

    if !frontend_server_js(paths).exists() {
        return Err(std::io::Error::other(
            "frontend build finished without producing .next/standalone/server.js",
        )
        .into());
    }

    stage_frontend_standalone_assets(paths)?;
    sink.step_complete("node-build");
    Ok(())
}

fn stage_frontend_standalone_assets(paths: &AppPaths) -> AppResult<()> {
    let static_dir = frontend_static_dir(paths);
    if !static_dir.exists() {
        return Err(std::io::Error::other(
            "frontend build finished without producing .next/static assets",
        )
        .into());
    }

    link_directory(&static_dir, &frontend_standalone_static_dir(paths))?;

    let public_dir = frontend_dir(paths).join("public");
    if public_dir.exists() {
        link_directory(&public_dir, &frontend_standalone_dir(paths).join("public"))?;
    }

    Ok(())
}

fn link_directory(target: &Path, link_path: &Path) -> AppResult<()> {
    remove_link_or_directory(link_path)?;
    if let Some(parent) = link_path.parent() {
        fs::create_dir_all(parent)?;
    }
    create_directory_link(target, link_path)
}

fn remove_link_or_directory(path: &Path) -> AppResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            fs::remove_file(path).or_else(|_| fs::remove_dir(path))?;
        }
        Ok(meta) if meta.is_dir() => {
            fs::remove_dir_all(path)?;
        }
        Ok(_) => {
            fs::remove_file(path)?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

async fn ensure_surreal_runtime(
    client: &Client,
    paths: &AppPaths,
    sink: &dyn ProgressSink,
) -> AppResult<String> {
    let surreal = surreal_bin(paths);
    if surreal.exists() {
        return detect_surreal_version(paths).or_else(|_| Ok(EXPECTED_SURREAL_MAJOR.to_string()));
    }

    sink.update_status("Downloading SurrealDB...");
    let releases = client
        .get(SURREAL_RELEASES_URL)
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<GithubRelease>>()
        .await?;
    let asset = select_surreal_asset(&releases)?;

    if cfg!(target_os = "windows") && asset.url.path().ends_with(".exe") {
        let target_file = surreal_runtime_dir(paths).join("surreal.exe");
        download_executable(client, &asset.url, &target_file, "surreal-download", sink).await?;
    } else {
        download_and_install_archive(
            client,
            &asset.url,
            &surreal_runtime_dir(paths),
            "surreal-download",
            sink,
            ArchiveKind::TarGz,
            false,
        )
        .await?;
        set_executable_if_needed(&surreal)?;
    }

    Ok(asset.version)
}

async fn download_executable(
    client: &Client,
    url: &Url,
    target_path: &Path,
    step_id: &str,
    sink: &dyn ProgressSink,
) -> AppResult<()> {
    let result = download_to_temp(client, url, target_path, step_id, sink).await?;
    let extracting_dir = with_suffix(target_path, "extracting");
    if extracting_dir.exists() {
        fs::remove_dir_all(&extracting_dir)?;
    }
    fs::create_dir_all(&extracting_dir)?;

    let temp_output = extracting_dir.join(
        target_path
            .file_name()
            .ok_or_else(|| std::io::Error::other("missing executable file name"))?,
    );
    fs::copy(&result.archive_path, &temp_output)?;

    if let Some(parent) = target_path.parent() {
        fs::create_dir_all(parent)?;
    }
    if target_path.exists() {
        fs::remove_file(target_path)?;
    }
    fs::rename(&temp_output, target_path)?;
    fs::remove_dir_all(&extracting_dir)?;
    let _ = fs::remove_file(&result.archive_path);
    sink.step_complete(step_id);
    Ok(())
}

fn select_python_asset(release: &GithubRelease) -> AppResult<ResolvedAsset> {
    let suffix = python_asset_suffix()?;
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name.contains("cpython-3.12") && asset.name.contains(&suffix))
        .ok_or_else(|| std::io::Error::other(format!("no Python asset matched {suffix}")))?;
    let version = asset
        .name
        .strip_prefix("cpython-")
        .and_then(|rest| rest.split_once(&suffix).map(|(version, _)| version))
        .map(|version| version.trim_end_matches('-').replace('+', "-"))
        .unwrap_or_else(|| release.tag_name.trim_start_matches('v').to_string());

    Ok(ResolvedAsset {
        version,
        url: Url::parse(&asset.browser_download_url)?,
    })
}

fn select_node_asset(shasums: &str) -> AppResult<ResolvedAsset> {
    let target_suffix = node_asset_suffix()?;
    let line = shasums
        .lines()
        .find(|line| line.ends_with(&target_suffix))
        .ok_or_else(|| {
            std::io::Error::other(format!("no Node.js asset matched {target_suffix}"))
        })?;
    let filename = line
        .split_whitespace()
        .last()
        .ok_or_else(|| std::io::Error::other("invalid SHASUMS256 line"))?;
    let version = filename
        .strip_prefix("node-v")
        .and_then(|rest| rest.split_once('-').map(|(version, _)| version))
        .ok_or_else(|| std::io::Error::other("failed to parse Node.js version"))?;
    let url = Url::parse(&format!("https://nodejs.org/dist/latest-v22.x/{filename}"))?;

    Ok(ResolvedAsset {
        version: version.to_string(),
        url,
    })
}

fn select_surreal_asset(releases: &[GithubRelease]) -> AppResult<ResolvedAsset> {
    let matcher = surreal_asset_matcher()?;
    let release = releases
        .iter()
        .find(|release| release.tag_name.starts_with('v') && release.tag_name.starts_with("v2."))
        .ok_or_else(|| std::io::Error::other("no SurrealDB v2 release found"))?;
    let asset = release
        .assets
        .iter()
        .find(|asset| surreal_asset_matches(&asset.name, &matcher))
        .ok_or_else(|| {
            std::io::Error::other(format!(
                "no SurrealDB asset matched {}",
                surreal_asset_hint(&matcher)
            ))
        })?;

    Ok(ResolvedAsset {
        version: release.tag_name.trim_start_matches('v').to_string(),
        url: Url::parse(&asset.browser_download_url)?,
    })
}

fn python_asset_suffix() -> AppResult<String> {
    Ok(match (env::consts::OS, env::consts::ARCH) {
        ("macos", "aarch64") => "-aarch64-apple-darwin-install_only_stripped.tar.gz",
        ("macos", "x86_64") => "-x86_64-apple-darwin-install_only_stripped.tar.gz",
        ("linux", "x86_64") => "-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz",
        ("linux", "aarch64") => "-aarch64-unknown-linux-gnu-install_only_stripped.tar.gz",
        ("windows", "x86_64") => "-x86_64-pc-windows-msvc-install_only_stripped.zip",
        ("windows", "aarch64") => "-aarch64-pc-windows-msvc-install_only_stripped.zip",
        (os, arch) => {
            return Err(std::io::Error::other(format!(
                "unsupported platform for Python runtime download: {os}/{arch}"
            ))
            .into());
        }
    }
    .to_string())
}

fn node_asset_suffix() -> AppResult<String> {
    Ok(match (env::consts::OS, env::consts::ARCH) {
        ("macos", "aarch64") => "-darwin-arm64.tar.gz",
        ("macos", "x86_64") => "-darwin-x64.tar.gz",
        ("linux", "x86_64") => "-linux-x64.tar.gz",
        ("linux", "aarch64") => "-linux-arm64.tar.gz",
        ("windows", "x86_64") => "-win-x64.zip",
        ("windows", "aarch64") => "-win-arm64.zip",
        (os, arch) => {
            return Err(std::io::Error::other(format!(
                "unsupported platform for Node.js download: {os}/{arch}"
            ))
            .into());
        }
    }
    .to_string())
}

fn surreal_asset_matcher() -> AppResult<SurrealAssetMatcher> {
    surreal_asset_matcher_for(env::consts::OS, env::consts::ARCH)
}

fn surreal_asset_matcher_for(os: &str, arch: &str) -> AppResult<SurrealAssetMatcher> {
    match (os, arch) {
        ("macos", "aarch64") => Ok(SurrealAssetMatcher {
            platform_tokens: &["darwin", "apple-darwin", "macos"],
            arch_tokens: &["arm64", "aarch64"],
            extensions: &[".tgz", ".tar.gz"],
        }),
        ("macos", "x86_64") => Ok(SurrealAssetMatcher {
            platform_tokens: &["darwin", "apple-darwin", "macos"],
            arch_tokens: &["amd64", "x86_64", "x64"],
            extensions: &[".tgz", ".tar.gz"],
        }),
        ("linux", "x86_64") => Ok(SurrealAssetMatcher {
            platform_tokens: &["linux", "unknown-linux-gnu"],
            arch_tokens: &["amd64", "x86_64", "x64"],
            extensions: &[".tgz", ".tar.gz"],
        }),
        ("linux", "aarch64") => Ok(SurrealAssetMatcher {
            platform_tokens: &["linux", "unknown-linux-gnu"],
            arch_tokens: &["arm64", "aarch64"],
            extensions: &[".tgz", ".tar.gz"],
        }),
        ("windows", "x86_64") => Ok(SurrealAssetMatcher {
            platform_tokens: &["windows", "win"],
            arch_tokens: &["amd64", "x86_64", "x64"],
            extensions: &[".exe"],
        }),
        ("windows", "aarch64") => Ok(SurrealAssetMatcher {
            platform_tokens: &["windows", "win"],
            arch_tokens: &["arm64", "aarch64"],
            extensions: &[".exe"],
        }),
        _ => Err(std::io::Error::other(format!(
            "unsupported platform for SurrealDB download: {os}/{arch}"
        ))
        .into()),
    }
}

fn surreal_asset_matches(name: &str, matcher: &SurrealAssetMatcher) -> bool {
    let normalized = name.to_ascii_lowercase();
    normalized.starts_with("surreal")
        && matcher
            .platform_tokens
            .iter()
            .any(|token| normalized.contains(token))
        && matcher
            .arch_tokens
            .iter()
            .any(|token| normalized.contains(token))
        && matcher
            .extensions
            .iter()
            .any(|extension| normalized.ends_with(extension))
}

fn surreal_asset_hint(matcher: &SurrealAssetMatcher) -> String {
    format!(
        "platform [{}], arch [{}], extension [{}]",
        matcher.platform_tokens.join("|"),
        matcher.arch_tokens.join("|"),
        matcher.extensions.join("|")
    )
}

fn asset_archive_kind(url: &Url) -> ArchiveKind {
    if url.path().ends_with(".zip") {
        ArchiveKind::Zip
    } else {
        ArchiveKind::TarGz
    }
}

fn bootstrap_env(paths: &AppPaths, extra_bins: &[PathBuf]) -> AppResult<HashMap<String, String>> {
    let mut env_map = HashMap::new();
    let mut path_entries = extra_bins.to_vec();

    if let Some(current_path) = env::var_os("PATH") {
        path_entries.extend(env::split_paths(&current_path));
    }

    env_map.insert(
        "PATH".to_string(),
        env::join_paths(path_entries)?
            .to_string_lossy()
            .into_owned(),
    );
    if let Some(home) = dirs::home_dir() {
        env_map.insert("HOME".to_string(), home.to_string_lossy().into_owned());
    }
    let temp = env::temp_dir().to_string_lossy().into_owned();
    env_map.insert("TMPDIR".to_string(), temp.clone());
    env_map.insert("TEMP".to_string(), temp.clone());
    env_map.insert("TMP".to_string(), temp);
    env_map.insert(
        "OPEN_NOTEBOOK_DESKTOP_APP_DATA".to_string(),
        paths.app_data_dir.to_string_lossy().into_owned(),
    );

    Ok(env_map)
}

fn python_bin_dir(paths: &AppPaths) -> PathBuf {
    python_bin(paths)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| python_runtime_dir(paths))
}

fn node_bin_dir(paths: &AppPaths) -> PathBuf {
    node_bin(paths)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| node_runtime_dir(paths))
}

fn run_command(
    step_id: &'static str,
    program: &Path,
    args: &[String],
    working_dir: &Path,
    env_map: &HashMap<String, String>,
) -> AppResult<()> {
    eprintln!(
        "[{step_id}] running: {} {}",
        program.display(),
        args.join(" ")
    );
    let mut command = Command::new(program);
    command.current_dir(working_dir);
    command.env_clear();
    command.args(args);
    command.envs(env_map.iter());

    let output = command.output()?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = if stderr.trim().is_empty() {
        stdout.to_string()
    } else if stdout.trim().is_empty() {
        stderr.to_string()
    } else {
        format!("{stdout}\n{stderr}")
    };

    if output.status.success() {
        if !combined.trim().is_empty() {
            eprintln!("[{step_id}] output:\n{combined}");
        }
        return Ok(());
    }

    let failure = StepFailure::new(
        step_id,
        format!(
            "command failed with exit status {}",
            output
                .status
                .code()
                .map(|code| code.to_string())
                .unwrap_or_else(|| "terminated by signal".to_string())
        ),
        tail_lines(&combined, 50),
    );

    Err(failure.into())
}

fn tail_lines(content: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

fn detect_python_version(paths: &AppPaths) -> AppResult<String> {
    let output = Command::new(python_bin(paths))
        .args(["--version"])
        .output()?;
    let version_text = String::from_utf8_lossy(if output.stdout.is_empty() {
        &output.stderr
    } else {
        &output.stdout
    });
    Ok(version_text
        .trim()
        .strip_prefix("Python ")
        .unwrap_or(version_text.trim())
        .to_string())
}

fn detect_node_version(paths: &AppPaths) -> AppResult<String> {
    let output = Command::new(node_bin(paths)).arg("--version").output()?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim()
        .trim_start_matches('v')
        .to_string())
}

fn detect_surreal_version(paths: &AppPaths) -> AppResult<String> {
    let output = Command::new(surreal_bin(paths)).arg("version").output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .split_whitespace()
        .find(|part| {
            part.starts_with('v') || part.chars().next().is_some_and(|ch| ch.is_ascii_digit())
        })
        .unwrap_or(EXPECTED_SURREAL_MAJOR)
        .trim_start_matches('v')
        .to_string())
}

fn move_directory_contents(source: &Path, destination: &Path) -> AppResult<()> {
    fs::create_dir_all(destination)?;

    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());

        if destination_path.exists() {
            if source_path.is_dir() && destination_path.is_dir() {
                move_directory_contents(&source_path, &destination_path)?;
                fs::remove_dir_all(&source_path)?;
            } else {
                fs::remove_file(&destination_path)?;
                fs::rename(&source_path, &destination_path)?;
            }
        } else {
            fs::rename(&source_path, &destination_path)?;
        }
    }

    Ok(())
}

#[cfg(unix)]
fn create_directory_link(target: &Path, link: &Path) -> AppResult<()> {
    std::os::unix::fs::symlink(target, link)?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn create_directory_link(target: &Path, link: &Path) -> AppResult<()> {
    if let Err(error) = std::os::windows::fs::symlink_dir(target, link) {
        junction::create(target, link).map_err(|junction_error| {
            StepFailure::new(
                "source-download",
                format!(
                    "failed to create data symlink or directory junction: {error}; {junction_error}"
                ),
                "",
            )
        })?;
    }
    Ok(())
}

#[cfg(not(any(unix, target_os = "windows")))]
fn create_directory_link(_target: &Path, _link: &Path) -> AppResult<()> {
    Err(std::io::Error::other("directory links are not supported on this platform").into())
}

#[cfg(unix)]
fn set_executable_if_needed(path: &Path) -> AppResult<()> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions)?;
    Ok(())
}

#[cfg(not(unix))]
fn set_executable_if_needed(_path: &Path) -> AppResult<()> {
    Ok(())
}

async fn download_open_notebook_version(
    client: &Client,
    target_dir: &Path,
    version: &str,
    sink: &dyn ProgressSink,
) -> AppResult<()> {
    let url = Url::parse(&format!(
        "https://github.com/lfnovo/open-notebook/archive/refs/tags/v{version}.tar.gz"
    ))?;
    download_and_install_archive(
        client,
        &url,
        target_dir,
        "source-download",
        sink,
        ArchiveKind::TarGz,
        true,
    )
    .await?;

    let pyproject = target_dir.join("pyproject.toml");
    let run_api = target_dir.join("run_api.py");
    if !pyproject.exists() || !run_api.exists() {
        return Err(StepFailure::new(
            "source-download",
            "open-notebook source extraction did not produce pyproject.toml and run_api.py",
            "",
        )
        .into());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use tempfile::tempdir;

    #[test]
    fn version_manifest_round_trips() {
        let manifest = VersionManifest {
            schema: VERSION_SCHEMA.to_string(),
            python: "3.12.10-20250409".to_string(),
            node: "22.14.0".to_string(),
            surreal: "2.3.3".to_string(),
            open_notebook: UPSTREAM_VERSION.to_string(),
        };

        let parsed = VersionManifest::from_text(&manifest.to_text()).unwrap();
        assert_eq!(parsed, manifest);
        assert!(parsed.matches_expected_schema());
    }

    #[test]
    fn normalize_archive_path_strips_top_level_component() {
        let path = normalize_archive_path("open-notebook-1.8.1/frontend/app.js", true).unwrap();
        assert_eq!(path, PathBuf::from("frontend/app.js"));
        assert!(normalize_archive_path("../escape.txt", false).is_none());
    }

    #[test]
    fn move_directory_contents_merges_directories() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("source");
        let destination = dir.path().join("destination");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::create_dir_all(destination.join("nested")).unwrap();
        fs::write(source.join("root.txt"), "root").unwrap();
        fs::write(source.join("nested/file.txt"), "nested").unwrap();

        move_directory_contents(&source, &destination).unwrap();

        assert_eq!(
            fs::read_to_string(destination.join("root.txt")).unwrap(),
            "root"
        );
        assert_eq!(
            fs::read_to_string(destination.join("nested/file.txt")).unwrap(),
            "nested"
        );
    }

    #[test]
    fn tail_lines_returns_last_n_lines() {
        let content = "a\nb\nc\nd";
        assert_eq!(tail_lines(content, 2), "c\nd");
        assert_eq!(tail_lines(content, 10), content);
    }

    #[test]
    fn surreal_asset_matcher_accepts_current_macos_tgz_assets() {
        let matcher = surreal_asset_matcher_for("macos", "aarch64").unwrap();

        assert!(surreal_asset_matches(
            "surreal-v2.4.1.darwin-arm64.tgz",
            &matcher
        ));
        assert!(surreal_asset_matches(
            "surreal-v2.4.1.darwin-arm64.tar.gz",
            &matcher
        ));
        assert!(!surreal_asset_matches(
            "surreal-v2.4.1.darwin-amd64.tgz",
            &matcher
        ));
    }

    #[test]
    fn surreal_asset_matcher_handles_windows_executables() {
        let matcher = surreal_asset_matcher_for("windows", "x86_64").unwrap();

        assert!(surreal_asset_matches(
            "surreal-v2.4.1.windows-amd64.exe",
            &matcher
        ));
        assert!(!surreal_asset_matches(
            "surreal-v2.4.1.windows-amd64.tgz",
            &matcher
        ));
    }

    #[test]
    fn ensure_python_dependencies_runs_only_uv_install_and_sync() {
        let dir = tempdir().unwrap();
        let paths = AppPaths::from_base_dir(dir.path());
        let python = python_bin(&paths);
        let source_dir = &paths.source_dir;
        let command_log = dir.path().join("python-commands.log");

        fs::create_dir_all(python.parent().unwrap()).unwrap();
        fs::create_dir_all(source_dir).unwrap();
        fs::write(
            &python,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n",
                command_log.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(&python).unwrap().permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&python, permissions).unwrap();
        }

        ensure_python_dependencies(&paths, &NullProgressSink).unwrap();

        let commands = fs::read_to_string(command_log).unwrap();
        let lines: Vec<_> = commands.lines().collect();
        assert_eq!(
            lines,
            vec![
                "-m pip install --quiet uv",
                &format!("-m uv sync --directory {}", source_dir.display()),
            ]
        );
        assert!(!commands.contains("python-magic-bin"));
        assert!(!commands.contains("python-magic"));
    }

    #[test]
    fn uv_sync_args_do_not_include_support_packages() {
        let source_dir = Path::new("/tmp/open-notebook");
        let args = uv_sync_args(source_dir);

        assert_eq!(
            args,
            vec![
                "sync".to_string(),
                "--directory".to_string(),
                "/tmp/open-notebook".to_string(),
            ]
        );
        assert!(!args.iter().any(|arg| arg.contains("python-magic")));
    }

    #[test]
    fn stage_frontend_standalone_assets_links_static_and_public_dirs() {
        let dir = tempdir().unwrap();
        let paths = AppPaths::from_base_dir(dir.path());
        let static_dir = frontend_static_dir(&paths);
        let public_dir = frontend_dir(&paths).join("public");
        let standalone_dir = frontend_standalone_dir(&paths);

        fs::create_dir_all(static_dir.join("chunks")).unwrap();
        fs::create_dir_all(&public_dir).unwrap();
        fs::create_dir_all(standalone_dir.join(".next")).unwrap();
        fs::write(static_dir.join("chunks/app.js"), "chunk").unwrap();
        fs::write(public_dir.join("logo.svg"), "logo").unwrap();

        stage_frontend_standalone_assets(&paths).unwrap();

        let standalone_static = frontend_standalone_static_dir(&paths);
        assert!(
            fs::symlink_metadata(&standalone_static)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(standalone_static.join("chunks/app.js")).unwrap(),
            "chunk"
        );
        assert_eq!(
            fs::read_to_string(standalone_dir.join("public/logo.svg")).unwrap(),
            "logo"
        );
    }
}

//! On-demand AivisSpeech portable installation and process supervision.

use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nihonco_audio::tts_http::{ExternalHttpTtsConfig, ExternalHttpTtsEngine};
use nihonco_core::dto::{AivisConfig, NetworkConfig, TtsConfig, TtsProviderMode};
use nihonco_core::{CoreError, CoreResult};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use sevenz_rust2::{ArchiveReader, Password};
use sha2::{Digest, Sha256};
use tauri::async_runtime::spawn_blocking;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

pub(crate) const WEBSITE: &str = "https://aivis-project.com/";
pub(crate) const RELEASES: &str = "https://github.com/Aivis-Project/AivisSpeech-Engine/releases";
const REPOSITORY: &str = "/Aivis-Project/AivisSpeech-Engine/releases";
const RELEASE_API: &str =
    "https://api.github.com/repos/Aivis-Project/AivisSpeech-Engine/releases/latest";
const PORTABLE_PREFIX: &str = "AivisSpeech-Engine-Windows-x64-";
const PROBE_INTERVAL: Duration = Duration::from_millis(400);
const START_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AivisPhase {
    #[default]
    Stopped,
    Starting,
    Running,
    Failed,
}

#[derive(Clone, Default, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AivisStatus {
    phase: AivisPhase,
    endpoint: Option<String>,
    version: Option<String>,
    message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Launch {
    directory: PathBuf,
    port: u16,
    use_gpu: bool,
}

impl Launch {
    fn from_config(config: &AivisConfig) -> CoreResult<Self> {
        if config.port == 0 {
            return Err(CoreError::InvalidInput("AivisSpeech 端口须大于 0".into()));
        }
        let directory = config.engine_dir.as_deref().ok_or_else(|| {
            CoreError::InvalidInput("请先下载 AivisSpeech 便携版或选择引擎目录".into())
        })?;
        Ok(Self {
            directory: engine_directory(Path::new(directory))?,
            port: config.port,
            use_gpu: config.use_gpu,
        })
    }

    fn args(&self) -> Vec<String> {
        let mut args = vec![
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            self.port.to_string(),
        ];
        if self.use_gpu {
            args.push("--use_gpu".into());
        }
        args
    }
}

pub(crate) fn engine_directory(path: &Path) -> CoreResult<PathBuf> {
    for candidate in [
        path.to_path_buf(),
        path.join("Windows-x64"),
        path.join("AivisSpeech-Engine"),
    ] {
        if candidate.join("run.exe").is_file() {
            return Ok(candidate.canonicalize()?);
        }
    }
    Err(CoreError::InvalidInput(format!(
        "所选目录缺少 run.exe：{}",
        path.display()
    )))
}

fn endpoint(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub(crate) fn local_endpoint_port(value: &str) -> Option<u16> {
    let url = Url::parse(value.trim()).ok()?;
    if url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
    {
        url.port_or_known_default()
    } else {
        None
    }
}

pub(crate) fn auto_start(tts: &TtsConfig) -> bool {
    tts.mode == TtsProviderMode::ExternalHttp
        && tts.aivis.auto_start
        && endpoint_matches(tts, tts.aivis.port)
}

fn endpoint_matches(tts: &TtsConfig, port: u16) -> bool {
    // The supervised executable listens only on IPv4.
    tts.external_url.as_deref().is_some_and(|url| {
        local_endpoint_port(url) == Some(port)
            && Url::parse(url).is_ok_and(|url| url.host_str() != Some("[::1]"))
    })
}

#[derive(Default)]
pub(crate) struct AivisRuntime {
    process: Mutex<ProcessState>,
    download: Mutex<Option<watch::Sender<bool>>>,
}

#[derive(Default)]
struct ProcessState {
    generation: u64,
    closed: bool,
    status: AivisStatus,
    child: Option<(Launch, process::EngineProcess)>,
}

impl ProcessState {
    fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.child = None;
        self.status = AivisStatus::default();
    }

    fn fail(&mut self, message: String) {
        self.child = None;
        self.status.phase = AivisPhase::Failed;
        self.status.message = Some(message);
        self.status.version = None;
    }

    fn check_child(&mut self) {
        if let Some((_, child)) = self.child.as_ref() {
            match child.exit_code() {
                Ok(None) => {}
                Ok(Some(code)) => self.fail(format!("AivisSpeech 已退出（退出码 {code:#x}）")),
                Err(error) => self.fail(format!("无法读取 AivisSpeech 进程状态：{error}")),
            }
        }
    }

    fn ready(&mut self, version: String) {
        self.status.phase = AivisPhase::Running;
        self.status.version = Some(version);
    }
}

impl AivisRuntime {
    fn process(&self) -> MutexGuard<'_, ProcessState> {
        self.process
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn status(&self) -> AivisStatus {
        let mut state = self.process();
        state.check_child();
        state.status.clone()
    }

    pub(crate) fn stop(&self) -> AivisStatus {
        let mut state = self.process();
        state.stop();
        state.status.clone()
    }

    pub(crate) fn shutdown(&self) {
        let mut state = self.process();
        state.closed = true;
        state.stop();
        self.cancel_download();
    }

    pub(crate) fn reconcile(self: &Arc<Self>, previous: Option<&TtsConfig>, next: &TtsConfig) {
        if auto_start(next) {
            let changed = previous.is_none_or(|old| !auto_start(old) || old.aivis != next.aivis);
            if changed {
                let runtime = self.clone();
                if let Some((generation, port)) = runtime.begin_start(&next.aivis) {
                    spawn_blocking(move || runtime.wait_ready(generation, port));
                }
            }
        } else if let Some(previous) = previous {
            let mut state = self.process();
            if let Some((launch, _)) = state.child.as_ref() {
                let left_endpoint = previous.mode == TtsProviderMode::ExternalHttp
                    && (next.mode != TtsProviderMode::ExternalHttp
                        || (endpoint_matches(previous, launch.port)
                            && !endpoint_matches(next, launch.port)));
                if left_endpoint || auto_start(previous) {
                    state.stop();
                }
            }
        }
    }

    pub(crate) fn start(&self, config: &AivisConfig) -> AivisStatus {
        if let Some((generation, port)) = self.begin_start(config) {
            self.wait_ready(generation, port)
        } else {
            self.status()
        }
    }

    fn begin_start(&self, config: &AivisConfig) -> Option<(u64, u16)> {
        let mut state = self.process();
        if state.closed {
            return None;
        }
        state.check_child();
        let launch = match Launch::from_config(config) {
            Ok(launch) => launch,
            Err(error) if state.child.is_none() => {
                state.fail(error.to_string());
                return None;
            }
            // Keep a working engine when a new directory selection is invalid.
            Err(_) => return None,
        };
        if state
            .child
            .as_ref()
            .is_some_and(|(current, _)| current == &launch)
        {
            return (state.status.phase == AivisPhase::Starting)
                .then_some((state.generation, launch.port));
        }
        state.stop();
        state.status.endpoint = Some(endpoint(launch.port));
        let process = (|| -> io::Result<_> {
            // A user-managed server on this port belongs to the user, so leave it alone.
            TcpListener::bind(("127.0.0.1", launch.port))?;
            process::EngineProcess::spawn(&launch)
        })();
        match process {
            Ok(child) => {
                let port = launch.port;
                state.child = Some((launch, child));
                state.status.phase = AivisPhase::Starting;
                Some((state.generation, port))
            }
            Err(error) => {
                state.fail(format!(
                    "无法启动 AivisSpeech，端口 {}：{error}",
                    launch.port
                ));
                None
            }
        }
    }

    fn wait_ready(&self, generation: u64, port: u16) -> AivisStatus {
        let deadline = Instant::now() + START_TIMEOUT;
        let engine = ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new(endpoint(port)));
        loop {
            let attempt = Instant::now();
            {
                let mut state = self.process();
                state.check_child();
                if state.generation != generation || state.status.phase != AivisPhase::Starting {
                    return state.status.clone();
                }
                if deadline.saturating_duration_since(attempt) < PROBE_INTERVAL {
                    state.fail(
                        "AivisSpeech 在 45 秒内未就绪。首次启动需要从 AivisHub 获取默认声线，请检查网络和引擎日志。".into(),
                    );
                    return state.status.clone();
                }
            }
            let version = engine
                .as_ref()
                .ok()
                .and_then(|engine| engine.probe_version().ok());
            if let Some(version) = version {
                let mut state = self.process();
                state.check_child();
                if state.generation == generation && state.status.phase == AivisPhase::Starting {
                    state.ready(version);
                }
                return state.status.clone();
            }
            std::thread::sleep(PROBE_INTERVAL.saturating_sub(attempt.elapsed()));
        }
    }

    pub(crate) fn cancel_download(&self) {
        if let Some(cancel) = self.download.lock().unwrap().as_ref() {
            cancel.send_replace(true);
        }
    }

    pub(crate) async fn download(
        &self,
        root: &Path,
        network: NetworkConfig,
        progress: impl Fn(AivisDownloadProgress) + Send + Sync,
    ) -> CoreResult<PathBuf> {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(download_error("官方便携包需要 Windows x64"));
        }
        let (sender, mut cancel) = watch::channel(false);
        {
            let mut task = self.download.lock().unwrap();
            if task.is_some() {
                return Err(download_error("AivisSpeech 下载已在进行中"));
            }
            *task = Some(sender);
        }
        let _cleanup = DownloadGuard(&self.download);
        progress(AivisDownloadProgress::new(
            AivisDownloadPhase::Resolving,
            0,
            None,
        ));
        let (release, client) = tokio::select! {
            biased;
            _ = cancel.changed() => return Err(download_error("AivisSpeech 下载已取消")),
            release = latest_release(&network) => release?,
        };

        fs::create_dir_all(root)?;
        let destination = root.join(&release.tag);
        if let Ok(path) = engine_directory(&destination) {
            return Ok(path);
        }
        let stage = tempfile::Builder::new()
            .prefix(".aivis-download-")
            .tempdir_in(root)?;
        let archive_path = stage.path().join("portable.archive");
        let archive = tokio::select! {
            biased;
            _ = cancel.changed() => return Err(download_error("AivisSpeech 下载已取消")),
            archive = download_parts(&client, &network, &release, &archive_path, &progress) => archive?,
        };

        progress(AivisDownloadProgress::new(
            AivisDownloadPhase::Extracting,
            archive,
            Some(archive),
        ));
        spawn_blocking(move || {
            let extract = stage.path().join("engine");
            extract_archive(&archive_path, &extract, release.zip, &cancel)?;
            let directory = engine_directory(&extract)?;
            if *cancel.borrow() {
                return Err(download_error("AivisSpeech 下载已取消"));
            }
            // Publish only a validated portable tree, on the same volume as the staging directory.
            if let Err(error) = fs::rename(directory, &destination) {
                if let Ok(path) = engine_directory(&destination) {
                    return Ok(path);
                }
                return Err(error.into());
            }
            engine_directory(&destination)
        })
        .await
        .map_err(download_error)?
    }
}

struct DownloadGuard<'a>(&'a Mutex<Option<watch::Sender<bool>>>);

impl Drop for DownloadGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().take();
    }
}

#[derive(Clone, Copy, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AivisDownloadPhase {
    Resolving,
    Downloading,
    Extracting,
}

#[derive(Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AivisDownloadProgress {
    phase: AivisDownloadPhase,
    #[specta(type = f64)]
    downloaded_bytes: u64,
    #[specta(type = Option<f64>)]
    total_bytes: Option<u64>,
}

impl AivisDownloadProgress {
    fn new(phase: AivisDownloadPhase, downloaded_bytes: u64, total_bytes: Option<u64>) -> Self {
        Self {
            phase,
            downloaded_bytes,
            total_bytes,
        }
    }
}

#[derive(Deserialize)]
struct ReleaseResponse {
    tag_name: String,
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    size: Option<u64>,
    digest: Option<String>,
}

struct PortableRelease {
    tag: String,
    parts: Vec<ReleaseAsset>,
    zip: bool,
}

impl PortableRelease {
    fn from_assets(tag: String, assets: Vec<ReleaseAsset>) -> CoreResult<Self> {
        if tag.is_empty()
            || tag.starts_with('.')
            || !tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        {
            return Err(download_error("无效的 AivisSpeech Release 版本"));
        }
        let prefix = format!("{PORTABLE_PREFIX}{tag}");
        let zip_name = format!("{prefix}.zip");
        let sevenz_name = format!("{prefix}.7z");
        let split_prefix = format!("{sevenz_name}.");
        let mut parts: Vec<_> = assets
            .into_iter()
            .filter(|asset| {
                asset.name == zip_name
                    || asset.name == sevenz_name
                    || asset.name.strip_prefix(&split_prefix).is_some_and(|part| {
                        part.len() == 3 && part.bytes().all(|b| b.is_ascii_digit())
                    })
            })
            .collect();
        parts.sort_by(|left, right| left.name.cmp(&right.name));
        if let Some(index) = parts
            .iter()
            .position(|asset| asset.name == zip_name || asset.name == sevenz_name)
        {
            parts = vec![parts.remove(index)];
        } else if parts
            .iter()
            .enumerate()
            .any(|(index, part)| part.name != format!("{split_prefix}{:03}", index + 1))
        {
            return Err(download_error("AivisSpeech 官方便携包分卷不齐"));
        }
        let first = parts
            .first()
            .ok_or_else(|| download_error("官方 Release 中没有 Windows x64 便携包"))?;
        let zip = first.name == zip_name;
        Ok(Self { tag, parts, zip })
    }
}

async fn latest_release(network: &NetworkConfig) -> CoreResult<(PortableRelease, Client)> {
    let mut client = Client::builder()
        .user_agent("Nihonco-AivisSpeech")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30));
    if let Some(proxy) = &network.http_proxy {
        client = client.proxy(reqwest::Proxy::all(proxy).map_err(download_error)?);
    }
    let client = client.build().map_err(download_error)?;
    let api = client
        .get(RELEASE_API)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status);
    if let Ok(response) = api {
        let data: ReleaseResponse =
            serde_json::from_slice(&response.bytes().await.map_err(download_error)?)?;
        return Ok((
            PortableRelease::from_assets(data.tag_name, data.assets)?,
            client,
        ));
    }

    // The public REST API shares an unauthenticated rate limit across a proxy's users.
    let latest = github_page(&client, network, &format!("{RELEASES}/latest")).await?;
    let expanded_prefix = format!("{RELEASES}/expanded_assets/");
    let tag = latest
        .split_once(&format!("src=\"{expanded_prefix}"))
        .and_then(|(_, rest)| rest.split('"').next())
        .filter(|tag| {
            !tag.is_empty()
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        })
        .ok_or_else(|| download_error("无法识别 AivisSpeech 最新 Release 版本"))?;
    let expanded = github_page(&client, network, &format!("{expanded_prefix}{tag}")).await?;
    let assets = release_assets_from_html(&expanded, tag);
    Ok((PortableRelease::from_assets(tag.into(), assets)?, client))
}

fn release_assets_from_html(html: &str, tag: &str) -> Vec<ReleaseAsset> {
    let link_prefix = format!("{REPOSITORY}/download/{tag}/");
    html.split("</li>")
        .filter_map(|row| {
            let (_, link) = row.split_once(&format!("href=\"{link_prefix}"))?;
            let name = link.split('"').next()?.to_string();
            let digest = row
                .split_once("sha256:")
                .and_then(|(_, rest)| rest.get(..64))
                .filter(|value| value.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(|value| format!("sha256:{value}"));
            Some(ReleaseAsset {
                name,
                size: None,
                digest,
            })
        })
        .collect()
}

async fn github_page(client: &Client, network: &NetworkConfig, url: &str) -> CoreResult<String> {
    let result = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status);
    let response = match result {
        Ok(response) => response,
        Err(_) if network.github_proxy_prefix.is_some() => client
            .get(github_url(network, url))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(download_error)?,
        Err(err) => return Err(download_error(err)),
    };
    response.text().await.map_err(download_error)
}

fn github_url(network: &NetworkConfig, url: &str) -> String {
    network.github_proxy_prefix.as_ref().map_or_else(
        || url.to_owned(),
        |prefix| format!("{}/{url}", prefix.trim_end_matches('/')),
    )
}

async fn download_parts(
    client: &Client,
    network: &NetworkConfig,
    release: &PortableRelease,
    archive_path: &Path,
    progress: &impl Fn(AivisDownloadProgress),
) -> CoreResult<u64> {
    let mut file = tokio::fs::File::create(archive_path).await?;
    let mut downloaded = 0;
    let mut last_update = Instant::now();
    let total = release
        .parts
        .iter()
        .map(|part| part.size)
        .sum::<Option<u64>>();
    progress(AivisDownloadProgress::new(
        AivisDownloadPhase::Downloading,
        0,
        total,
    ));
    for part in &release.parts {
        let source = format!("{RELEASES}/download/{}/{}", release.tag, part.name);
        let mut response = client
            .get(github_url(network, &source))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(download_error)?;
        let expected = part.size.or_else(|| response.content_length());
        let total = total.or_else(|| (release.parts.len() == 1).then_some(expected).flatten());
        let mut hasher = Sha256::new();
        let mut received = 0;
        while let Some(chunk) = response.chunk().await.map_err(download_error)? {
            file.write_all(&chunk).await?;
            hasher.update(&chunk);
            received += chunk.len() as u64;
            downloaded += chunk.len() as u64;
            if last_update.elapsed() >= Duration::from_millis(200) {
                progress(AivisDownloadProgress::new(
                    AivisDownloadPhase::Downloading,
                    downloaded,
                    total,
                ));
                last_update = Instant::now();
            }
        }
        let digest = format!("sha256:{}", hex::encode(hasher.finalize()));
        if received == 0
            || expected.is_some_and(|size| size != received)
            || part
                .digest
                .as_ref()
                .is_some_and(|expected| !expected.eq_ignore_ascii_case(&digest))
        {
            return Err(download_error(format!(
                "AivisSpeech 文件校验失败：{}",
                part.name
            )));
        }
        progress(AivisDownloadProgress::new(
            AivisDownloadPhase::Downloading,
            downloaded,
            total,
        ));
    }
    file.flush().await?;
    Ok(downloaded)
}

fn extract_archive(
    archive: &Path,
    root: &Path,
    zip: bool,
    cancel: &watch::Receiver<bool>,
) -> CoreResult<()> {
    fs::create_dir_all(root)?;
    if zip {
        let mut archive = zip::ZipArchive::new(fs::File::open(archive)?).map_err(download_error)?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).map_err(download_error)?;
            let name = entry.name().to_owned();
            let directory = entry.is_dir();
            extract_entry(root, &name, directory, &mut entry, cancel)?;
        }
    } else {
        let mut reader = ArchiveReader::open(archive, Password::empty()).map_err(download_error)?;
        reader.set_thread_count(2);
        reader
            .for_each_entries(|entry, data| {
                extract_entry(root, &entry.name, entry.is_directory, data, cancel)?;
                Ok(true)
            })
            .map_err(download_error)?;
    }
    Ok(())
}

fn extract_entry(
    root: &Path,
    name: &str,
    directory: bool,
    data: &mut dyn Read,
    cancel: &watch::Receiver<bool>,
) -> io::Result<()> {
    if *cancel.borrow() {
        return Err(io::Error::other("AivisSpeech 下载已取消"));
    }
    let name = name.replace('\\', "/");
    let path = Path::new(&name);
    if name.is_empty()
        || name.contains(':')
        || path.components().any(|part| match part {
            Component::Normal(part) => part.to_string_lossy().ends_with(['.', ' ']),
            _ => true,
        })
    {
        return Err(io::Error::other(format!("无效的便携包路径：{name}")));
    }
    let target = root.join(path);
    if directory {
        return fs::create_dir_all(target);
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(target)?;
    let mut buffer = [0; 64 * 1024];
    loop {
        if *cancel.borrow() {
            return Err(io::Error::other("AivisSpeech 下载已取消"));
        }
        let len = data.read(&mut buffer)?;
        if len == 0 {
            return Ok(());
        }
        output.write_all(&buffer[..len])?;
    }
}

fn download_error(error: impl std::fmt::Display) -> CoreError {
    CoreError::Asset(error.to_string())
}

#[cfg(windows)]
mod process {
    use std::io;
    use std::mem::{size_of, size_of_val};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
        InitializeProcThreadAttributeList, UpdateProcThreadAttribute, WaitForSingleObject,
        CREATE_NO_WINDOW, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_JOB_LIST, STARTUPINFOEXW,
    };

    use super::Launch;

    struct Attributes {
        list: LPPROC_THREAD_ATTRIBUTE_LIST,
        // Aligned storage owned by this attribute list.
        _storage: Vec<usize>,
    }

    impl Attributes {
        fn new() -> io::Result<Self> {
            let mut bytes = 0;
            // SAFETY: The null first call only queries the required buffer size.
            unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes) };
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let list = storage.as_mut_ptr().cast();
            // SAFETY: Storage is aligned, writable and sized by the preceding query.
            if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut bytes) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                list,
                _storage: storage,
            })
        }
    }

    impl Drop for Attributes {
        fn drop(&mut self) {
            // SAFETY: The list is initialized and the backing storage is still live.
            unsafe { DeleteProcThreadAttributeList(self.list) };
        }
    }

    pub(super) struct EngineProcess {
        job: Option<OwnedHandle>,
        process: OwnedHandle,
    }

    impl EngineProcess {
        pub(super) fn spawn(launch: &Launch) -> io::Result<Self> {
            Self::spawn_exe(
                &launch.directory.join("run.exe"),
                &launch.directory,
                &launch.args().join(" "),
            )
        }

        fn spawn_exe(executable: &Path, directory: &Path, args: &str) -> io::Result<Self> {
            // SAFETY: Null security attributes create a non-inheritable handle.
            let handle = unsafe { CreateJobObjectW(null(), null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: CreateJobObjectW returned a new non-null handle that we own.
            let job = unsafe { OwnedHandle::from_raw_handle(handle) };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: limits has the layout required by JobObjectExtendedLimitInformation.
            if unsafe {
                SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of_val(&limits) as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            let jobs: [HANDLE; 1] = [handle];
            let attributes = Attributes::new()?;
            // SAFETY: jobs and its handle stay valid through CreateProcessW and attribute cleanup.
            if unsafe {
                UpdateProcThreadAttribute(
                    attributes.list,
                    0,
                    PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                    jobs.as_ptr().cast(),
                    size_of_val(&jobs),
                    null_mut(),
                    null(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }

            let mut application: Vec<u16> = executable.as_os_str().encode_wide().collect();
            // Build argv[0] from the original UTF-16 path. The remaining arguments are generated
            // from the TCP port and fixed flags above, and contain no user-provided text.
            let mut command = vec![b'"' as u16];
            command.extend_from_slice(&application);
            command.extend("\" ".encode_utf16().chain(args.encode_utf16()).chain([0]));
            application.push(0);
            let directory: Vec<u16> = directory.as_os_str().encode_wide().chain([0]).collect();
            let mut info = PROCESS_INFORMATION::default();
            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = attributes.list;
            // SAFETY: All input buffers are NUL-terminated, the command buffer is writable, and
            // the attribute list and output structure remain valid for the call.
            if unsafe {
                CreateProcessW(
                    application.as_ptr(),
                    command.as_mut_ptr(),
                    null(),
                    null(),
                    0,
                    CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                    null(),
                    directory.as_ptr(),
                    &startup.StartupInfo,
                    &mut info,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: Both handles are returned to the caller by a successful CreateProcessW.
            unsafe {
                drop(OwnedHandle::from_raw_handle(info.hThread));
                Ok(Self {
                    job: Some(job),
                    process: OwnedHandle::from_raw_handle(info.hProcess),
                })
            }
        }

        pub(super) fn exit_code(&self) -> io::Result<Option<u32>> {
            // SAFETY: The owned process handle has SYNCHRONIZE and query rights.
            match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
                WAIT_TIMEOUT => Ok(None),
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    // SAFETY: The returned exit code is stored in a valid u32.
                    if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(Some(code))
                }
                _ => Err(io::Error::last_os_error()),
            }
        }
    }

    impl Drop for EngineProcess {
        fn drop(&mut self) {
            // Closing the only job handle also terminates any descendants of run.exe.
            drop(self.job.take());
            // SAFETY: The process handle remains owned throughout the bounded wait.
            unsafe { WaitForSingleObject(self.process.as_raw_handle(), 2000) };
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn closing_the_job_terminates_a_live_windows_process() {
            let directory = std::env::current_exe().unwrap();
            let child = EngineProcess::spawn_exe(
                &directory,
                directory.parent().unwrap(),
                "--ignored --exact aivis_runtime::process::tests::job_child",
            )
            .unwrap();
            assert_eq!(child.exit_code().unwrap(), None);
            let process = child.process.try_clone().unwrap();
            drop(child);
            // SAFETY: process is an owned duplicate, valid after EngineProcess is dropped.
            assert_eq!(
                unsafe { WaitForSingleObject(process.as_raw_handle(), 1000) },
                WAIT_OBJECT_0
            );
        }

        #[test]
        #[ignore = "subprocess fixture for closing_the_job_terminates_a_live_windows_process"]
        fn job_child() {
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
    }
}

#[cfg(not(windows))]
mod process {
    use std::io;

    use super::Launch;

    pub(super) struct EngineProcess;

    impl EngineProcess {
        pub(super) fn spawn(launch: &Launch) -> io::Result<Self> {
            let _ = launch.args();
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "AivisSpeech 便携版托管需要 Windows",
            ))
        }

        pub(super) fn exit_code(&self) -> io::Result<Option<u32>> {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_run_exe_in_the_selected_directory_or_its_engine_folder() {
        let root = tempfile::tempdir().unwrap();
        assert!(engine_directory(root.path()).is_err());
        for name in ["Windows-x64", "AivisSpeech-Engine"] {
            let parent = root.path().join(format!("parent-{name}"));
            let nested = parent.join(name);
            fs::create_dir_all(&nested).unwrap();
            fs::write(nested.join("run.exe"), []).unwrap();
            let expected = nested.canonicalize().unwrap();
            assert_eq!(engine_directory(&parent).unwrap(), expected);
            assert_eq!(engine_directory(&nested).unwrap(), expected);
        }
    }

    #[test]
    fn constructs_loopback_launch_arguments_with_optional_gpu() {
        let mut launch = Launch {
            directory: PathBuf::new(),
            port: 10103,
            use_gpu: false,
        };
        assert_eq!(launch.args(), ["--host", "127.0.0.1", "--port", "10103"]);
        launch.use_gpu = true;
        assert_eq!(
            launch.args(),
            ["--host", "127.0.0.1", "--port", "10103", "--use_gpu"]
        );
    }

    #[test]
    fn auto_start_only_applies_to_the_configured_external_endpoint() {
        let mut tts = TtsConfig {
            external_url: Some("http://localhost:10101/".into()),
            ..TtsConfig::default()
        };
        tts.aivis.auto_start = true;
        assert!(!auto_start(&tts));
        tts.mode = TtsProviderMode::ExternalHttp;
        assert!(auto_start(&tts));
        tts.external_url = Some("http://127.0.0.1:50021".into());
        assert!(!auto_start(&tts));
        tts.external_url = Some("http://[::1]:10101".into());
        assert!(!auto_start(&tts));
        tts.external_url = Some(endpoint(tts.aivis.port));
        tts.aivis.auto_start = false;
        assert!(!auto_start(&tts));
    }

    #[test]
    fn tracks_failure_and_ignores_start_after_shutdown() {
        let runtime = AivisRuntime::default();
        assert_eq!(runtime.status().phase, AivisPhase::Stopped);
        assert_eq!(
            runtime.start(&AivisConfig::default()).phase,
            AivisPhase::Failed
        );
        assert_eq!(runtime.stop().phase, AivisPhase::Stopped);
        runtime.shutdown();
        assert_eq!(
            runtime.start(&AivisConfig::default()).phase,
            AivisPhase::Stopped
        );
    }

    #[test]
    fn stop_invalidates_readiness_from_a_previous_generation() {
        let runtime = AivisRuntime::default();
        {
            let mut state = runtime.process();
            state.status.phase = AivisPhase::Starting;
            state.ready("1.3.0".into());
            assert_eq!(state.status.phase, AivisPhase::Running);
        }
        let previous_generation = runtime.process().generation;
        runtime.stop();
        assert_eq!(
            runtime.wait_ready(previous_generation, 10101).phase,
            AivisPhase::Stopped
        );
        assert!(runtime.status().version.is_none());
    }

    #[test]
    fn selects_and_orders_official_portable_archive_parts() {
        let tag = "1.3.0";
        let prefix = format!("{PORTABLE_PREFIX}{tag}.7z");
        let html = format!(
            "<li><a href=\"{REPOSITORY}/download/{tag}/{prefix}.002\"></a></li>\
             <li><a href=\"{REPOSITORY}/download/{tag}/{prefix}.txt\"></a></li>\
             <li><a href=\"{REPOSITORY}/download/{tag}/{prefix}.001\"></a>sha256:{}</li>",
            "ab".repeat(32),
        );
        let release =
            PortableRelease::from_assets(tag.into(), release_assets_from_html(&html, tag)).unwrap();
        assert!(!release.zip);
        assert_eq!(release.parts.len(), 2);
        assert_eq!(release.parts[0].name, format!("{prefix}.001"));
        assert_eq!(
            release.parts[0].digest.as_deref(),
            Some(&*format!("sha256:{}", "ab".repeat(32)))
        );
        assert!(PortableRelease::from_assets(
            tag.into(),
            release_assets_from_html(&html[..html.find("</li>").unwrap()], tag)
        )
        .is_err());
    }

    #[test]
    fn extraction_keeps_paths_inside_staging_and_observes_cancellation() {
        let root = tempfile::tempdir().unwrap();
        let (sender, cancel) = watch::channel(false);
        assert!(extract_entry(root.path(), "../run.exe", false, &mut &b"x"[..], &cancel).is_err());
        assert!(extract_entry(
            root.path(),
            "run.exe:stream",
            false,
            &mut &b"x"[..],
            &cancel
        )
        .is_err());
        extract_entry(
            root.path(),
            "AivisSpeech-Engine/run.exe",
            false,
            &mut &b"x"[..],
            &cancel,
        )
        .unwrap();
        assert!(engine_directory(root.path()).is_ok());
        sender.send_replace(true);
        assert!(extract_entry(root.path(), "another.exe", false, &mut &b"x"[..], &cancel).is_err());
    }
}

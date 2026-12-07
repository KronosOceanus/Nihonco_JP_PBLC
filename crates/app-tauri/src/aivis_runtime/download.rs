use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use nihonco_core::dto::NetworkConfig;
use nihonco_core::{CoreError, CoreResult};
use reqwest::Client;
use serde::Deserialize;
use sevenz_rust2::{ArchiveReader, Password};
use sha2::{Digest, Sha256};
use tauri::async_runtime::spawn_blocking;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::watch;

use super::provenance::{self, Origin};
use super::{
    compatibility, engine_directory, AivisDownloadMode, AivisDownloadPhase, AivisDownloadProgress,
    AivisRuntime, RELEASES,
};

const REPOSITORY: &str = "/Aivis-Project/AivisSpeech-Engine/releases";
const RELEASE_API: &str =
    "https://api.github.com/repos/Aivis-Project/AivisSpeech-Engine/releases/latest";
const PORTABLE_PREFIX: &str = "AivisSpeech-Engine-Windows-x64-";

impl AivisRuntime {
    pub(crate) fn cancel_download(&self) {
        if let Some(cancel) = self.download.lock().unwrap().as_ref() {
            cancel.send_replace(true);
        }
    }

    pub(crate) async fn download(
        &self,
        root: &Path,
        network: NetworkConfig,
        mode: AivisDownloadMode,
        progress: impl Fn(AivisDownloadProgress) + Send + Sync,
    ) -> CoreResult<PathBuf> {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(download_error("AivisSpeech 便携包需要 Windows x64"));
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
            release = download_release(&network, mode) => release?,
        };

        install_release_with_urls(
            root,
            self.proof_store()?,
            release,
            &client,
            |name| {
                let url = format!("{RELEASES}/download/{name}");
                mirror_urls(&network, mode, &url)
            },
            cancel,
            &progress,
        )
        .await
    }
}

#[cfg(test)]
async fn install_release(
    root: &Path,
    store: &Path,
    release: PortableRelease,
    client: &Client,
    url_for: impl Fn(&str) -> String,
    cancel: watch::Receiver<bool>,
    progress: &impl Fn(AivisDownloadProgress),
) -> CoreResult<PathBuf> {
    install_release_with_urls(
        root,
        store,
        release,
        client,
        |name| vec![url_for(name)],
        cancel,
        progress,
    )
    .await
}

async fn install_release_with_urls(
    root: &Path,
    store: &Path,
    release: PortableRelease,
    client: &Client,
    urls_for: impl Fn(&str) -> Vec<String>,
    mut cancel: watch::Receiver<bool>,
    progress: &impl Fn(AivisDownloadProgress),
) -> CoreResult<PathBuf> {
    fs::create_dir_all(root)?;
    let root = root.canonicalize()?;
    let origin = release.origin();
    if let Some(dir) = reusable_installation(&root, store, &release, origin.as_ref(), &cancel)? {
        return Ok(dir);
    }
    let stage = tempfile::Builder::new()
        .prefix(".aivis-download-")
        .tempdir_in(&root)?;
    let archive_path = stage.path().join("portable.archive");
    if *cancel.borrow() {
        return Err(download_error("AivisSpeech 下载已取消"));
    }
    let transfer_cancel = cancel.clone();
    let size = tokio::select! {
        biased;
        _ = cancel.changed() => return Err(download_error("AivisSpeech 下载已取消")),
        result = download_parts(client, &urls_for, &release, &archive_path, progress, &transfer_cancel) => result?,
    };
    progress(AivisDownloadProgress::new(
        AivisDownloadPhase::Extracting,
        size,
        Some(size),
    ));
    let store = store.to_owned();
    spawn_blocking(move || {
        let extract = stage.path().join("engine");
        if let Err(error) = extract_archive(&archive_path, &extract, release.zip, &cancel) {
            check_cancelled(&cancel)?;
            return Err(download_error(format!(
                "无法解压 AivisSpeech 便携包：{error}"
            )));
        }
        let engine = engine_directory(&extract)?;
        if let Some(origin) = &origin {
            let digest = provenance::fingerprint(&engine, || *cancel.borrow())?;
            check_cancelled(&cancel)?;
            provenance::record(&store, &digest, origin)?;
        }
        if let Some(dir) = reusable_installation(&root, &store, &release, origin.as_ref(), &cancel)?
        {
            return Ok(dir);
        }
        let compatible = origin.is_none();
        for index in 0.. {
            check_cancelled(&cancel)?;
            let slot = root.join(release.slot_name(index));
            match fs::create_dir(&slot) {
                Ok(()) => {
                    let target = slot.join("Windows-x64");
                    let published = (|| {
                        if compatible {
                            compatibility::remember(&store, &target, &release.tag)?;
                        }
                        check_cancelled(&cancel)?;
                        fs::rename(&engine, &target)?;
                        Ok(target.clone())
                    })();
                    if published.is_err() {
                        if compatible {
                            compatibility::forget(&store, &target);
                        }
                        let _ = fs::remove_dir(&slot);
                    }
                    return published;
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err.into()),
            }
        }
        unreachable!()
    })
    .await
    .map_err(download_error)?
}

fn reusable_installation(
    root: &Path,
    store: &Path,
    release: &PortableRelease,
    origin: Option<&Origin>,
    cancel: &watch::Receiver<bool>,
) -> CoreResult<Option<PathBuf>> {
    let primary = release.slot_name(0);
    let suffix_prefix = release.indexed_slot_prefix();
    let mut slots = Vec::new();
    for entry in fs::read_dir(root)? {
        check_cancelled(cancel)?;
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let index = if name == primary {
            Some(0)
        } else {
            name.strip_prefix(&suffix_prefix)
                .and_then(|suffix| suffix.parse().ok())
        };
        if let Some(index) = index {
            slots.push((index, entry.path()));
        }
    }
    slots.sort_unstable();
    for (_, slot) in slots {
        check_cancelled(cancel)?;
        let Ok(dir) = engine_directory(&slot) else {
            continue;
        };
        if !dir.starts_with(&slot) {
            continue;
        }
        let compatible_version = compatibility::version(store, &dir)?;
        let matches = match origin {
            Some(origin) => {
                compatible_version.is_none()
                    && provenance::verified(store, &dir, || *cancel.borrow())
                        .ok()
                        .as_ref()
                        == Some(origin)
            }
            None => compatible_version.as_deref() == Some(release.tag.as_str()),
        };
        check_cancelled(cancel)?;
        if matches {
            return Ok(Some(dir));
        }
    }
    if origin.is_none() {
        // The pre-audit installer put run.exe directly under the tag directory.
        let legacy = root.join(&release.tag);
        if engine_directory(&legacy).is_ok_and(|dir| dir == legacy)
            && crate::runtime::checked_managed_removal(root, &legacy.join("run.exe"))
                .unwrap_or(false)
        {
            check_cancelled(cancel)?;
            compatibility::remember(store, &legacy, &release.tag)?;
            return Ok(Some(legacy));
        }
    }
    check_cancelled(cancel)?;
    Ok(None)
}

fn check_cancelled(cancel: &watch::Receiver<bool>) -> CoreResult<()> {
    if *cancel.borrow() {
        return Err(download_error("AivisSpeech 下载已取消"));
    }
    Ok(())
}
struct DownloadGuard<'a>(&'a Mutex<Option<watch::Sender<bool>>>);

impl Drop for DownloadGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().take();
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
    mode: AivisDownloadMode,
}

fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && !tag.starts_with('.')
        && !tag.ends_with('.')
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}

impl PortableRelease {
    fn slot_name(&self, index: usize) -> String {
        match (self.mode, index) {
            (AivisDownloadMode::Official, 0) => self.tag.clone(),
            (AivisDownloadMode::Compatible, 0) => format!("@compatible-{}", self.tag),
            (_, _) => format!("{}{index}", self.indexed_slot_prefix()),
        }
    }

    fn indexed_slot_prefix(&self) -> String {
        match self.mode {
            AivisDownloadMode::Official => format!("{}-verified-", self.tag),
            AivisDownloadMode::Compatible => format!("@compatible-{}@", self.tag),
        }
    }

    fn origin(&self) -> Option<Origin> {
        (self.mode == AivisDownloadMode::Official).then(|| Origin {
            tag: self.tag.clone(),
            parts: self
                .parts
                .iter()
                .map(|p| {
                    (
                        p.name.clone(),
                        p.digest
                            .as_ref()
                            .expect("validated release digest")
                            .to_ascii_lowercase(),
                    )
                })
                .collect(),
        })
    }
    fn from_assets(
        tag: String,
        assets: Vec<ReleaseAsset>,
        mode: AivisDownloadMode,
    ) -> CoreResult<Self> {
        if !valid_tag(&tag) {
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
            return Err(download_error("AivisSpeech 便携包分卷不齐"));
        }
        for part in &mut parts {
            if mode == AivisDownloadMode::Compatible {
                part.digest = None;
            } else if !part
                .digest
                .as_deref()
                .and_then(|value| value.strip_prefix("sha256:"))
                .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err(download_error(format!(
                    "官方发布缺少有效 SHA-256：{}",
                    part.name
                )));
            }
        }
        let first = parts
            .first()
            .ok_or_else(|| download_error("AivisSpeech Release 中没有 Windows x64 便携包"))?;
        let zip = first.name == zip_name;
        Ok(Self {
            tag,
            parts,
            zip,
            mode,
        })
    }
}

enum GithubError {
    Network(reqwest::Error),
    Local(CoreError),
}

impl From<reqwest::Error> for GithubError {
    fn from(error: reqwest::Error) -> Self {
        Self::Network(error)
    }
}

impl From<io::Error> for GithubError {
    fn from(error: io::Error) -> Self {
        Self::Local(error.into())
    }
}

fn github_connection_error(error: reqwest::Error) -> CoreError {
    let reason = if let Some(status) = error.status() {
        format!("HTTP {status}")
    } else if error.is_timeout() {
        "请求超时".into()
    } else if error.is_connect() {
        "网络连接或 TLS 握手失败".into()
    } else {
        "网络响应中断".into()
    };
    CoreError::AssetNetwork(format!(
        "连接 GitHub 失败（{reason}），请检查网络或代理设置后重试。"
    ))
}

const GITHUB_BACKOFF: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];

async fn retry_github_error(
    error: reqwest::Error,
    delays: &mut std::array::IntoIter<Duration, 2>,
) -> CoreResult<()> {
    let retryable = error.status().map_or_else(
        || error.is_connect() || error.is_timeout() || error.is_body() || error.is_request(),
        |status| status.is_server_error() || matches!(status.as_u16(), 408 | 429),
    );
    if let Some(delay) = delays.next().filter(|_| retryable) {
        // The download supervisor also listens for cancellation during this backoff.
        tokio::time::sleep(delay).await;
        Ok(())
    } else {
        Err(github_connection_error(error))
    }
}

async fn github_bytes(client: &Client, url: &str, mode: AivisDownloadMode) -> CoreResult<Vec<u8>> {
    let mut delays = GITHUB_BACKOFF.into_iter();
    loop {
        let attempt: reqwest::Result<_> = async {
            let response = client.get(url).send().await?.error_for_status()?;
            Ok((response.url().clone(), response.bytes().await?))
        }
        .await;
        match attempt {
            Ok((location, bytes)) => {
                if mode == AivisDownloadMode::Official
                    && location.origin()
                        != reqwest::Url::parse(url).map_err(download_error)?.origin()
                {
                    return Err(download_error("官方元数据重定向至其他站点"));
                }
                return Ok(bytes.to_vec());
            }
            Err(error) => retry_github_error(error, &mut delays).await?,
        }
    }
}

async fn download_release(
    network: &NetworkConfig,
    mode: AivisDownloadMode,
) -> CoreResult<(PortableRelease, Client)> {
    let mut client = Client::builder()
        .user_agent("Nihonco-AivisSpeech")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30));
    if let Some(proxy) = &network.http_proxy {
        client = client.proxy(reqwest::Proxy::all(proxy).map_err(|_| {
            CoreError::AssetNetwork("GitHub 下载代理地址无效，请检查网络或代理设置。".into())
        })?);
    }
    let client = client.build().map_err(github_connection_error)?;
    let mirrors = mirror_prefixes(network, mode);
    let release =
        resolve_release_with_mirrors(&client, RELEASE_API, RELEASES, &mirrors, mode).await?;
    Ok((release, client))
}

#[cfg(test)]
async fn resolve_release(
    client: &Client,
    api_url: &str,
    releases: &str,
    mirror: Option<&str>,
    mode: AivisDownloadMode,
) -> CoreResult<PortableRelease> {
    let mirrors: Vec<&str> = mirror.into_iter().collect();
    resolve_release_with_mirrors(client, api_url, releases, &mirrors, mode).await
}

async fn resolve_release_with_mirrors(
    client: &Client,
    api_url: &str,
    releases: &str,
    mirrors: &[&str],
    mode: AivisDownloadMode,
) -> CoreResult<PortableRelease> {
    let latest = format!("{releases}/latest");
    // In Compatible mode with configured/builtin mirrors, try mirrors first so mainland China
    // users don't stall for 60-90s timing out on direct api.github.com / github.com first.
    if mode == AivisDownloadMode::Compatible && !mirrors.is_empty() {
        if let Some(release) = resolve_release_via_mirrors(client, &latest, releases, mirrors, mode).await {
            return Ok(release);
        }
    }

    if let Ok(bytes) = github_bytes(client, api_url, mode).await {
        let release = (|| {
            let data: ReleaseResponse = serde_json::from_slice(&bytes)?;
            PortableRelease::from_assets(data.tag_name, data.assets, mode)
        })();
        if release.is_ok() || mode == AivisDownloadMode::Official {
            return release;
        }
    }

    // The public REST API shares an unauthenticated rate limit across a proxy's users.
    let (tag, winning_mirror) = match page_tag(client, &latest, releases, mode).await {
        Ok(tag) => (tag, None),
        Err(direct_err) => {
            let mut found = None;
            let mut last_err = direct_err;
            for &mirror in mirrors {
                match page_tag(client, &github_url(Some(mirror), &latest), releases, mode).await {
                    Ok(tag) => {
                        found = Some((tag, Some(mirror)));
                        break;
                    }
                    Err(err) => last_err = err,
                }
            }
            match found {
                Some(hit) => hit,
                None => return Err(last_err),
            }
        }
    };
    let expanded = format!("{releases}/expanded_assets/{tag}");
    let mut candidates = Vec::new();
    if let Some(mirror) = winning_mirror {
        candidates.push(github_url(Some(mirror), &expanded));
        candidates.push(expanded.clone());
    } else {
        candidates.push(expanded.clone());
    }
    for &mirror in mirrors {
        let candidate = github_url(Some(mirror), &expanded);
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    let mut last_err = None;
    for candidate in candidates {
        match page_release(client, &candidate, &tag, mode).await {
            Ok(release) => return Ok(release),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| download_error("无法获取 AivisSpeech Release 资源列表")))
}

async fn resolve_release_via_mirrors(
    client: &Client,
    latest: &str,
    releases: &str,
    mirrors: &[&str],
    mode: AivisDownloadMode,
) -> Option<PortableRelease> {
    for &mirror in mirrors {
        let Ok(tag) = page_tag(client, &github_url(Some(mirror), latest), releases, mode).await else {
            continue;
        };
        let expanded = format!("{releases}/expanded_assets/{tag}");
        if let Ok(release) = page_release(client, &github_url(Some(mirror), &expanded), &tag, mode).await {
            return Some(release);
        }
        for &other in mirrors {
            if other == mirror {
                continue;
            }
            if let Ok(release) = page_release(client, &github_url(Some(other), &expanded), &tag, mode).await {
                return Some(release);
            }
        }
    }
    None
}

async fn page_tag(
    client: &Client,
    url: &str,
    releases: &str,
    mode: AivisDownloadMode,
) -> CoreResult<String> {
    let html = github_page(client, url, mode).await?;
    let prefix = format!("{REPOSITORY}/expanded_assets/");
    let official_prefix = format!("{releases}/expanded_assets/");
    html.split("src=\"")
        .skip(1)
        .filter_map(|part| part.split('"').next())
        .filter_map(|src| match mode {
            AivisDownloadMode::Official => src.strip_prefix(&official_prefix),
            AivisDownloadMode::Compatible => src
                .split_once(&prefix)
                .and_then(|(_, tag)| tag.split(['?', '#']).next()),
        })
        .find(|tag| valid_tag(tag))
        .map(str::to_owned)
        .ok_or_else(|| download_error("无法识别 AivisSpeech 最新 Release 版本"))
}

async fn page_release(
    client: &Client,
    url: &str,
    tag: &str,
    mode: AivisDownloadMode,
) -> CoreResult<PortableRelease> {
    let html = github_page(client, url, mode).await?;
    let assets = release_assets_from_html(&html, tag, mode);
    PortableRelease::from_assets(tag.into(), assets, mode)
}

fn release_assets_from_html(html: &str, tag: &str, mode: AivisDownloadMode) -> Vec<ReleaseAsset> {
    let link_prefix = format!("{REPOSITORY}/download/{tag}/");
    html.split("</li>")
        .filter_map(|row| {
            let name = row
                .split("href=\"")
                .skip(1)
                .filter_map(|part| part.split('"').next())
                .find_map(|href| match mode {
                    AivisDownloadMode::Official => href.strip_prefix(&link_prefix),
                    AivisDownloadMode::Compatible => href
                        .split_once(&link_prefix)
                        .and_then(|(_, name)| name.split(['?', '#']).next()),
                })?
                .to_owned();
            let digest = if mode == AivisDownloadMode::Official {
                row.split_once("sha256:")
                    .and_then(|(_, rest)| rest.get(..64))
                    .filter(|value| value.bytes().all(|b| b.is_ascii_hexdigit()))
                    .map(|value| format!("sha256:{value}"))
            } else {
                None
            };
            Some(ReleaseAsset {
                name,
                size: None,
                digest,
            })
        })
        .collect()
}

async fn github_page(client: &Client, url: &str, mode: AivisDownloadMode) -> CoreResult<String> {
    let bytes = github_bytes(client, url, mode).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn mirror_prefixes(network: &NetworkConfig, mode: AivisDownloadMode) -> Vec<&str> {
    match mode {
        AivisDownloadMode::Official => Vec::new(),
        AivisDownloadMode::Compatible => {
            let mut out = Vec::new();
            if let Some(custom) = network
                .github_proxy_prefix
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                out.push(custom);
            }
            if network.use_builtin_github_mirrors {
                for &mirror in nihonco_core::assets::BUILTIN_GITHUB_MIRRORS {
                    if !out.contains(&mirror) {
                        out.push(mirror);
                    }
                }
            }
            out
        }
    }
}

fn mirror_urls(network: &NetworkConfig, mode: AivisDownloadMode, url: &str) -> Vec<String> {
    let mut urls: Vec<String> = mirror_prefixes(network, mode)
        .into_iter()
        .map(|prefix| github_url(Some(prefix), url))
        .collect();
    if !urls.iter().any(|candidate| candidate == url) {
        urls.push(url.to_owned());
    }
    urls
}

fn github_url(mirror: Option<&str>, url: &str) -> String {
    mirror.map_or_else(
        || url.to_owned(),
        |prefix| format!("{}/{url}", prefix.trim_end_matches('/')),
    )
}

async fn download_parts(
    client: &Client,
    urls_for: &impl Fn(&str) -> Vec<String>,
    release: &PortableRelease,
    archive_path: &Path,
    progress: &impl Fn(AivisDownloadProgress),
    cancel: &watch::Receiver<bool>,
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
        if *cancel.borrow() {
            return Err(download_error("AivisSpeech 下载已取消"));
        }
        let source = format!("{}/{}", release.tag, part.name);
        let candidates = urls_for(&source);
        let mut last_err = None;
        let mut part_result = None;
        for url in &candidates {
            let mut delays = GITHUB_BACKOFF.into_iter();
            let attempt_res: CoreResult<(u64, Option<u64>)> = loop {
                let attempt = async {
                    let mut response = client.get(url).send().await?.error_for_status()?;
                    // Restart only this part after an interrupted response.
                    file.set_len(downloaded).await?;
                    file.seek(io::SeekFrom::Start(downloaded)).await?;
                    let expected = part.size.or_else(|| response.content_length());
                    let part_total =
                        total.or_else(|| (release.parts.len() == 1).then_some(expected).flatten());
                    let mut hasher = part.digest.as_ref().map(|_| Sha256::new());
                    let mut received = 0;
                    while let Some(chunk) = response.chunk().await? {
                        file.write_all(&chunk).await?;
                        if let Some(hasher) = &mut hasher {
                            hasher.update(&chunk);
                        }
                        received += chunk.len() as u64;
                        if last_update.elapsed() >= Duration::from_millis(200) {
                            progress(AivisDownloadProgress::new(
                                AivisDownloadPhase::Downloading,
                                downloaded + received,
                                part_total,
                            ));
                            last_update = Instant::now();
                        }
                    }
                    if received == 0 || expected.is_some_and(|size| size != received) {
                        return Err(GithubError::Local(download_error(format!(
                            "AivisSpeech 文件传输不完整：{}",
                            part.name
                        ))));
                    }
                    if let Some((expected, hasher)) = part.digest.as_ref().zip(hasher) {
                        let digest = format!("sha256:{}", hex::encode(hasher.finalize()));
                        if !expected.eq_ignore_ascii_case(&digest) {
                            return Err(GithubError::Local(download_error(format!(
                                "AivisSpeech 文件校验失败：{}",
                                part.name
                            ))));
                        }
                    }
                    Ok((received, part_total))
                }
                .await;
                match attempt {
                    Ok(value) => break Ok(value),
                    Err(GithubError::Local(error)) => break Err(error),
                    Err(GithubError::Network(error)) => {
                        if let Err(err) = retry_github_error(error, &mut delays).await {
                            break Err(err);
                        }
                    }
                }
            };
            match attempt_res {
                Ok(value) => {
                    part_result = Some(value);
                    break;
                }
                Err(err) => {
                    check_cancelled(cancel)?;
                    last_err = Some(err);
                }
            }
        }
        let (received, part_total) = match part_result {
            Some(value) => value,
            None => return Err(last_err.unwrap_or_else(|| download_error("AivisSpeech 下载失败"))),
        };
        downloaded += received;
        progress(AivisDownloadProgress::new(
            AivisDownloadPhase::Downloading,
            downloaded,
            part_total,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_and_orders_official_portable_archive_parts() {
        let tag = "1.3.0";
        let prefix = format!("{PORTABLE_PREFIX}{tag}.7z");
        let html = format!(
            "<li><a href=\"{REPOSITORY}/download/{tag}/{prefix}.002\"></a>sha256:{}</li>\
             <li><a href=\"{REPOSITORY}/download/{tag}/{prefix}.txt\"></a></li>\
             <li><a href=\"{REPOSITORY}/download/{tag}/{prefix}.001\"></a>sha256:{}</li>",
            "cd".repeat(32),
            "ab".repeat(32),
        );
        let release = PortableRelease::from_assets(
            tag.into(),
            release_assets_from_html(&html, tag, AivisDownloadMode::Official),
            AivisDownloadMode::Official,
        )
        .unwrap();
        assert!(!release.zip);
        assert_eq!(release.parts.len(), 2);
        assert_eq!(release.parts[0].name, format!("{prefix}.001"));
        assert_eq!(
            release.parts[0].digest.as_deref(),
            Some(&*format!("sha256:{}", "ab".repeat(32)))
        );
        assert!(PortableRelease::from_assets(
            tag.into(),
            release_assets_from_html(
                &html[..html.find("</li>").unwrap()],
                tag,
                AivisDownloadMode::Official,
            ),
            AivisDownloadMode::Official,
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

    #[tokio::test]
    async fn compatible_mode_resolves_via_mirror_before_touching_direct_github() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let direct_hits = Arc::new(AtomicUsize::new(0));
        let direct_hits_srv = direct_hits.clone();
        let direct_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let direct_url = format!("http://{}", direct_listener.local_addr().unwrap());
        direct_listener.set_nonblocking(true).unwrap();

        let mirror_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mirror_url = format!("http://{}", mirror_listener.local_addr().unwrap());
        let tag = "1.4.0";
        let zip_name = format!("{PORTABLE_PREFIX}{tag}.zip");
        let mirror_thread = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = mirror_listener.accept().unwrap();
                let mut req = String::new();
                BufReader::new(&stream).read_line(&mut req).unwrap();
                let target = req.split_whitespace().nth(1).unwrap_or("");
                let body = if target.ends_with("/latest") {
                    format!("<include-fragment src=\"{REPOSITORY}/expanded_assets/{tag}\">")
                } else {
                    format!("<li><a href=\"{REPOSITORY}/download/{tag}/{zip_name}\"></a></li>")
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        });
        let direct_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let direct_stop_srv = direct_stop.clone();
        let direct_thread = std::thread::spawn(move || {
            while !direct_stop_srv.load(Ordering::Relaxed) {
                if let Ok((mut stream, _)) = direct_listener.accept() {
                    direct_hits_srv.fetch_add(1, Ordering::Relaxed);
                    let _ = write!(stream, "HTTP/1.1 500 Err\r\nContent-Length: 0\r\n\r\n");
                } else {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        });

        let client = Client::builder().no_proxy().build().unwrap();
        let release = resolve_release_with_mirrors(
            &client,
            &format!("{direct_url}/api"),
            &format!("{direct_url}{REPOSITORY}"),
            &[mirror_url.as_str()],
            AivisDownloadMode::Compatible,
        )
        .await
        .unwrap();
        direct_stop.store(true, Ordering::Relaxed);
        mirror_thread.join().unwrap();
        direct_thread.join().unwrap();

        assert_eq!(release.tag, tag);
        assert!(release.zip);
        assert_eq!(
            direct_hits.load(Ordering::Relaxed),
            0,
            "Compatible mode must resolve via mirror without hitting direct GitHub first"
        );
    }
}

#[cfg(test)]
mod origin_tests;

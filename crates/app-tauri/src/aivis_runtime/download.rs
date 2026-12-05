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
use super::{engine_directory, AivisDownloadPhase, AivisDownloadProgress, AivisRuntime, RELEASES};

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
        mut network: NetworkConfig,
        official_direct: bool,
        progress: impl Fn(AivisDownloadProgress) + Send + Sync,
    ) -> CoreResult<PathBuf> {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(download_error("官方便携包需要 Windows x64"));
        }
        if official_direct {
            network.github_proxy_prefix = None;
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
            release = download_release(&network) => release?,
        };

        install_release(
            root,
            self.proof_store()?,
            release,
            &client,
            |name| github_url(&network, &format!("{RELEASES}/download/{name}")),
            cancel,
            &progress,
        )
        .await
    }
}

async fn install_release(
    root: &Path,
    store: &Path,
    release: PortableRelease,
    client: &Client,
    url_for: impl Fn(&str) -> String,
    mut cancel: watch::Receiver<bool>,
    progress: &impl Fn(AivisDownloadProgress),
) -> CoreResult<PathBuf> {
    let origin = release.origin();
    fs::create_dir_all(root)?;
    let slot = |index| version_slot(root, &release.tag, index);
    let mut index = 0;
    while slot(index).try_exists()? {
        if *cancel.borrow() {
            return Err(download_error("AivisSpeech 下载已取消"));
        }
        if let Ok(dir) = engine_directory(&slot(index)) {
            if provenance::verified(store, &dir, || *cancel.borrow())
                .ok()
                .as_ref()
                == Some(&origin)
            {
                return Ok(dir);
            }
        }
        index += 1;
    }
    let stage = tempfile::Builder::new()
        .prefix(".aivis-download-")
        .tempdir_in(root)?;
    let archive_path = stage.path().join("portable.archive");
    if *cancel.borrow() {
        return Err(download_error("AivisSpeech 下载已取消"));
    }
    let transfer_cancel = cancel.clone();
    let size = tokio::select! {
        biased;
        _ = cancel.changed() => return Err(download_error("AivisSpeech 下载已取消")),
        result = download_parts(client, &url_for, &release, &archive_path, progress, &transfer_cancel) => result?,
    };
    progress(AivisDownloadProgress::new(
        AivisDownloadPhase::Extracting,
        size,
        Some(size),
    ));
    let store = store.to_owned();
    let root = root.to_owned();
    spawn_blocking(move || {
        let extract = stage.path().join("engine");
        extract_archive(&archive_path, &extract, release.zip, &cancel)?;
        let engine = engine_directory(&extract)?;
        let digest = provenance::fingerprint(&engine, || *cancel.borrow())?;
        if *cancel.borrow() {
            return Err(download_error("AivisSpeech 下载已取消"));
        }
        provenance::record(&store, &digest, &origin)?;
        for index in 0.. {
            if *cancel.borrow() {
                return Err(download_error("AivisSpeech 下载已取消"));
            }
            let slot = version_slot(&root, &release.tag, index);
            match fs::create_dir(&slot) {
                Ok(()) => {
                    let target = slot.join("Windows-x64");
                    if let Err(err) = fs::rename(&engine, &target) {
                        let _ = fs::remove_dir(&slot);
                        return Err(err.into());
                    }
                    return Ok(target.canonicalize()?);
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    if let Ok(existing) = engine_directory(&slot) {
                        if provenance::verified(&store, &existing, || *cancel.borrow())
                            .ok()
                            .as_ref()
                            == Some(&origin)
                        {
                            return Ok(existing);
                        }
                    }
                }
                Err(err) => return Err(err.into()),
            }
        }
        unreachable!()
    })
    .await
    .map_err(download_error)?
}

fn version_slot(root: &Path, tag: &str, index: usize) -> PathBuf {
    if index == 0 {
        root.join(tag)
    } else {
        root.join(format!("{tag}-verified-{index}"))
    }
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
}

impl PortableRelease {
    fn origin(&self) -> Origin {
        Origin {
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
        }
    }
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
        for part in &parts {
            if !part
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
            .ok_or_else(|| download_error("官方 Release 中没有 Windows x64 便携包"))?;
        let zip = first.name == zip_name;
        Ok(Self { tag, parts, zip })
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

async fn github_bytes(client: &Client, url: &str) -> CoreResult<Vec<u8>> {
    let mut delays = GITHUB_BACKOFF.into_iter();
    loop {
        let attempt: reqwest::Result<_> = async {
            let response = client.get(url).send().await?.error_for_status()?;
            Ok((response.url().clone(), response.bytes().await?))
        }
        .await;
        match attempt {
            Ok((location, bytes)) => {
                if location.origin() != reqwest::Url::parse(url).map_err(download_error)?.origin() {
                    return Err(download_error("官方元数据重定向至其他站点"));
                }
                return Ok(bytes.to_vec());
            }
            Err(error) => retry_github_error(error, &mut delays).await?,
        }
    }
}

// Refresh from the official expanded_assets page when changing the mirror-mode version.
// https://github.com/Aivis-Project/AivisSpeech-Engine/releases/expanded_assets/1.3.1
const MIRROR_RELEASE: &str = include_str!("download/windows-x64-release.json");

async fn download_release(network: &NetworkConfig) -> CoreResult<(PortableRelease, Client)> {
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
    let pinned = network.github_proxy_prefix.as_ref().map(|_| MIRROR_RELEASE);
    let release = resolve_release(&client, RELEASE_API, RELEASES, pinned).await?;
    Ok((release, client))
}

async fn resolve_release(
    client: &Client,
    api_url: &str,
    releases: &str,
    pinned_manifest: Option<&str>,
) -> CoreResult<PortableRelease> {
    if let Some(pinned_manifest) = pinned_manifest {
        let data: ReleaseResponse = serde_json::from_str(pinned_manifest)?;
        return PortableRelease::from_assets(data.tag_name, data.assets);
    }
    let api = github_bytes(client, api_url).await;
    if let Ok(bytes) = api {
        let data: ReleaseResponse = serde_json::from_slice(&bytes)?;
        return PortableRelease::from_assets(data.tag_name, data.assets);
    }

    // The public REST API shares an unauthenticated rate limit across a proxy's users.
    let latest = github_page(client, &format!("{releases}/latest")).await?;
    let expanded_prefix = format!("{releases}/expanded_assets/");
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
    let expanded = github_page(client, &format!("{expanded_prefix}{tag}")).await?;
    let assets = release_assets_from_html(&expanded, tag);
    PortableRelease::from_assets(tag.into(), assets)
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

async fn github_page(client: &Client, url: &str) -> CoreResult<String> {
    let bytes = github_bytes(client, url).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn github_url(network: &NetworkConfig, url: &str) -> String {
    network.github_proxy_prefix.as_ref().map_or_else(
        || url.to_owned(),
        |prefix| format!("{}/{url}", prefix.trim_end_matches('/')),
    )
}

async fn download_parts(
    client: &Client,
    url_for: &impl Fn(&str) -> String,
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
        let url = url_for(&source);
        let mut delays = GITHUB_BACKOFF.into_iter();
        let (received, part_total) = loop {
            let attempt = async {
                let mut response = client.get(&url).send().await?.error_for_status()?;
                // Restart only this part after an interrupted response.
                file.set_len(downloaded).await?;
                file.seek(io::SeekFrom::Start(downloaded)).await?;
                let expected = part.size.or_else(|| response.content_length());
                let part_total =
                    total.or_else(|| (release.parts.len() == 1).then_some(expected).flatten());
                let mut hasher = Sha256::new();
                let mut received = 0;
                while let Some(chunk) = response.chunk().await? {
                    file.write_all(&chunk).await?;
                    hasher.update(&chunk);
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
                let digest = format!("sha256:{}", hex::encode(hasher.finalize()));
                if received == 0
                    || expected.is_some_and(|size| size != received)
                    || part
                        .digest
                        .as_ref()
                        .is_none_or(|expected| !expected.eq_ignore_ascii_case(&digest))
                {
                    return Err(GithubError::Local(download_error(format!(
                        "AivisSpeech 文件校验失败：{}",
                        part.name
                    ))));
                }
                Ok((received, part_total))
            }
            .await;
            match attempt {
                Ok(value) => break value,
                Err(GithubError::Local(error)) => return Err(error),
                Err(GithubError::Network(error)) => retry_github_error(error, &mut delays).await?,
            }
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

#[cfg(test)]
mod origin_tests;

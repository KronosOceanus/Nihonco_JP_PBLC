use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use nihonco_core::assets::{
    self, CudaWheel, DownloadOptions, CUDA_BIN_DIR, CUDA_ORT_DIR, CUDA_PACK_BYTES, CUDA_PACK_DIR,
    CUDA_PACK_DOWNLOAD_DIR, CUDA_PACK_ID, CUDA_WHEELS,
};
use nihonco_core::dto::DownloadProgressEvent;
use nihonco_core::{CoreError, CoreResult};

use super::{checked_managed_removal, remove_resource_path};

pub(crate) fn install(
    user_data: &Path,
    options: &DownloadOptions,
    cancelled: &AtomicBool,
    prefer_mirrors: bool,
    mut progress: impl FnMut(&DownloadProgressEvent),
) -> CoreResult<()> {
    let mut bytes = [0; CUDA_WHEELS.len()];
    let mut emit = |stage: &str, downloaded_bytes, speed_bps, error| {
        progress(&DownloadProgressEvent {
            asset_id: CUDA_PACK_ID.into(),
            downloaded_bytes,
            total_bytes: Some(CUDA_PACK_BYTES),
            speed_bps,
            stage: stage.into(),
            error,
        });
    };
    let result: CoreResult<()> = (|| {
        check_cancelled(cancelled)?;
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(asset_error("CUDA 加速包仅支持 Windows x64"));
        }
        if !options.terms_accepted {
            return Err(asset_error("请先接受 NVIDIA CUDA 许可条款"));
        }

        let root = &options.destination_dir;
        let target = root.join(CUDA_PACK_DIR);
        let existing = checked_managed_removal(user_data, &target)?;
        let staging = root.join(CUDA_PACK_DOWNLOAD_DIR);
        if existing && assets::cuda_missing_files(&target).is_empty() {
            return remove_checked(user_data, &staging);
        }

        let wheels = staging.join("wheels");
        for dir in [&staging, &wheels] {
            if checked_managed_removal(user_data, dir)? && !dir.is_dir() {
                return Err(asset_error(format!(
                    "CUDA 暂存路径不是目录：{}",
                    dir.display()
                )));
            }
        }
        fs::create_dir_all(&wheels)?;
        let options = DownloadOptions {
            destination_dir: wheels.clone(),
            ..options.clone()
        };
        let definitions = CUDA_WHEELS
            .each_ref()
            .map(|wheel| wheel.definition(prefer_mirrors));
        for (index, wheel) in CUDA_WHEELS.iter().enumerate() {
            for suffix in ["", ".part", ".lock"] {
                let path = wheels.join(format!("{}{suffix}", wheel.filename));
                if checked_managed_removal(user_data, &path)? {
                    let metadata = fs::metadata(path)?;
                    if !metadata.is_file() {
                        return Err(asset_error("CUDA 下载暂存项不是普通文件"));
                    }
                    if suffix != ".lock" {
                        bytes[index] = bytes[index].max(metadata.len().min(wheel.size));
                    }
                }
            }
        }
        for (index, definition) in definitions.iter().enumerate() {
            emit("verifying", bytes.iter().sum(), None, None);
            assets::download_asset(definition, &options, cancelled, |event| {
                bytes[index] = event.downloaded_bytes;
                if matches!(event.stage.as_str(), "downloading" | "verifying") {
                    emit(&event.stage, bytes.iter().sum(), event.speed_bps, None);
                }
            })?;
        }

        emit("extracting", CUDA_PACK_BYTES, None, None);
        let unpacked = staging.join("unpacked");
        remove_checked(user_data, &unpacked)?;
        fs::create_dir(&unpacked)?;
        let unpack: CoreResult<()> = (|| {
            for wheel in &CUDA_WHEELS {
                extract_wheel(&wheels.join(wheel.filename), wheel, &unpacked, cancelled)?;
            }
            let missing = assets::cuda_missing_files(&unpacked);
            if !missing.is_empty() {
                return Err(asset_error(format!(
                    "CUDA 加速包缺少 {}",
                    missing.join("、")
                )));
            }
            check_cancelled(cancelled)?;
            remove_checked(user_data, &target)?;
            fs::rename(&unpacked, &target)?;
            Ok(())
        })();
        if unpack.is_err() {
            remove_checked(user_data, &unpacked)?;
        }
        unpack?;
        remove_checked(user_data, &staging)
    })();
    match &result {
        Ok(()) => emit("complete", CUDA_PACK_BYTES, None, None),
        Err(error) => {
            let stage = if cancelled.load(Ordering::Relaxed) {
                "cancelled"
            } else {
                "error"
            };
            emit(stage, bytes.iter().sum(), None, Some(error.to_string()));
        }
    }
    result
}

pub(crate) fn remove(user_data: &Path, root: &Path) -> CoreResult<()> {
    remove_checked(user_data, &root.join(CUDA_PACK_DIR))?;
    remove_checked(user_data, &root.join(CUDA_PACK_DOWNLOAD_DIR))
}

fn remove_checked(user_data: &Path, path: &Path) -> CoreResult<()> {
    if checked_managed_removal(user_data, path)? {
        remove_resource_path(path)?;
    }
    Ok(())
}

fn check_cancelled(cancelled: &AtomicBool) -> CoreResult<()> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(asset_error("已取消 CUDA 加速包安装，可继续下载"));
    }
    Ok(())
}

fn asset_error(message: impl Into<String>) -> CoreError {
    CoreError::Asset(message.into())
}

fn zip_error(error: zip::result::ZipError) -> CoreError {
    asset_error(format!("无法读取 CUDA wheel：{error}"))
}

fn extract_wheel(
    archive: &Path,
    wheel: &CudaWheel,
    root: &Path,
    cancelled: &AtomicBool,
) -> CoreResult<()> {
    let mut zip = zip::ZipArchive::new(File::open(archive)?).map_err(zip_error)?;
    // Validate all entry names and types, including entries we do not extract.
    for index in 0..zip.len() {
        check_cancelled(cancelled)?;
        let entry = zip.by_index_raw(index).map_err(zip_error)?;
        let name = entry.name().trim_end_matches('/');
        if entry.enclosed_name().is_none()
            || entry.is_symlink()
            || !name.split('/').all(safe_segment)
            || entry
                .unix_mode()
                .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000 | 0o040000))
        {
            return Err(asset_error(format!(
                "CUDA wheel 包含不安全的条目：{}",
                entry.name()
            )));
        }
    }

    for index in 0..zip.len() {
        check_cancelled(cancelled)?;
        let mut entry = zip.by_index(index).map_err(zip_error)?;
        let Some(path) = (!entry.is_dir())
            .then(|| selected_path(entry.name(), wheel))
            .flatten()
        else {
            continue;
        };
        let target = root.join(path);
        fs::create_dir_all(target.parent().expect("selected wheel member has a parent"))?;
        let mut output = File::options().write(true).create_new(true).open(target)?;
        let mut buf = [0; 64 * 1024];
        loop {
            check_cancelled(cancelled)?;
            let count = entry.read(&mut buf)?;
            if count == 0 {
                break;
            }
            output.write_all(&buf[..count])?;
        }
        output.sync_all()?;
    }
    Ok(())
}

fn safe_segment(segment: &str) -> bool {
    // ZIP paths only use '/', even when the archive is read on Windows.
    !segment.is_empty()
        && !segment.ends_with(['.', ' '])
        && !segment.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
        && !segment.chars().any(char::is_control)
        && nihonco_core::assets::whisper_model_filename(segment).is_ok()
}

fn selected_path(name: &str, wheel: &CudaWheel) -> Option<PathBuf> {
    if let Some(file) = wheel
        .nvidia_bin
        .and_then(|prefix| name.strip_prefix(prefix))
    {
        if !file.contains('/') && file.ends_with(".dll") {
            return Some(Path::new(CUDA_BIN_DIR).join(file));
        }
    }

    let first = name.split('/').next()?;
    let basename = name.rsplit('/').next()?.to_ascii_lowercase();
    let license = basename.starts_with("license")
        || basename.starts_with("copying")
        || basename.contains("notice");
    if first.ends_with(".dist-info")
        || license
        || (wheel.nvidia_bin.is_none()
            && (name.starts_with(&format!("{CUDA_ORT_DIR}/")) || name == "onnxruntime/__init__.py"))
    {
        return Some(PathBuf::from(name));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use nihonco_core::dto::AssetStatus;
    use zip::write::SimpleFileOptions;

    fn wheel_fixture(path: &Path, entries: &[(&str, &[u8])], symlink: Option<&str>) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, bytes) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        if let Some(name) = symlink {
            zip.add_symlink(name, "../../outside", SimpleFileOptions::default())
                .unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn wheel_extraction_keeps_runtime_and_upstream_notices() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("mock.zip");
        let destination = root.path().join("pack");
        wheel_fixture(
            &archive,
            &[
                ("nvidia/cuda_runtime/bin/cudart64_12.dll", b"runtime"),
                ("nvidia/cuda_runtime/include/cuda.h", b"header"),
                ("nvidia_cuda_runtime.dist-info/License.txt", b"license"),
                ("nvidia_cuda_runtime.dist-info/METADATA", b"metadata"),
            ],
            None,
        );
        let cancelled = AtomicBool::new(false);
        extract_wheel(&archive, &CUDA_WHEELS[0], &destination, &cancelled).unwrap();
        assert_eq!(
            fs::read(destination.join("bin/cudart64_12.dll")).unwrap(),
            b"runtime"
        );
        assert!(destination
            .join("nvidia_cuda_runtime.dist-info/License.txt")
            .is_file());
        assert!(destination
            .join("nvidia_cuda_runtime.dist-info/METADATA")
            .is_file());
        assert!(!destination.join("nvidia").exists());

        wheel_fixture(
            &archive,
            &[
                ("onnxruntime/capi/onnxruntime.dll", b"runtime"),
                ("onnxruntime/capi/onnxruntime_pybind11_state.pyd", b"python"),
                ("onnxruntime/__init__.py", b"package entry"),
                ("onnxruntime/ThirdPartyNotices.txt", b"notice"),
                ("onnxruntime/tools/unneeded", b"tool"),
            ],
            None,
        );
        extract_wheel(&archive, &CUDA_WHEELS[5], &destination, &cancelled).unwrap();
        assert!(destination
            .join("onnxruntime/capi/onnxruntime_pybind11_state.pyd")
            .is_file());
        assert!(destination
            .join("onnxruntime/ThirdPartyNotices.txt")
            .is_file());
        assert!(!destination.join("onnxruntime/tools").exists());
        cancelled.store(true, Ordering::Relaxed);
        assert!(
            extract_wheel(&archive, &CUDA_WHEELS[5], &destination, &cancelled)
                .unwrap_err()
                .to_string()
                .contains("取消")
        );
    }

    #[test]
    fn wheel_rejects_traversal_absolute_windows_paths_and_links_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("mock.zip");
        let destination = root.path().join("pack");
        for name in [
            "../outside",
            "/absolute",
            "C:/absolute",
            r"dir\bad",
            "dir/NUL.txt",
            "dir/item:stream",
        ] {
            wheel_fixture(
                &archive,
                &[
                    ("nvidia/cuda_runtime/bin/cudart64_12.dll", b"runtime"),
                    (name, b"unsafe"),
                ],
                None,
            );
            assert!(
                extract_wheel(
                    &archive,
                    &CUDA_WHEELS[0],
                    &destination,
                    &AtomicBool::new(false)
                )
                .is_err(),
                "{name}"
            );
            assert!(!destination.exists());
        }
        wheel_fixture(
            &archive,
            &[],
            Some("nvidia/cuda_runtime/bin/cudart64_12.dll"),
        );
        assert!(extract_wheel(
            &archive,
            &CUDA_WHEELS[0],
            &destination,
            &AtomicBool::new(false)
        )
        .is_err());
        assert!(!destination.exists());
    }

    fn status(root: &Path) -> AssetStatus {
        assets::scan_assets(root)
            .unwrap()
            .into_iter()
            .find(|item| item.id == CUDA_PACK_ID)
            .unwrap()
            .status
    }

    #[test]
    fn deleting_a_partial_pack_removes_the_resumable_download() {
        let root = tempfile::tempdir().unwrap();
        let assets = root.path().join("assets");
        let staged = assets.join(CUDA_PACK_DOWNLOAD_DIR).join("wheels");
        fs::create_dir_all(&staged).unwrap();
        fs::write(staged.join("fixture.whl.part"), b"part").unwrap();
        assert_eq!(status(&assets), AssetStatus::Error);
        remove(root.path(), &assets).unwrap();
        assert_eq!(status(&assets), AssetStatus::NotInstalled);
        assert!(fs::read_dir(assets).unwrap().next().is_none());
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    #[ignore = "requires NIHONCO_TEST_CUDA_WHEELS with the six official wheel files"]
    fn cached_official_wheels_install_scan_and_uninstall_offline() {
        let root = tempfile::tempdir().unwrap();
        let source = PathBuf::from(std::env::var_os("NIHONCO_TEST_CUDA_WHEELS").unwrap());
        let assets = root.path().join("assets");
        let cache = assets.join(CUDA_PACK_DOWNLOAD_DIR).join("wheels");
        fs::create_dir_all(&cache).unwrap();
        for wheel in CUDA_WHEELS {
            fs::hard_link(source.join(wheel.filename), cache.join(wheel.filename)).unwrap();
        }
        let cancelled = AtomicBool::new(false);
        let mut options = DownloadOptions::new(&assets);
        assert!(install(root.path(), &options, &cancelled, true, |_| {})
            .unwrap_err()
            .to_string()
            .contains("许可"));
        options.terms_accepted = true;
        options.http_proxy = Some("http://127.0.0.1:1".into());
        let mut stages = Vec::new();
        install(root.path(), &options, &cancelled, true, |event| {
            stages.push(event.stage.clone())
        })
        .unwrap();
        assert!(!stages.iter().any(|stage| stage == "downloading"));
        assert_eq!(stages.last().map(String::as_str), Some("complete"));
        assert_eq!(status(&assets), AssetStatus::Installed);
        assert!(assets
            .join(CUDA_PACK_DIR)
            .join("onnxruntime/ThirdPartyNotices.txt")
            .is_file());
        assert!(!cache.exists());
        let pack = assets.join(CUDA_PACK_DIR);
        if let Some(engine) = std::env::var_os("NIHONCO_TEST_CUDA_ENGINE") {
            smoke_test_managed_engines(root.path(), &pack, Path::new(&engine));
        }
        fs::remove_file(pack.join("bin/nvrtc64_120_0.dll")).unwrap();
        assert_eq!(
            nihonco_core::assets::cuda_missing_files(&pack),
            ["nvrtc64_120_0.dll"]
        );
        assert_eq!(status(&assets), AssetStatus::Error);
        remove(root.path(), &assets).unwrap();
        assert_eq!(status(&assets), AssetStatus::NotInstalled);
        assert!(fs::read_dir(assets).unwrap().next().is_none());
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn smoke_test_managed_engines(root: &Path, pack: &Path, cuda_engine: &Path) {
        use crate::aivis_runtime::AivisRuntime;
        use nihonco_core::dto::AivisConfig;
        use std::net::TcpListener;
        use std::sync::Arc;

        let directml = PathBuf::from(std::env::var_os("NIHONCO_TEST_DIRECTML_ENGINE").unwrap());
        let runtime = Arc::new(
            AivisRuntime::new(root.join("proofs"), None, None).with_cuda_assets(root.to_owned()),
        );
        runtime.select_local_directory(&directml).unwrap();
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut config = AivisConfig {
            engine_dir: Some(directml.display().to_string()),
            cuda_engine_dir: Some(cuda_engine.display().to_string()),
            port,
            prefer_cuda: true,
            ..Default::default()
        };
        let inherited_path = std::env::var_os("PATH");
        let inspected = serde_json::to_value(runtime.inspect_cuda(&config)).unwrap();
        println!("CUDA inspection: {inspected}");
        assert_eq!(inspected["driverSupported"], true);
        assert_eq!(inspected["nvrtcReady"], true);
        assert_eq!(inspected["engineReady"], true);
        let actual = serde_json::to_value(runtime.start(&config, None)).unwrap();
        assert_eq!(actual["activeBackend"], "cuda", "{actual}");
        assert_eq!(actual["phase"], "running");
        println!("CUDA warm-up confirmed at {}", actual["endpoint"]);
        runtime.stop();

        let crash = root.join("crash");
        fs::create_dir(&crash).unwrap();
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        fs::copy(system.join("System32/where.exe"), crash.join("run.exe")).unwrap();
        config.cuda_engine_dir = Some(crash.display().to_string());
        let actual = serde_json::to_value(runtime.start(&config, None)).unwrap();
        assert_eq!(actual["phase"], "running", "{actual}");
        assert_eq!(actual["activeBackend"], "directml", "{actual}");
        let notice = actual["fallbackNotice"].as_str().unwrap();
        assert!(notice.contains("退出码"), "{notice}");
        println!("CUDA child exit: {notice}");
        runtime.stop();

        let nvrtc = pack.join("bin/nvrtc64_120_0.dll");
        let moved = nvrtc.with_extension("disabled");
        fs::rename(&nvrtc, &moved).unwrap();
        let actual = serde_json::to_value(runtime.start(&config, None)).unwrap();
        fs::rename(moved, nvrtc).unwrap();
        assert_eq!(actual["phase"], "running", "{actual}");
        assert_eq!(actual["activeBackend"], "directml", "{actual}");
        let notice = actual["fallbackNotice"].as_str().unwrap();
        assert!(notice.contains("NVRTC"), "{notice}");
        println!("CUDA preflight: {notice}");
        runtime
            .uninstall(&root.join("managed"), root, Some(&directml), false)
            .unwrap();
        assert_eq!(std::env::var_os("PATH"), inherited_path);
    }
}

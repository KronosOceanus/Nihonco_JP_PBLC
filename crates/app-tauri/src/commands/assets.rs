use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use nihonco_audio::asr_reazon;
use nihonco_core::assets::{self, AssetDefinition, DownloadOptions};
use nihonco_core::dto::{
    AppConfig, AssetKind, AssetManifestItem, AssetPathsDto, AvatarMode, DownloadProgressEvent,
    DroppedImportItem, DroppedImportReport, DroppedResourceKind, LogEntry, V1ImportRequest,
    V1ImportSummary,
};
use nihonco_core::{ApiError, CoreError, CoreResult};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Emitter, Manager, State};
use zip::ZipArchive;

use super::{database_worker, dto::CacheClearSummaryDto};
use crate::{window, AppState};

const ASSET_DOWNLOAD_PROGRESS: &str = "asset-download-progress";

#[tauri::command]
#[specta::specta]
pub async fn list_asset_manifest(app: AppHandle) -> Result<Vec<AssetManifestItem>, ApiError> {
    asset_worker(move || app.state::<AppState>().scan_asset_manifest()).await
}

#[tauri::command]
#[specta::specta]
pub async fn download_asset(
    app: AppHandle,
    asset_id: String,
    terms_accepted: bool,
) -> Result<Option<String>, ApiError> {
    asset_worker(move || {
        let mut definition = asset_definition(&asset_id)?;
        let state = app.state::<AppState>();
        let kind = definition.manifest.kind;
        let network = state.core.get_config()?.network;
        let options = DownloadOptions {
            destination_dir: state.asset_destination(kind),
            http_proxy: network.http_proxy,
            github_proxy_prefix: network.github_proxy_prefix,
            terms_accepted,
        };
        let download = state.begin_download(asset_id.clone())?;
        if matches!(kind, AssetKind::WhisperModel | AssetKind::SileroVadModel)
            && !network.prefer_hf_mirror
        {
            definition.sources.reverse();
        }
        let mut last_progress = None::<Instant>;
        let mut progress = |event: &DownloadProgressEvent| {
            if event.stage != "downloading"
                || last_progress.is_none_or(|last| last.elapsed() >= Duration::from_millis(100))
            {
                last_progress = Some(Instant::now());
                let _ = app.emit(ASSET_DOWNLOAD_PROGRESS, event);
            }
        };
        if kind == AssetKind::ReazonSpeechModel {
            assets::download_reazon_model(
                &definition,
                &options,
                &download.cancelled,
                network.prefer_hf_mirror,
                progress,
            )?;
            let selected = state.core.get_config()?.asr.reazon_variant;
            return Ok(if selected.asset_id() == asset_id {
                reload_engine(&app, kind)
            } else {
                None
            });
        }
        let archive =
            assets::download_asset(&definition, &options, &download.cancelled, |event| {
                if matches!(kind, AssetKind::LinderaDict | AssetKind::OpenJtalkDict)
                    && event.stage == "complete"
                {
                    progress(&DownloadProgressEvent {
                        stage: "verifying".into(),
                        ..event.clone()
                    });
                } else {
                    progress(event);
                }
            })?;
        if matches!(kind, AssetKind::LinderaDict | AssetKind::OpenJtalkDict) {
            if kind == AssetKind::LinderaDict {
                state.install_ipadic(&archive, &download.cancelled)?;
            } else {
                state.install_open_jtalk(&archive, &download.cancelled)?;
            }
            let _ = fs::remove_file(&archive);
            progress(&DownloadProgressEvent {
                asset_id,
                stage: "complete".into(),
                downloaded_bytes: definition.manifest.size_bytes,
                total_bytes: Some(definition.manifest.size_bytes),
                speed_bps: None,
                error: None,
            });
        } else {
            install_asr_archive(kind, &archive, &download.cancelled)?;
        }
        Ok(reload_engine(&app, kind))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_asset_download(app: AppHandle, asset_id: String) -> Result<bool, ApiError> {
    asset_worker(move || app.state::<AppState>().cancel_download(&asset_id)).await
}

#[tauri::command]
#[specta::specta]
pub async fn import_local_asset(
    app: AppHandle,
    asset_id: String,
    source_path: String,
) -> Result<Option<String>, ApiError> {
    let definition = asset_definition(&asset_id)?;
    let kind = definition.manifest.kind;
    asset_worker(move || {
        let state = app.state::<AppState>();
        let _import = state.begin_asset_import(asset_id)?;
        if kind == AssetKind::LinderaDict {
            state.install_ipadic(Path::new(&source_path), &AtomicBool::new(false))?;
            return Ok(reload_engine(&app, kind));
        }
        if kind == AssetKind::ReazonSpeechModel {
            return Err(CoreError::Asset(
                "请从资源中心下载 ReazonSpeech 模型".into(),
            ));
        }
        let destination = state.asset_destination(kind);
        let archive = assets::import_local_asset(source_path, &definition, destination)?;
        if kind == AssetKind::OpenJtalkDict {
            state.install_open_jtalk(&archive, &AtomicBool::new(false))?;
            let _ = fs::remove_file(&archive);
        } else {
            install_asr_archive(kind, &archive, &AtomicBool::new(false))?;
        }
        Ok(reload_engine(&app, kind))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_voicevox_pack(app: AppHandle, asset_id: String) -> Result<AppConfig, ApiError> {
    let definition = asset_definition(&asset_id)?;
    if definition.manifest.kind != AssetKind::VoicevoxVvm {
        return Err(CoreError::InvalidInput("只能删除内置目录中的 VOICEVOX 语音包".into()).into());
    }
    remove_asset(app, definition).await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_asset(app: AppHandle, asset_id: String) -> Result<AppConfig, ApiError> {
    remove_asset(app, asset_definition(&asset_id)?).await
}

async fn remove_asset(app: AppHandle, definition: AssetDefinition) -> Result<AppConfig, ApiError> {
    asset_worker(move || {
        let config = app.state::<AppState>().delete_asset(&definition)?;
        match definition.manifest.kind {
            AssetKind::VoicevoxVvm | AssetKind::OpenJtalkDict => {
                let _ = app.emit("voicevox-catalog-updated", ());
            }
            AssetKind::WhisperModel
            | AssetKind::ReazonSpeechModel
            | AssetKind::SherpaOnnxRuntime
            | AssetKind::SileroVadModel => {
                let _ = app.emit(crate::runtime::ASR_ENGINE_UPDATED, ());
            }
            _ => {}
        }
        let _ = app.emit(window::PET_CONFIG_UPDATED, ());
        Ok(config)
    })
    .await
}

fn asset_definition(id: &str) -> CoreResult<AssetDefinition> {
    assets::builtin_asset_definitions()
        .into_iter()
        .chain(assets::asr_asset_definitions())
        .find(|definition| definition.manifest.id == id)
        .ok_or_else(|| CoreError::Asset(format!("未知资源：{id}")))
}

fn install_asr_archive(kind: AssetKind, archive: &Path, cancelled: &AtomicBool) -> CoreResult<()> {
    if assets::asr_archive_dir(kind).is_some() {
        asr_reazon::install_archive(kind, archive, cancelled)?;
        let _ = fs::remove_file(archive);
    }
    Ok(())
}

fn reload_engine(app: &AppHandle, kind: AssetKind) -> Option<String> {
    match app.state::<AppState>().reload_asset_engine(kind) {
        Ok(()) => {
            let _ = app.emit_to("pet", window::PET_CONFIG_UPDATED, ());
            if matches!(kind, AssetKind::VoicevoxVvm | AssetKind::OpenJtalkDict) {
                let _ = app.emit_to("settings", "voicevox-catalog-updated", ());
            }
            if matches!(
                kind,
                AssetKind::WhisperModel
                    | AssetKind::ReazonSpeechModel
                    | AssetKind::SherpaOnnxRuntime
                    | AssetKind::SileroVadModel
            ) {
                let _ = app.emit_to("pet", crate::runtime::ASR_ENGINE_UPDATED, ());
                let _ = app.emit_to("settings", crate::runtime::ASR_ENGINE_UPDATED, ());
            }
            None
        }
        Err(error) => Some(error.to_string()),
    }
}

#[tauri::command]
#[specta::specta]
pub async fn get_asset_paths(app: AppHandle) -> Result<AssetPathsDto, ApiError> {
    asset_worker(move || Ok(app.state::<AppState>().asset_paths())).await
}

#[tauri::command]
#[specta::specta]
pub async fn open_models_dir(app: AppHandle, subdir: Option<String>) -> Result<(), ApiError> {
    asset_worker(move || app.state::<AppState>().open_models_dir(subdir.as_deref())).await
}

async fn asset_worker<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    Ok(spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Asset(format!("asset worker failed: {error}")))??)
}

#[tauri::command]
#[specta::specta]
pub async fn import_v1_data(
    app: AppHandle,
    mut req: V1ImportRequest,
) -> Result<V1ImportSummary, ApiError> {
    database_worker(app, move |state| {
        #[cfg(windows)]
        if let Some(relative) = req.v1_data_dir.strip_prefix(r"%APPDATA%\") {
            let roaming = std::env::var_os("APPDATA")
                .ok_or_else(|| CoreError::Config("找不到 APPDATA 目录".into()))?;
            req.v1_data_dir = Path::new(&roaming)
                .join(relative)
                .to_string_lossy()
                .into_owned();
        }
        state.core.import_v1_data(&req)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn list_recent_logs(
    state: State<'_, AppState>,
    limit: u32,
) -> Result<Vec<LogEntry>, ApiError> {
    let core = state.core.clone();
    asset_worker(move || core.list_recent_logs(limit)).await
}

#[tauri::command]
#[specta::specta]
pub async fn open_data_dir(app: AppHandle) -> Result<(), ApiError> {
    asset_worker(move || app.state::<AppState>().open_data_dir()).await
}

#[tauri::command]
#[specta::specta]
pub async fn clear_app_cache(app: AppHandle) -> Result<CacheClearSummaryDto, ApiError> {
    database_worker(app, AppState::clear_app_cache).await
}

#[tauri::command]
#[specta::specta]
pub async fn export_data_backup(app: AppHandle, target_dir: String) -> Result<String, ApiError> {
    asset_worker(move || {
        let path = app
            .state::<AppState>()
            .export_data_backup(Path::new(target_dir.trim()))?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn import_dropped_resources(
    app: AppHandle,
    paths: Vec<String>,
) -> Result<DroppedImportReport, ApiError> {
    asset_worker(move || {
        let state = app.state::<AppState>();
        let mut items: Vec<DroppedImportItem> = Vec::new();
        let mut need_reload_tts = false;
        let mut need_reload_asr = false;
        let mut updated_live2d = false;

        for raw in paths {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let path = Path::new(trimmed);
            let mut produced = import_single_dropped_path(
                &state,
                path,
                &mut need_reload_tts,
                &mut need_reload_asr,
                &mut updated_live2d,
            );
            items.append(&mut produced);
        }

        let mut reloaded_tts = false;
        let mut reloaded_asr = false;
        if need_reload_tts {
            reloaded_tts = reload_engine(&app, AssetKind::VoicevoxVvm).is_none();
        }
        if need_reload_asr {
            reloaded_asr = reload_engine(&app, AssetKind::WhisperModel).is_none();
        }
        if updated_live2d {
            let _ = app.emit_to("pet", window::PET_CONFIG_UPDATED, ());
            let _ = app.emit_to("settings", "pet-ui-config-updated", ());
        }

        let imported_count = items.iter().filter(|i| i.ok).count() as u32;
        let failed_count = items.iter().filter(|i| !i.ok).count() as u32;

        Ok(DroppedImportReport {
            items,
            imported_count,
            failed_count,
            reloaded_tts,
            reloaded_asr,
            updated_live2d,
        })
    })
    .await
}

const MAX_DROP_ZIP_EXTRACT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const CORE_JS_FILENAME: &str = "live2dcubismcore.min.js";

fn import_single_dropped_path(
    state: &AppState,
    path: &Path,
    need_reload_tts: &mut bool,
    need_reload_asr: &mut bool,
    updated_live2d: &mut bool,
) -> Vec<DroppedImportItem> {
    let source_str = path.to_string_lossy().into_owned();
    let label = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&source_str)
        .to_string();

    let Ok(meta) = fs::symlink_metadata(path) else {
        return vec![DroppedImportItem {
            source_path: source_str,
            kind: DroppedResourceKind::Unknown,
            label,
            target_path: None,
            ok: false,
            message: "找不到拖入的文件或文件夹，请确认路径有效".into(),
        }];
    };

    if meta.is_dir() {
        return import_dropped_directory(
            state,
            path,
            need_reload_tts,
            need_reload_asr,
            updated_live2d,
        );
    }
    if !meta.is_file() {
        return vec![DroppedImportItem {
            source_path: source_str,
            kind: DroppedResourceKind::Unknown,
            label,
            target_path: None,
            ok: false,
            message: "仅支持拖入普通文件或资源文件夹".into(),
        }];
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let lower_name = file_name.to_ascii_lowercase();

    if lower_name == CORE_JS_FILENAME {
        return vec![do_import_live2d_core(state, path, updated_live2d)];
    }
    if lower_name.ends_with(".model3.json") {
        return do_import_live2d_models(state, path, updated_live2d);
    }
    if lower_name.ends_with(".vvm") {
        return vec![do_import_voicevox_vvm(
            state,
            path,
            file_name,
            need_reload_tts,
        )];
    }
    if lower_name.ends_with(".bin") {
        return vec![do_import_whisper_bin(
            state,
            path,
            file_name,
            need_reload_asr,
        )];
    }
    if lower_name.ends_with(".zip") {
        return import_dropped_zip(
            state,
            path,
            need_reload_tts,
            need_reload_asr,
            updated_live2d,
        );
    }

    vec![DroppedImportItem {
        source_path: source_str,
        kind: DroppedResourceKind::Unknown,
        label,
        target_path: None,
        ok: false,
        message: "无法识别该文件类型。支持拖入：Cubism SDK ZIP / live2dcubismcore.min.js、Live2D 模型 ZIP/文件夹/.model3.json、Whisper .bin/.zip、VOICEVOX .vvm/.zip".into(),
    }]
}

fn import_dropped_directory(
    state: &AppState,
    dir: &Path,
    need_reload_tts: &mut bool,
    need_reload_asr: &mut bool,
    updated_live2d: &mut bool,
) -> Vec<DroppedImportItem> {
    let mut has_model = false;
    let mut core_js: Option<PathBuf> = None;
    let mut asset_files: Vec<PathBuf> = Vec::new();
    scan_dir_for_resources(dir, 0, &mut has_model, &mut core_js, &mut asset_files);

    let mut out = Vec::new();
    if let Some(core) = core_js {
        out.push(do_import_live2d_core(state, &core, updated_live2d));
    }
    if has_model {
        out.extend(do_import_live2d_models(state, dir, updated_live2d));
    }
    if out.is_empty() && !asset_files.is_empty() {
        for file in asset_files {
            out.extend(import_single_dropped_path(
                state,
                &file,
                need_reload_tts,
                need_reload_asr,
                updated_live2d,
            ));
        }
    }
    if out.is_empty() {
        let source_str = dir.to_string_lossy().into_owned();
        let label = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&source_str)
            .to_string();
        out.push(DroppedImportItem {
            source_path: source_str,
            kind: DroppedResourceKind::Unknown,
            label,
            target_path: None,
            ok: false,
            message: "该文件夹中未找到可导入的 Live2D 模型（.model3.json）、Cubism Core、Whisper（.bin）或 VOICEVOX（.vvm）资源".into(),
        });
    }
    out
}

fn scan_dir_for_resources(
    dir: &Path,
    depth: usize,
    has_model: &mut bool,
    core_js: &mut Option<PathBuf>,
    asset_files: &mut Vec<PathBuf>,
) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            scan_dir_for_resources(&path, depth + 1, has_model, core_js, asset_files);
        } else if meta.is_file() {
            let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if lower.ends_with(".model3.json") {
                *has_model = true;
            } else if lower == CORE_JS_FILENAME && core_js.is_none() {
                *core_js = Some(path);
            } else if lower.ends_with(".vvm") || lower.ends_with(".bin") {
                asset_files.push(path);
            }
        }
    }
}

fn import_dropped_zip(
    state: &AppState,
    zip_path: &Path,
    need_reload_tts: &mut bool,
    need_reload_asr: &mut bool,
    updated_live2d: &mut bool,
) -> Vec<DroppedImportItem> {
    let source_str = zip_path.to_string_lossy().into_owned();
    let label = zip_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&source_str)
        .to_string();

    let file = match File::open(zip_path) {
        Ok(f) => f,
        Err(err) => {
            return vec![DroppedImportItem {
                source_path: source_str,
                kind: DroppedResourceKind::Unknown,
                label,
                target_path: None,
                ok: false,
                message: format!("无法打开 ZIP 文件：{err}"),
            }];
        }
    };
    let mut archive = match ZipArchive::new(file) {
        Ok(a) => a,
        Err(err) => {
            return vec![DroppedImportItem {
                source_path: source_str,
                kind: DroppedResourceKind::Unknown,
                label,
                target_path: None,
                ok: false,
                message: format!("ZIP 文件已损坏或格式不支持：{err}"),
            }];
        }
    };

    let mut has_core = false;
    let mut has_model = false;
    let mut vvm_entries: Vec<(usize, String)> = Vec::new();
    let mut bin_entries: Vec<(usize, String)> = Vec::new();

    for idx in 0..archive.len() {
        let Ok(entry) = archive.by_index(idx) else {
            continue;
        };
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let Some(fname) = enclosed.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = fname.to_ascii_lowercase();
        if lower == CORE_JS_FILENAME {
            has_core = true;
        } else if lower.ends_with(".model3.json") {
            has_model = true;
        } else if lower.ends_with(".vvm") {
            vvm_entries.push((idx, fname.to_string()));
        } else if lower.ends_with(".bin") {
            bin_entries.push((idx, fname.to_string()));
        }
    }

    let mut out = Vec::new();
    if has_core {
        out.push(do_import_live2d_core(state, zip_path, updated_live2d));
    }
    if has_model {
        out.extend(do_import_live2d_models(state, zip_path, updated_live2d));
    }

    if !vvm_entries.is_empty() || !bin_entries.is_empty() {
        let temp_dir = std::env::temp_dir().join(format!(
            "nihonco-drop-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        if fs::create_dir_all(&temp_dir).is_ok() {
            for (idx, fname) in vvm_entries {
                if let Some(extracted) = extract_zip_entry_to(&mut archive, idx, &temp_dir, &fname)
                {
                    out.push(do_import_voicevox_vvm(
                        state,
                        &extracted,
                        &fname,
                        need_reload_tts,
                    ));
                }
            }
            for (idx, fname) in bin_entries {
                if let Some(extracted) = extract_zip_entry_to(&mut archive, idx, &temp_dir, &fname)
                {
                    out.push(do_import_whisper_bin(
                        state,
                        &extracted,
                        &fname,
                        need_reload_asr,
                    ));
                }
            }
            let _ = fs::remove_dir_all(&temp_dir);
        }
    }

    if out.is_empty() {
        out.push(DroppedImportItem {
            source_path: source_str,
            kind: DroppedResourceKind::Unknown,
            label,
            target_path: None,
            ok: false,
            message:
                "该 ZIP 中未找到 live2dcubismcore.min.js、.model3.json、.vvm 或 Whisper .bin 文件"
                    .into(),
        });
    }
    out
}

fn extract_zip_entry_to(
    archive: &mut ZipArchive<File>,
    idx: usize,
    temp_dir: &Path,
    file_name: &str,
) -> Option<PathBuf> {
    let entry = archive.by_index(idx).ok()?;
    let target = temp_dir.join(file_name);
    let mut out = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&target)
        .ok()?;
    let written = io::copy(&mut entry.take(MAX_DROP_ZIP_EXTRACT_BYTES + 1), &mut out).ok()?;
    if written == 0 || written > MAX_DROP_ZIP_EXTRACT_BYTES {
        let _ = fs::remove_file(&target);
        return None;
    }
    Some(target)
}

fn do_import_live2d_core(
    state: &AppState,
    source: &Path,
    updated_live2d: &mut bool,
) -> DroppedImportItem {
    let source_str = source.to_string_lossy().into_owned();
    match state.live2d.import_core(source, |target| {
        let target_str = target.to_string_lossy().into_owned();
        state.edit_avatar(|avatar| {
            if avatar.cubism_core_path.is_none() && avatar.live2d_model_path.is_some() {
                avatar.mode = AvatarMode::Live2d;
            }
            avatar.cubism_core_path = Some(target_str.clone());
        })?;
        Ok(target_str)
    }) {
        Ok(target_path) => {
            *updated_live2d = true;
            DroppedImportItem {
                source_path: source_str,
                kind: DroppedResourceKind::Live2dCore,
                label: "Live2D Cubism Core 播放引擎".into(),
                target_path: Some(target_path),
                ok: true,
                message: "已解压并保存到 Nihonco 本地资源目录，完成后可安心删除原下载文件".into(),
            }
        }
        Err(err) => DroppedImportItem {
            source_path: source_str,
            kind: DroppedResourceKind::Live2dCore,
            label: "Live2D Cubism Core 播放引擎".into(),
            target_path: None,
            ok: false,
            message: err.to_string(),
        },
    }
}

fn do_import_live2d_models(
    state: &AppState,
    source: &Path,
    updated_live2d: &mut bool,
) -> Vec<DroppedImportItem> {
    let source_str = source.to_string_lossy().into_owned();
    let label = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&source_str)
        .to_string();
    match state.live2d.import_models(source, |models| {
        if let Some(primary) = models.first() {
            state.edit_avatar(|avatar| {
                avatar.live2d_model_path = Some(primary.path.to_string_lossy().into_owned());
                if avatar.cubism_core_path.is_some() {
                    avatar.mode = AvatarMode::Live2d;
                }
            })?;
        }
        Ok(models
            .iter()
            .map(|m| (m.name.clone(), m.path.to_string_lossy().into_owned()))
            .collect::<Vec<_>>())
    }) {
        Ok(imported) => {
            *updated_live2d = true;
            imported
                .into_iter()
                .map(|(name, path)| DroppedImportItem {
                    source_path: source_str.clone(),
                    kind: DroppedResourceKind::Live2dModel,
                    label: format!("Live2D 模型：{name}"),
                    target_path: Some(path),
                    ok: true,
                    message: "已解压并保存到 Nihonco 本地模型库（自动跳过工程文件），完成后可安心删除原下载文件".into(),
                })
                .collect()
        }
        Err(err) => vec![DroppedImportItem {
            source_path: source_str,
            kind: DroppedResourceKind::Live2dModel,
            label: format!("Live2D 模型：{label}"),
            target_path: None,
            ok: false,
            message: err.to_string(),
        }],
    }
}

fn do_import_voicevox_vvm(
    state: &AppState,
    source: &Path,
    file_name: &str,
    need_reload_tts: &mut bool,
) -> DroppedImportItem {
    let source_str = source.to_string_lossy().into_owned();
    let dest_dir = state.asset_destination(AssetKind::VoicevoxVvm);
    let builtin = assets::builtin_asset_definitions().into_iter().find(|def| {
        def.manifest.kind == AssetKind::VoicevoxVvm
            && def
                .manifest
                .local_path
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(file_name))
    });

    let res: CoreResult<PathBuf> = if let Some(def) = builtin {
        let _guard = state.begin_asset_import(def.manifest.id.clone());
        assets::import_local_asset(source, &def, &dest_dir)
    } else {
        copy_custom_asset_file(source, &dest_dir, file_name)
    };

    match res {
        Ok(target) => {
            *need_reload_tts = true;
            DroppedImportItem {
                source_path: source_str,
                kind: DroppedResourceKind::VoicevoxVvm,
                label: format!("VOICEVOX 语音包：{file_name}"),
                target_path: Some(target.to_string_lossy().into_owned()),
                ok: true,
                message: "已复制到 Nihonco 语音包目录并热重载，完成后可安心删除原下载文件".into(),
            }
        }
        Err(err) => DroppedImportItem {
            source_path: source_str,
            kind: DroppedResourceKind::VoicevoxVvm,
            label: format!("VOICEVOX 语音包：{file_name}"),
            target_path: None,
            ok: false,
            message: err.to_string(),
        },
    }
}

fn do_import_whisper_bin(
    state: &AppState,
    source: &Path,
    file_name: &str,
    need_reload_asr: &mut bool,
) -> DroppedImportItem {
    let source_str = source.to_string_lossy().into_owned();
    let dest_dir = state.asset_destination(AssetKind::WhisperModel);
    let builtin = assets::builtin_asset_definitions().into_iter().find(|def| {
        def.manifest.kind == AssetKind::WhisperModel
            && def
                .manifest
                .local_path
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(file_name))
    });

    let res: CoreResult<PathBuf> = if let Some(def) = builtin {
        let _guard = state.begin_asset_import(def.manifest.id.clone());
        assets::import_local_asset(source, &def, &dest_dir)
    } else if file_name.to_ascii_lowercase().starts_with("ggml-") {
        copy_custom_asset_file(source, &dest_dir, file_name)
    } else {
        Err(CoreError::Asset(
            "未识别为 Whisper 模型文件（文件名应为 ggml-*.bin，例如 ggml-small-q5_1.bin）".into(),
        ))
    };

    match res {
        Ok(target) => {
            *need_reload_asr = true;
            DroppedImportItem {
                source_path: source_str,
                kind: DroppedResourceKind::WhisperModel,
                label: format!("Whisper 语音识别模型：{file_name}"),
                target_path: Some(target.to_string_lossy().into_owned()),
                ok: true,
                message: "已复制到 Nihonco 本地模型目录并热重载，完成后可安心删除原下载文件".into(),
            }
        }
        Err(err) => DroppedImportItem {
            source_path: source_str,
            kind: DroppedResourceKind::WhisperModel,
            label: format!("Whisper 语音识别模型：{file_name}"),
            target_path: None,
            ok: false,
            message: err.to_string(),
        },
    }
}

fn copy_custom_asset_file(source: &Path, dest_dir: &Path, file_name: &str) -> CoreResult<PathBuf> {
    if file_name.is_empty()
        || file_name.contains(['/', '\\', ':', '\0'])
        || file_name == "."
        || file_name == ".."
    {
        return Err(CoreError::Asset("文件名包含不安全字符".into()));
    }
    fs::create_dir_all(dest_dir)?;
    let target = dest_dir.join(file_name);
    let temp = dest_dir.join(format!("{file_name}.drop.{}.part", std::process::id()));
    let mut input = File::open(source)?;
    let meta = input.metadata()?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(CoreError::Asset("导入文件为空或不是普通文件".into()));
    }
    let mut output = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temp)?;
    let copy_res = io::copy(&mut input, &mut output).and_then(|_| output.sync_all());
    drop(output);
    if let Err(err) = copy_res {
        let _ = fs::remove_file(&temp);
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        return Err(err.into());
    }
    Ok(target)
}

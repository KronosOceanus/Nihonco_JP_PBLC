use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use nihonco_audio::asr_reazon;
use nihonco_core::assets::{self, AssetDefinition, DownloadOptions};
use nihonco_core::dto::{
    AppConfig, AssetKind, AssetManifestItem, AssetPathsDto, DownloadProgressEvent,
    DroppedImportReport, JpDictionaryEngine, LogEntry, V1ImportRequest, V1ImportSummary,
};
use nihonco_core::{ApiError, CoreError, CoreResult};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Emitter, Manager, State};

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
pub async fn save_network_settings(
    app: AppHandle,
    http_proxy: Option<String>,
    github_proxy_prefix: Option<String>,
    use_builtin_github_mirrors: bool,
) -> Result<AppConfig, ApiError> {
    asset_worker(move || {
        app.state::<AppState>().write_config(|config| {
            config.network.http_proxy = http_proxy;
            config.network.github_proxy_prefix = github_proxy_prefix;
            config.network.use_builtin_github_mirrors = use_builtin_github_mirrors;
            Ok(())
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn set_jp_dictionary_engine(
    app: AppHandle,
    engine: JpDictionaryEngine,
) -> Result<AppConfig, ApiError> {
    asset_worker(move || {
        let state = app.state::<AppState>();
        let mut config = state.core.get_config()?;
        config.pet_ui.jp_dictionary_engine = engine;
        let config = state.update_config(config, Some("petUi"))?;
        match state.reload_asset_engine(AssetKind::SudachiDict) {
            Ok(_) | Err(CoreError::NotFound(_)) => {}
            Err(error) => return Err(error),
        }
        let _ = app.emit_to("pet", window::PET_CONFIG_UPDATED, ());
        Ok(config)
    })
    .await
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
            managed_root: Some(state.user_data_dir().to_owned()),
            http_proxy: network.http_proxy,
            github_proxy_prefix: network.github_proxy_prefix,
            use_builtin_github_mirrors: network.use_builtin_github_mirrors,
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
        if kind == AssetKind::CudaPack {
            state.install_cuda_pack(
                &options,
                &download.cancelled,
                network.prefer_hf_mirror,
                progress,
            )?;
            return Ok(None);
        }
        if matches!(kind, AssetKind::ReazonSpeechModel | AssetKind::ReazonPunctModel)
            || asset_id == assets::KWS_JA
        {
            assets::download_multifile_model(
                &definition,
                &options,
                &download.cancelled,
                network.prefer_hf_mirror,
                progress,
            )?;
            if kind == AssetKind::ReazonPunctModel {
                return Ok(None);
            }
            if asset_id == assets::KWS_JA {
                return Ok(reload_engine(&app, kind).err().map(|e| e.to_string()));
            }
            let selected = state.core.get_config()?.asr.reazon_variant;
            return Ok(if selected.asset_id() == asset_id {
                reload_engine(&app, kind).err().map(|e| e.to_string())
            } else {
                None
            });
        }
        let archive =
            assets::download_asset(&definition, &options, &download.cancelled, |event| {
                if matches!(
                    kind,
                    AssetKind::LinderaDict | AssetKind::SudachiDict | AssetKind::OpenJtalkDict
                ) && event.stage == "complete"
                {
                    progress(&DownloadProgressEvent {
                        stage: "verifying".into(),
                        ..event.clone()
                    });
                } else {
                    progress(event);
                }
            })?;
        if matches!(
            kind,
            AssetKind::LinderaDict | AssetKind::SudachiDict | AssetKind::OpenJtalkDict
        ) {
            if kind == AssetKind::LinderaDict {
                state.install_ipadic(&archive, &download.cancelled)?;
            } else if kind == AssetKind::SudachiDict {
                state.install_sudachi(&archive, &download.cancelled)?;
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
        Ok(reload_engine(&app, kind).err().map(|e| e.to_string()))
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
    Ok(import_local_asset_report(app, asset_id, source_path)
        .await?
        .reload_error)
}

#[derive(Debug, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct LocalImportReport {
    reloaded: bool,
    reload_error: Option<String>,
}

#[tauri::command]
#[specta::specta]
pub async fn import_local_asset_report(
    app: AppHandle,
    asset_id: String,
    source_path: String,
) -> Result<LocalImportReport, ApiError> {
    let definition = asset_definition(&asset_id)?;
    asset_worker(move || {
        let state = app.state::<AppState>();
        import_selected_asset(&state, definition, &source_path, |kind| {
            reload_engine(&app, kind)
        })
    })
    .await
}

fn import_selected_asset(
    state: &AppState,
    definition: AssetDefinition,
    source_path: &str,
    reload: impl FnOnce(AssetKind) -> CoreResult<bool>,
) -> CoreResult<LocalImportReport> {
    let kind = definition.manifest.kind;
    let finish = || match reload(kind) {
        Ok(reloaded) => LocalImportReport {
            reloaded,
            reload_error: None,
        },
        Err(err) => LocalImportReport {
            reloaded: false,
            reload_error: Some(err.to_string()),
        },
    };
    let _import = state.begin_asset_import(definition.manifest.id.clone())?;
    if kind == AssetKind::LinderaDict {
        state.install_ipadic(Path::new(source_path), &AtomicBool::new(false))?;
        return Ok(finish());
    }
    if kind == AssetKind::SudachiDict {
        let archive =
            assets::import_local_asset(source_path, &definition, state.asset_destination(kind))?;
        state.install_sudachi(&archive, &AtomicBool::new(false))?;
        let _ = fs::remove_file(archive);
        return Ok(finish());
    }
    if matches!(kind, AssetKind::ReazonSpeechModel | AssetKind::ReazonPunctModel | AssetKind::CudaPack)
        || definition.manifest.id == assets::KWS_JA
    {
        return Err(CoreError::Asset(format!(
            "请从资源中心下载 {}",
            definition.manifest.name
        )));
    }
    let destination = state.asset_destination(kind);
    let archive = assets::import_local_asset(source_path, &definition, destination)?;
    if kind == AssetKind::OpenJtalkDict {
        state.install_open_jtalk(&archive, &AtomicBool::new(false))?;
        let _ = fs::remove_file(&archive);
    } else {
        install_asr_archive(kind, &archive, &AtomicBool::new(false))?;
    }
    Ok(finish())
}

#[tauri::command]
#[specta::specta]
pub async fn delete_asset(app: AppHandle, asset_id: String) -> Result<AppConfig, ApiError> {
    let definition = asset_definition(&asset_id)?;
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

fn reload_engine(app: &AppHandle, kind: AssetKind) -> CoreResult<bool> {
    match app.state::<AppState>().reload_asset_engine(kind) {
        Ok(reloaded) => {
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
            Ok(reloaded)
        }
        Err(error) => Err(error),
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
    install_bundled_core: Option<bool>,
) -> Result<DroppedImportReport, ApiError> {
    asset_worker(move || {
        let state = app.state::<AppState>();
        let report = dropped::import(
            &state,
            &paths,
            &std::env::temp_dir(),
            install_bundled_core.unwrap_or(false),
            |kind| reload_engine(&app, kind),
        );
        if report.updated_live2d {
            let _ = app.emit_to("pet", window::PET_CONFIG_UPDATED, ());
            let _ = app.emit_to("settings", "pet-ui-config-updated", ());
        }
        Ok(report)
    })
    .await
}

mod dropped;

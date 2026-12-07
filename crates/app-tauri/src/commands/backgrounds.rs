use std::fs::{self, Metadata};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD, Engine};
use nihonco_core::dto::{AppConfig, BubbleConfig, BubbleConfigPatch, ManagedBubbleBackground};
use nihonco_core::{ApiError, CoreError, CoreResult};
use sha2::{Digest, Sha256};
use tauri::{async_runtime::spawn_blocking, AppHandle, Emitter, Manager};

use crate::{window, AppState};

const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const LIBRARY_UPDATED: &str = "bubble-background-library-updated";
static LIBRARY_WRITE: Mutex<()> = Mutex::new(());

#[tauri::command]
#[specta::specta]
pub async fn list_bubble_backgrounds(
    app: AppHandle,
) -> Result<Vec<ManagedBubbleBackground>, ApiError> {
    background_worker(move || list(&background_directory(&app_data(&app)?)?)).await
}

#[tauri::command]
#[specta::specta]
pub async fn save_bubble_background(
    app: AppHandle,
    bytes_base64: String,
    ext: String,
) -> Result<ManagedBubbleBackground, ApiError> {
    background_worker(move || {
        let asset = {
            let _guard = library_write()?;
            save(&app_data(&app)?, &bytes_base64, &ext)?
        };
        let _ = app.emit(LIBRARY_UPDATED, ());
        Ok(asset)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn patch_bubble_backgrounds(
    app: AppHandle,
    patch: BubbleConfigPatch,
) -> Result<AppConfig, ApiError> {
    background_worker(move || {
        let saved = {
            let _guard = library_write()?;
            let directory = background_directory(&app_data(&app)?)?;
            app.state::<AppState>()
                .write_config(|config| apply_patch(&directory, &mut config.pet_ui.bubble, patch))?
        };
        let _ = window::notify_pet_ui_config(&app);
        Ok(saved)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_bubble_background(app: AppHandle, id: String) -> Result<AppConfig, ApiError> {
    background_worker(move || {
        let (config, removed) = {
            let _guard = library_write()?;
            let path = background_directory(&app_data(&app)?)?.join(checked_id(&id)?);
            let exists = checked_file(&path)?.is_some();
            let config = app.state::<AppState>().write_config(|config| {
                clear_references(&mut config.pet_ui.bubble, &id);
                Ok(())
            })?;
            // A failed removal leaves a reusable asset, with no stale config references.
            (
                config,
                if exists {
                    fs::remove_file(path)
                } else {
                    Ok(())
                },
            )
        };
        let _ = window::notify_pet_ui_config(&app);
        removed?;
        let _ = app.emit(LIBRARY_UPDATED, ());
        Ok(config)
    })
    .await
}

async fn background_worker<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    Ok(spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Asset(format!("background worker failed: {error}")))??)
}

fn library_write() -> CoreResult<std::sync::MutexGuard<'static, ()>> {
    LIBRARY_WRITE
        .lock()
        .map_err(|error| CoreError::Asset(error.to_string()))
}

fn app_data(app: &AppHandle) -> CoreResult<PathBuf> {
    app.path()
        .app_data_dir()
        .map_err(|error| CoreError::Asset(error.to_string()))
}

fn background_directory(app_data: &Path) -> CoreResult<PathBuf> {
    for path in [
        app_data.to_path_buf(),
        app_data.join("assets"),
        app_data.join("assets/bubble-backgrounds"),
    ] {
        match fs::create_dir(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(CoreError::Asset("背景库路径必须是普通目录".into()));
        }
    }
    Ok(app_data.join("assets/bubble-backgrounds"))
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn checked_file(path: &Path) -> CoreResult<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && !is_link(&metadata) => Ok(Some(metadata)),
        Ok(_) => Err(CoreError::Asset("背景必须是普通文件".into())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn valid_extension(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "webp")
}

fn checked_id(id: &str) -> CoreResult<&str> {
    let valid = id
        .strip_prefix("bg-")
        .and_then(|id| id.split_once('.'))
        .is_some_and(|(stem, ext)| {
            valid_extension(ext)
                && stem.split_once('-').is_some_and(|(time, hash)| {
                    !time.is_empty()
                        && time.len() <= 24
                        && time.bytes().all(|byte| byte.is_ascii_digit())
                        && hash.len() == 12
                        && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
        });
    if valid {
        Ok(id)
    } else {
        Err(CoreError::InvalidInput("无效的背景图编号".into()))
    }
}

fn describe(path: &Path, id: String, metadata: &Metadata) -> ManagedBubbleBackground {
    let millis = metadata
        .created()
        .or_else(|_| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default();
    ManagedBubbleBackground {
        id,
        path: path.to_string_lossy().into_owned(),
        size_bytes: metadata.len() as u32,
        created_at_ms: millis,
    }
}

fn list(directory: &Path) -> CoreResult<Vec<ManagedBubbleBackground>> {
    let mut assets = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let Ok(id) = entry.file_name().into_string() else {
            continue;
        };
        if checked_id(&id).is_err() || !entry.file_type()?.is_file() {
            continue;
        }
        let metadata = match fs::symlink_metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if metadata.is_file()
            && !is_link(&metadata)
            && (1..=MAX_IMAGE_BYTES as u64).contains(&metadata.len())
        {
            assets.push(describe(&entry.path(), id, &metadata));
        }
    }
    assets.sort_unstable_by(|left, right| {
        (right.created_at_ms, &right.id).cmp(&(left.created_at_ms, &left.id))
    });
    Ok(assets)
}

fn matches_image_header(bytes: &[u8], ext: &str) -> bool {
    match ext {
        "png" => {
            bytes.len() >= 45
                && bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
                && bytes[16..20] != [0; 4]
                && bytes[20..24] != [0; 4]
                && bytes.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82")
        }
        "jpg" | "jpeg" => {
            bytes.len() > 4 && bytes.starts_with(b"\xff\xd8\xff") && bytes.ends_with(b"\xff\xd9")
        }
        "webp" => {
            bytes.len() >= 20
                && bytes.starts_with(b"RIFF")
                && &bytes[8..12] == b"WEBP"
                && matches!(&bytes[12..16], b"VP8 " | b"VP8L" | b"VP8X")
                && u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize == bytes.len() - 8
                && (u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize)
                    <= bytes.len() - 20
        }
        _ => false,
    }
}

fn save(app_data: &Path, encoded: &str, extension: &str) -> CoreResult<ManagedBubbleBackground> {
    let ext = extension.to_ascii_lowercase();
    if !valid_extension(&ext) {
        return Err(CoreError::InvalidInput(
            "背景图支持 PNG、JPG 或 WebP".into(),
        ));
    }
    if encoded.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
        return Err(CoreError::InvalidInput("背景图不能超过 10 MB".into()));
    }
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| CoreError::InvalidInput("背景图编码无效".into()))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(CoreError::InvalidInput("背景图不能超过 10 MB".into()));
    }
    if !matches_image_header(&bytes, &ext) {
        return Err(CoreError::InvalidInput(
            "图片文件头与格式不符或文件已截断".into(),
        ));
    }
    let directory = background_directory(app_data)?;
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let hash = Sha256::digest(&bytes);
    let id = format!(
        "bg-{}-{}.{ext}",
        elapsed.as_nanos(),
        hex::encode(&hash[..6])
    );
    let path = directory.join(&id);
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    staged.write_all(&bytes)?;
    staged.as_file().sync_all()?;
    let metadata = staged.as_file().metadata()?;
    staged
        .persist_noclobber(&path)
        .map_err(|error| error.error)?;
    Ok(describe(&path, id, &metadata))
}

fn apply_patch(
    directory: &Path,
    bubble: &mut BubbleConfig,
    patch: BubbleConfigPatch,
) -> CoreResult<()> {
    let slots = [
        patch.shared_background,
        patch.chat_background,
        patch.vocab_background,
        patch.pattern_background,
    ];
    for slot in slots.iter().flatten() {
        if let Some(id) = slot.image_id.as_deref() {
            if checked_file(&directory.join(checked_id(id)?))?.is_none() {
                return Err(CoreError::NotFound("背景图已从资源库移除".into()));
            }
        }
    }
    for (current, next) in bubble.background_slots_mut().into_iter().zip(slots) {
        if let Some(next) = next {
            *current = next;
        }
    }
    if let Some(value) = patch.share_background_image {
        bubble.share_background_image = value;
    }
    if let Some(value) = patch.frosted_glass_enabled {
        bubble.frosted_glass_enabled = value;
    }
    if let Some(value) = patch.frosted_glass_blur_px {
        bubble.frosted_glass_blur_px = value;
    }
    if let Some(value) = patch.system_acrylic_enabled {
        bubble.system_acrylic_enabled = value;
    }
    Ok(())
}

fn clear_references(bubble: &mut BubbleConfig, id: &str) {
    for slot in bubble.background_slots_mut() {
        if slot.image_id.as_deref() == Some(id) {
            slot.image_id = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nihonco_core::dto::CardBackgroundSlot;

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/Z1sAAAAASUVORK5CYII=";

    #[test]
    fn rejects_extensions_headers_sizes_and_path_traversal() {
        let root = tempfile::tempdir().unwrap();
        for ext in ["svg", "../png", "png:alternate"] {
            assert!(save(root.path(), PNG, ext).is_err());
        }
        for encoded in [STANDARD.encode(b"not an image"), PNG.to_owned()] {
            assert!(save(root.path(), &encoded, "webp").is_err());
        }
        assert!(save(root.path(), &STANDARD.encode(b"\x89PNG\r\n\x1a\n"), "png").is_err());
        assert!(save(
            root.path(),
            &"A".repeat(MAX_IMAGE_BYTES.div_ceil(3) * 4 + 1),
            "png"
        )
        .is_err());
        for id in [
            "../bg-123-123456789abc.png",
            "bg-123-123456789abc.png/../other.png",
            "C:\\bg-123-123456789abc.png",
        ] {
            assert!(checked_id(id).is_err());
        }
    }

    #[test]
    fn asset_survives_source_removal_and_delete_clears_all_references() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("original.png");
        fs::write(&original, STANDARD.decode(PNG).unwrap()).unwrap();
        let asset = save(
            root.path(),
            &STANDARD.encode(fs::read(&original).unwrap()),
            "PNG",
        )
        .unwrap();
        fs::remove_file(original).unwrap();
        assert_eq!(
            fs::read(&asset.path).unwrap(),
            STANDARD.decode(PNG).unwrap()
        );
        let directory = background_directory(root.path()).unwrap();
        assert_eq!(list(&directory).unwrap()[0].id, asset.id);

        let slot = CardBackgroundSlot {
            image_id: Some(asset.id.clone()),
            ..Default::default()
        };
        let patch = BubbleConfigPatch {
            shared_background: Some(slot.clone()),
            chat_background: Some(slot.clone()),
            vocab_background: Some(slot.clone()),
            pattern_background: Some(slot),
            ..Default::default()
        };
        let mut bubble = BubbleConfig::default();
        apply_patch(&directory, &mut bubble, patch).unwrap();
        assert!(bubble
            .background_slots_mut()
            .iter()
            .all(|slot| slot.image_id.as_ref() == Some(&asset.id)));
        clear_references(&mut bubble, &asset.id);
        fs::remove_file(directory.join(checked_id(&asset.id).unwrap())).unwrap();
        assert!(list(&directory).unwrap().is_empty());
        assert!(bubble
            .background_slots_mut()
            .iter()
            .all(|slot| slot.image_id.is_none()));
        let patch = BubbleConfigPatch {
            chat_background: Some(CardBackgroundSlot {
                image_id: Some(asset.id),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(apply_patch(&directory, &mut bubble, patch).is_err());
    }

    #[test]
    fn rejects_linked_background_directories_and_files() {
        #[cfg(not(any(windows, unix)))]
        return;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let linked_assets = root.path().join("assets");
        #[cfg(windows)]
        {
            // Junctions are reparse points and can be created without Developer Mode.
            let output = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&linked_assets)
                .arg(outside.path())
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), &linked_assets).unwrap();
        assert!(save(root.path(), PNG, "png").is_err());
        assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
        #[cfg(windows)]
        fs::remove_dir(&linked_assets).unwrap();
        #[cfg(unix)]
        fs::remove_file(&linked_assets).unwrap();

        let directory = background_directory(root.path()).unwrap();
        let invalid = directory.join("bg-123-123456789abc.png");
        fs::create_dir(&invalid).unwrap();
        assert!(checked_file(&invalid).is_err());
        assert!(list(&directory).unwrap().is_empty());
        #[cfg(unix)]
        {
            let target = outside.path().join("image.png");
            fs::write(&target, STANDARD.decode(PNG).unwrap()).unwrap();
            let link = directory.join("bg-124-123456789abc.png");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(checked_file(&link).is_err());
            assert!(list(&directory).unwrap().is_empty());
        }
    }
}

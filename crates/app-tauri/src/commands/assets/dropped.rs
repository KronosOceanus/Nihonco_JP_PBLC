use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use nihonco_core::assets;
use nihonco_core::dto::{
    AssetKind, AvatarMode, DroppedImportItem, DroppedImportReport, DroppedResourceKind as Kind,
};
use nihonco_core::{CoreError, CoreResult};
use zip::ZipArchive;

use crate::live2d::{regular_metadata, safe_segment};
use crate::runtime::AssetDownload;
use crate::AppState;

const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 20_000;
const KEEP_PROJECT: &str = "运行资源导入会跳过 .cmo3、.can3、.cmp3，请保留工程原件。";

fn classify(path: &Path) -> Kind {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if name == "live2dcubismcore.min.js" {
        Kind::Live2dCore
    } else if name.ends_with(".model3.json") {
        Kind::Live2dModel
    } else if name.ends_with(".vvm") {
        Kind::VoicevoxVvm
    } else if name.ends_with(".bin") {
        Kind::WhisperModel
    } else if [".cmo3", ".can3", ".cmp3"]
        .iter()
        .any(|ext| name.ends_with(ext))
    {
        Kind::AuthoringFile
    } else {
        Kind::Unknown
    }
}

fn item(source: &Path, kind: Kind) -> DroppedImportItem {
    DroppedImportItem {
        source_path: source.display().to_string(),
        label: source
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        kind,
        ok: false,
        skipped: false,
        target_path: None,
        message: String::new(),
    }
}

#[derive(Default)]
struct Batch {
    items: Vec<DroppedImportItem>,
    targets: HashSet<(PathBuf, String)>,
    guards: Vec<AssetDownload>,
    install_bundled_core: bool,
}

pub(super) fn import(
    state: &AppState,
    paths: &[String],
    temp: &Path,
    install_bundled_core: bool,
    mut reload: impl FnMut(AssetKind) -> CoreResult<bool>,
) -> DroppedImportReport {
    let mut batch = Batch {
        install_bundled_core,
        ..Default::default()
    };
    for raw in paths {
        let source = Path::new(raw);
        if let Err(err) = batch.path(state, source, temp) {
            batch.failure(source, classify(source), err);
        }
    }
    let mut finish = |kind, asset| {
        let mut installed = batch
            .items
            .iter_mut()
            .filter(|i| i.ok && i.kind == kind)
            .peekable();
        if installed.peek().is_none() {
            return false;
        }
        let outcome = reload(asset);
        for item in installed {
            item.message = match &outcome {
                Err(err) => format!("已安装；引擎重载失败：{err}"),
                Ok(true) => "已安装；引擎重载完成。".into(),
                Ok(false) => "已安装；当前引擎无需重载。".into(),
            };
        }
        matches!(outcome, Ok(true))
    };
    let reloaded_tts = finish(Kind::VoicevoxVvm, AssetKind::VoicevoxVvm);
    let reloaded_asr = finish(Kind::WhisperModel, AssetKind::WhisperModel);
    let items = batch.items;
    DroppedImportReport {
        imported_count: items.iter().filter(|i| i.ok).count() as u32,
        skipped_count: items.iter().filter(|i| i.skipped).count() as u32,
        failed_count: items.iter().filter(|i| !i.ok && !i.skipped).count() as u32,
        updated_live2d: items
            .iter()
            .any(|i| i.ok && matches!(i.kind, Kind::Live2dModel | Kind::Live2dCore)),
        reloaded_tts,
        reloaded_asr,
        items,
    }
}

impl Batch {
    fn failure(&mut self, source: &Path, kind: Kind, error: impl std::fmt::Display) {
        self.items.push(DroppedImportItem {
            message: error.to_string(),
            ..item(source, kind)
        });
    }

    fn skip(&mut self, source: &Path, kind: Kind, reason: &str) {
        self.items.push(DroppedImportItem {
            skipped: true,
            message: reason.into(),
            ..item(source, kind)
        });
    }

    fn path(&mut self, state: &AppState, source: &Path, temp: &Path) -> CoreResult<()> {
        let meta = regular_metadata(source)?;
        let before = self.items.len();
        let mut models = Vec::new();
        if meta.is_dir() {
            if let Err(err) = self.directory(state, source, Path::new(""), &mut models, &mut 0) {
                self.failure(source, Kind::Unknown, err);
            }
        } else if !meta.is_file() {
            return Err(CoreError::Asset("请选择普通资源文件".into()));
        } else if source
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            self.zip(state, source, temp, &mut models)?;
        } else if classify(source) == Kind::Live2dCore {
            self.core(state, source, source);
        } else if classify(source) == Kind::Live2dModel {
            models.push(PathBuf::from(source.file_name().unwrap()));
        } else {
            self.entry(state, source, source, classify(source));
        }
        if !models.is_empty() {
            self.models(state, source, models);
        }
        if self.items.len() == before {
            self.failure(source, Kind::Unknown, "未发现支持的运行资源");
        }
        Ok(())
    }

    fn directory(
        &mut self,
        state: &AppState,
        root: &Path,
        relative: &Path,
        models: &mut Vec<PathBuf>,
        count: &mut usize,
    ) -> CoreResult<()> {
        if relative.components().count() > 48 {
            return Err(CoreError::Asset("资源目录过深".into()));
        }
        let mut entries = fs::read_dir(root.join(relative))?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            *count += 1;
            if *count > MAX_ENTRIES {
                return Err(CoreError::Asset("资源目录条目过多".into()));
            }
            let path = entry.path();
            let rel = relative.join(entry.file_name());
            let kind = classify(&path);
            match regular_metadata(&path) {
                Err(err) => self.failure(&path, kind, err),
                Ok(m) if m.is_dir() => self.directory(state, root, &rel, models, count)?,
                Ok(m) if m.is_file() && kind == Kind::Live2dModel => models.push(rel),
                Ok(m) if m.is_file() && kind != Kind::Unknown => {
                    self.entry(state, &path, &path, kind)
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn zip(
        &mut self,
        state: &AppState,
        source: &Path,
        temp: &Path,
        models: &mut Vec<PathBuf>,
    ) -> CoreResult<()> {
        let mut archive =
            ZipArchive::new(File::open(source)?).map_err(|e| CoreError::Asset(e.to_string()))?;
        if archive.len() > MAX_ENTRIES {
            return Err(CoreError::Asset("ZIP 条目过多".into()));
        }
        let mut cores = Vec::new();
        let mut remaining = MAX_BYTES;
        for index in 0..archive.len() {
            let mut member = match archive.by_index(index) {
                Ok(m) => m,
                Err(err) => {
                    self.failure(&source.join(format!("#{index}")), Kind::Unknown, err);
                    continue;
                }
            };
            let name = PathBuf::from(member.name());
            let kind = classify(&name);
            if member.is_symlink() || member.enclosed_name().is_none() {
                self.failure(
                    &source.join(format!("#{index}")),
                    kind,
                    "ZIP 条目路径或链接无效",
                );
                continue;
            }
            if member.is_dir() || kind == Kind::Unknown {
                continue;
            }
            let display = source.join(&name);
            match kind {
                Kind::Live2dModel => models.push(name),
                Kind::Live2dCore => {
                    if self.install_bundled_core {
                        let bytes = member.size();
                        if bytes == 0 || bytes > remaining {
                            self.failure(&display, kind, "ZIP 资源为空或超过解压预算");
                            continue;
                        }
                        remaining -= bytes;
                    }
                    cores.push(display);
                }
                Kind::VoicevoxVvm | Kind::WhisperModel => {
                    let installed = (|| -> CoreResult<()> {
                        let expected = member.size();
                        if expected == 0 || expected > remaining {
                            return Err(CoreError::Asset("ZIP 资源为空或超过解压预算".into()));
                        }
                        let mut staged = tempfile::NamedTempFile::new_in(temp)?;
                        let written = io::copy(&mut (&mut member).take(expected + 1), &mut staged)?;
                        if written != expected {
                            return Err(CoreError::Asset("ZIP 资源长度不符".into()));
                        }
                        remaining -= written;
                        self.entry(state, &display, staged.path(), kind);
                        Ok(())
                    })();
                    if let Err(err) = installed {
                        self.failure(&display, kind, err);
                    }
                }
                _ => self.entry(state, &display, &display, kind),
            }
        }
        drop(archive);
        if cores.len() > 1 && self.install_bundled_core {
            for display in cores {
                self.failure(
                    &display,
                    Kind::Live2dCore,
                    "ZIP 中含有多个 Cubism Core 脚本",
                );
            }
        } else {
            for display in cores {
                self.entry(state, &display, source, Kind::Live2dCore);
            }
        }
        Ok(())
    }

    fn core(&mut self, state: &AppState, display: &Path, source: &Path) {
        match crate::commands::live2d::install_core(state, source) {
            Ok(config) => self.items.push(DroppedImportItem {
                ok: true,
                target_path: config.avatar.cubism_core_path,
                message: "Cubism Core 已安装。若当前会话已加载旧 Core，重启后生效。".into(),
                ..item(display, Kind::Live2dCore)
            }),
            Err(err) => self.failure(display, Kind::Live2dCore, err),
        }
    }

    fn models(&mut self, state: &AppState, source: &Path, entries: Vec<PathBuf>) {
        let imported = state.live2d.import_models(source, |models| {
            if let Some(primary) = models.first() {
                state.edit_avatar(|avatar| {
                    avatar.live2d_model_path = Some(primary.path.display().to_string());
                    if avatar.cubism_core_path.is_some() {
                        avatar.mode = AvatarMode::Live2d;
                    }
                })?;
            }
            Ok(models
                .iter()
                .map(|m| (m.source_entry.clone(), m.path.clone()))
                .collect::<HashMap<_, _>>())
        });
        for entry in entries {
            let path = if classify(source) == Kind::Live2dModel && source.is_file() {
                source.to_owned()
            } else {
                source.join(&entry)
            };
            match &imported {
                Err(err) => self.failure(&path, Kind::Live2dModel, err),
                Ok(models) => match models.get(&entry) {
                    Some(target) => self.items.push(DroppedImportItem {
                        ok: true,
                        target_path: Some(target.display().to_string()),
                        message: format!("模型已入库。{KEEP_PROJECT}"),
                        ..item(&path, Kind::Live2dModel)
                    }),
                    None => self.skip(&path, Kind::Live2dModel, "同组已选用其他模型入口。"),
                },
            }
        }
    }

    fn entry(&mut self, state: &AppState, display: &Path, source: &Path, kind: Kind) {
        let asset = match kind {
            Kind::Live2dCore if self.install_bundled_core => {
                return self.core(state, display, source)
            }
            Kind::Live2dCore => {
                return self.skip(
                    display,
                    kind,
                    "要安装随包附带的 Core，请将资源拖到标有「安装或替换 Cubism Core」的区域。",
                )
            }
            Kind::AuthoringFile => return self.skip(display, kind, KEEP_PROJECT),
            Kind::VoicevoxVvm => AssetKind::VoicevoxVvm,
            Kind::WhisperModel => AssetKind::WhisperModel,
            _ => return self.failure(display, kind, "无法识别该文件类型"),
        };
        let name = display
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let dir = state.asset_destination(asset);
        let installed = (|| -> CoreResult<PathBuf> {
            if !safe_segment(name) {
                return Err(CoreError::Asset("目标文件名无效".into()));
            }
            if let Some(def) = assets::builtin_asset_definitions().into_iter().find(|def| {
                def.manifest.kind == asset
                    && def
                        .manifest
                        .local_path
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
            }) {
                let guard = state.begin_asset_import(def.manifest.id.clone())?;
                let target = assets::import_local_asset(source, &def, &dir)?;
                self.guards.push(guard);
                return Ok(target);
            }
            if kind == Kind::WhisperModel && !name.to_ascii_lowercase().starts_with("ggml-") {
                return Err(CoreError::Asset("Whisper 模型名应为 ggml-*.bin".into()));
            }
            let target = dir.join(name);
            if !self.targets.insert((dir.clone(), name.to_uppercase())) {
                return Err(CoreError::Asset(format!(
                    "批内同名目标，保留先前文件：{}",
                    target.display()
                )));
            }
            fs::create_dir_all(&dir)?;
            let mut staged = tempfile::NamedTempFile::new_in(&dir)?;
            let mut input = File::open(source)?;
            let expected = input.metadata()?.len();
            if expected == 0 || io::copy(&mut input, &mut staged)? != expected {
                return Err(CoreError::Asset("资源为空或复制不完整".into()));
            }
            staged.as_file().sync_all()?;
            staged.persist_noclobber(&target).map_err(|e| {
                if e.error.kind() == io::ErrorKind::AlreadyExists {
                    CoreError::Asset(format!("已存在同名文件，已保留：{}", target.display()))
                } else {
                    e.error.into()
                }
            })?;
            Ok(target)
        })();
        match installed {
            Ok(target) => self.items.push(DroppedImportItem {
                ok: true,
                target_path: Some(target.display().to_string()),
                ..item(display, kind)
            }),
            Err(err) => self.failure(display, kind, err),
        }
    }
}

#[cfg(test)]
mod tests;

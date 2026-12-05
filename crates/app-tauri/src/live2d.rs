use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use nihonco_core::{CoreError, CoreResult};
use zip::ZipArchive;

const CORE_JS: &str = "live2dcubismcore.min.js";
const MODEL_SUFFIX: &str = ".model3.json";
const MAX_ENTRIES: usize = 20_000;
const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_DEPTH: usize = 48;

pub struct Live2dLibrary {
    root: PathBuf,
    operations: Mutex<()>,
}

pub struct Model {
    pub id: String,
    pub name: String,
    pub source_entry: PathBuf,
    pub path: PathBuf,
}

impl Live2dLibrary {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            operations: Mutex::new(()),
        }
    }

    pub fn import_core<T>(
        &self,
        source: &Path,
        apply: impl FnOnce(&Path) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let _operation = self.lock()?;
        let core = self.directory("core")?;
        let mut stage = Stage::new(&core)?;
        let staged = stage.0.join(CORE_JS);
        let metadata = regular_metadata(source)?;
        let mut budget = Budget::default();
        if extension(source, "zip") && metadata.is_file() {
            let mut archive = open_zip(source)?;
            let mut found = None;
            for index in 0..archive.len() {
                let entry = archive.by_index(index).map_err(zip_error)?;
                let path = zip_path(&entry)?;
                if !entry.is_dir()
                    && path
                        .file_name()
                        .is_some_and(|name| name.eq_ignore_ascii_case(CORE_JS))
                    && found.replace(index).is_some()
                {
                    return Err(invalid("ZIP 中含有多个 Cubism Core 脚本"));
                }
            }
            let index = found.ok_or_else(|| invalid("ZIP 中找不到 live2dcubismcore.min.js"))?;
            let mut entry = archive.by_index(index).map_err(zip_error)?;
            budget.copy(&mut entry, &staged)?;
        } else if metadata.is_file()
            && source
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(CORE_JS))
        {
            budget.copy(&mut File::open(source).map_err(io_error)?, &staged)?;
        } else {
            return Err(invalid("请选择 Cubism SDK ZIP 或 live2dcubismcore.min.js"));
        }
        if budget.bytes == 0 {
            return Err(invalid("Cubism Core 脚本为空"));
        }
        let target = core.join(CORE_JS);
        let backup = stage.0.join("previous.js");
        let replacing = match metadata_if_present(&target)? {
            Some(metadata) if metadata.is_file() => {
                fs::copy(&target, &backup).map_err(io_error)?;
                true
            }
            Some(_) => return Err(invalid("Cubism Core 目标不是普通文件")),
            None => false,
        };
        fs::rename(&staged, &target).map_err(io_error)?;
        let saved = apply(&target);
        if let Err(original) = &saved {
            if replacing {
                stage.restore(&backup, &target, original)?;
            } else if let Err(recovery) = fs::remove_file(&target) {
                return Err(invalid(format!(
                    "{original}；移除新 Core 失败（{}）：{recovery}",
                    target.display()
                )));
            }
        }
        saved
    }

    pub fn import_model<T>(
        &self,
        source: &Path,
        apply: impl FnOnce(&Model) -> CoreResult<T>,
    ) -> CoreResult<T> {
        self.import_models(source, |models| {
            let primary = models
                .first()
                .ok_or_else(|| invalid("找不到 .model3.json，请选择完整的 Live2D 模型"))?;
            apply(primary)
        })
    }

    pub fn import_models<T>(
        &self,
        source: &Path,
        apply: impl FnOnce(&[Model]) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let _operation = self.lock()?;
        let root = self.directory("models")?;
        let metadata = regular_metadata(source)?;
        let stage = Stage::new(&root)?;
        let files = stage.0.join("files");
        fs::create_dir(&files).map_err(io_error)?;
        let (candidates, selected_single) = if metadata.is_file() && extension(source, "zip") {
            (extract_model_zip(source, &files)?, None)
        } else {
            let (folder, selected) = if metadata.is_dir() {
                (source, None)
            } else if metadata.is_file() && model_name(source).is_some() {
                let folder = source
                    .parent()
                    .ok_or_else(|| invalid("无法定位模型所在目录"))?;
                (folder, source.file_name().map(PathBuf::from))
            } else {
                return Err(invalid("请选择模型 ZIP、模型文件夹或 .model3.json"));
            };
            if fs::canonicalize(&root)
                .map_err(io_error)?
                .starts_with(fs::canonicalize(folder).map_err(io_error)?)
            {
                return Err(invalid("源文件夹不能包含 Live2D 模型库"));
            }
            let mut candidates = Vec::new();
            copy_model_directory(
                folder,
                &files,
                Path::new(""),
                &mut Budget::default(),
                &mut candidates,
            )?;
            (candidates, selected)
        };

        if let Some(selected) = selected_single {
            if !candidates.contains(&selected) {
                return Err(invalid("无法读取所选的 .model3.json"));
            }
            let model = commit_single_stage(&root, stage, selected)?;
            let target_dir = root.join(&model.id);
            let saved = apply(std::slice::from_ref(&model));
            if saved.is_err() {
                let _ = fs::remove_dir_all(&target_dir);
            }
            return saved;
        }

        if candidates.is_empty() {
            return Err(invalid("找不到 .model3.json，请选择完整的 Live2D 模型"));
        }

        // Group discovered `.model3.json` files by their parent directory.
        let mut by_parent: std::collections::BTreeMap<PathBuf, Vec<PathBuf>> =
            std::collections::BTreeMap::new();
        for path in candidates {
            let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
            by_parent.entry(parent).or_default().push(path);
        }

        // Only split into multiple library models when distinct non-overlapping model directories exist
        // (e.g., official sample ZIPs containing both `hiyori_pro/runtime/` and `hiyori_free/runtime/`).
        let parents: Vec<PathBuf> = by_parent.keys().cloned().collect();
        let has_nested_parents = parents.iter().enumerate().any(|(i, a)| {
            parents
                .iter()
                .enumerate()
                .any(|(j, b)| i != j && (a.as_os_str().is_empty() || b.starts_with(a)))
        });

        if by_parent.len() == 1 || has_nested_parents {
            let all: Vec<PathBuf> = by_parent.into_values().flatten().collect();
            let chosen = choose_model(all)?;
            let model = commit_single_stage(&root, stage, chosen)?;
            let target_dir = root.join(&model.id);
            let saved = apply(std::slice::from_ref(&model));
            if saved.is_err() {
                let _ = fs::remove_dir_all(&target_dir);
            }
            return saved;
        }

        let mut groups: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(by_parent.len());
        for (parent, paths) in by_parent {
            let chosen = choose_model(paths)?;
            groups.push((parent, chosen));
        }
        // Prefer `pro` models first so callers that activate `models[0]` pick the Pro variant.
        groups.sort_by(|(_, a), (_, b)| compare_model_priority(a, b));

        let mut committed_models = Vec::with_capacity(groups.len());
        let mut committed_dirs = Vec::with_capacity(groups.len());
        let import_res: CoreResult<()> = (|| {
            for (parent, rel_model) in groups {
                let file_name = rel_model
                    .file_name()
                    .map(PathBuf::from)
                    .ok_or_else(|| invalid("模型名称无效"))?;
                let name = model_name(&file_name).ok_or_else(|| invalid("模型名称无效"))?;
                let id = next_id(&root, &name)?;
                let relative = file_name
                    .to_str()
                    .ok_or_else(|| invalid("模型路径不是有效的 UTF-8"))?;
                let model_stage = Stage::new(&root)?;
                let src_dir = files.join(&parent);
                let dst_files = model_stage.0.join("files");
                fs::rename(&src_dir, &dst_files).map_err(io_error)?;
                fs::write(model_stage.0.join("entry"), relative).map_err(io_error)?;
                let target = root.join(&id);
                fs::rename(&model_stage.0, &target).map_err(io_error)?;
                committed_dirs.push(target.clone());
                committed_models.push(Model {
                    id,
                    name,
                    source_entry: rel_model,
                    path: target.join("files").join(file_name),
                });
            }
            Ok(())
        })();

        if let Err(err) = import_res {
            for dir in &committed_dirs {
                let _ = fs::remove_dir_all(dir);
            }
            return Err(err);
        }

        let saved = apply(&committed_models);
        if saved.is_err() {
            for dir in &committed_dirs {
                let _ = fs::remove_dir_all(dir);
            }
        }
        saved
    }

    pub fn list(&self) -> CoreResult<Vec<Model>> {
        let _operation = self.lock()?;
        let root = self.directory("models")?;
        let mut models = Vec::new();
        for item in fs::read_dir(&root).map_err(io_error)? {
            let item = item.map_err(io_error)?;
            if let Some(id) = item.file_name().to_str().filter(|id| valid_id(id)) {
                match read_model(&root, id) {
                    Ok(model) => models.push(model),
                    Err(error) => eprintln!("忽略无法读取的 Live2D 模型 {id}：{error}"),
                }
            }
        }
        models.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        Ok(models)
    }

    pub fn select<T>(
        &self,
        id: &str,
        apply: impl FnOnce(&Model) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let _operation = self.lock()?;
        apply(&read_model(&self.directory("models")?, id)?)
    }

    pub fn delete<T>(
        &self,
        id: &str,
        apply: impl FnOnce(&Model) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let _operation = self.lock()?;
        let root = self.directory("models")?;
        let model = read_model(&root, id)?;
        let mut stage = Stage::new(&root)?;
        let target = root.join(id);
        let removed = stage.0.join("removed");
        fs::rename(&target, &removed).map_err(io_error)?;
        let saved = apply(&model);
        if let Err(original) = &saved {
            stage.restore(&removed, &target, original)?;
        }
        saved
    }

    fn lock(&self) -> CoreResult<MutexGuard<'_, ()>> {
        self.operations
            .lock()
            .map_err(|_| CoreError::Config("无法访问 Live2D 模型库".into()))
    }

    fn directory(&self, name: &str) -> CoreResult<PathBuf> {
        ensure_directory(&self.root)?;
        let path = self.root.join(name);
        ensure_directory(&path)?;
        Ok(path)
    }
}

fn read_model(root: &Path, id: &str) -> CoreResult<Model> {
    if !valid_id(id) {
        return Err(invalid("模型 ID 无效"));
    }
    let model_dir = root.join(id);
    if !regular_metadata(&model_dir)?.is_dir() {
        return Err(invalid("模型目录无效"));
    }
    let entry = model_dir.join("entry");
    if !regular_metadata(&entry)?.is_file() {
        return Err(invalid("模型索引无效"));
    }
    let mut relative = String::new();
    File::open(entry)
        .map_err(io_error)?
        .take(32 * 1024)
        .read_to_string(&mut relative)
        .map_err(io_error)?;
    let relative = relative_path(&relative)?;
    let name = model_name(&relative).ok_or_else(|| invalid("模型索引没有指向 .model3.json"))?;
    let mut path = model_dir.join("files");
    regular_metadata(&path)?;
    for part in relative.iter() {
        path.push(part);
        regular_metadata(&path)?;
    }
    if !regular_metadata(&path)?.is_file() {
        return Err(invalid("模型文件无效"));
    }
    Ok(Model {
        id: id.to_owned(),
        source_entry: relative,
        name,
        path,
    })
}

fn valid_id(id: &str) -> bool {
    safe_segment(id)
        && id
            .chars()
            .all(|ch| ch.is_alphanumeric() || ch == '-' || ch == '_')
}

fn next_id(root: &Path, name: &str) -> CoreResult<String> {
    let stem: String = name
        .chars()
        .take(60)
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let stem = stem.trim_matches('-');
    let stem = if valid_id(stem) { stem } else { "model" };
    for serial in 1.. {
        let id = if serial == 1 {
            stem.to_owned()
        } else {
            format!("{stem}-{serial}")
        };
        match fs::symlink_metadata(root.join(&id)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(id),
            Ok(_) => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    unreachable!()
}

fn commit_single_stage(root: &Path, stage: Stage, model: PathBuf) -> CoreResult<Model> {
    let name = model_name(&model).ok_or_else(|| invalid("模型名称无效"))?;
    let id = next_id(root, &name)?;
    let relative = model
        .to_str()
        .ok_or_else(|| invalid("模型路径不是有效的 UTF-8"))?;
    fs::write(stage.0.join("entry"), relative).map_err(io_error)?;
    let target = root.join(&id);
    fs::rename(&stage.0, &target).map_err(io_error)?;
    Ok(Model {
        id,
        name,
        path: target.join("files").join(&model),
        source_entry: model,
    })
}

fn is_skipped_authoring_entry(path: &Path) -> bool {
    if path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(CORE_JS))
    {
        return true;
    }
    if path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("__MACOSX"))
    }) {
        return true;
    }
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("cmo3")
                || ext.eq_ignore_ascii_case("can3")
                || ext.eq_ignore_ascii_case("cmp3")
        })
}

fn extract_model_zip(source: &Path, destination: &Path) -> CoreResult<Vec<PathBuf>> {
    let mut archive = open_zip(source)?;
    let mut budget = Budget::default();
    let mut models = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(zip_error)?;
        let path = zip_path(&entry)?;
        if is_skipped_authoring_entry(&path) {
            continue;
        }
        let target = destination.join(&path);
        if entry.is_dir() {
            fs::create_dir_all(target).map_err(io_error)?;
        } else {
            fs::create_dir_all(target.parent().expect("relative ZIP path has a parent"))
                .map_err(io_error)?;
            budget.copy(&mut entry, &target)?;
            if model_name(&path).is_some() {
                models.push(path);
            }
        }
    }
    Ok(models)
}

fn open_zip(source: &Path) -> CoreResult<ZipArchive<File>> {
    let archive = ZipArchive::new(File::open(source).map_err(io_error)?).map_err(zip_error)?;
    if archive.len() > MAX_ENTRIES {
        return Err(invalid("ZIP 内文件数量过多"));
    }
    Ok(archive)
}

fn zip_path(entry: &zip::read::ZipFile<'_, File>) -> CoreResult<PathBuf> {
    if entry.enclosed_name().is_none() || entry.is_symlink() {
        return Err(invalid(format!("ZIP 包含不安全的条目：{}", entry.name())));
    }
    relative_path(if entry.is_dir() {
        entry.name().trim_end_matches(['/', '\\'])
    } else {
        entry.name()
    })
}

fn relative_path(path: &str) -> CoreResult<PathBuf> {
    let mut result = PathBuf::new();
    for (index, part) in path.split(['/', '\\']).enumerate() {
        if index >= MAX_DEPTH || !safe_segment(part) {
            return Err(invalid(format!("Live2D 路径不安全或目录过深：{path}")));
        }
        result.push(part);
    }
    Ok(result)
}

pub(crate) fn safe_segment(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with([' ', '.'])
        || part.chars().any(|ch| {
            ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|tail| {
            matches!(
                tail,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn copy_model_directory(
    source: &Path,
    destination: &Path,
    relative: &Path,
    budget: &mut Budget,
    models: &mut Vec<PathBuf>,
) -> CoreResult<()> {
    for item in fs::read_dir(source.join(relative)).map_err(io_error)? {
        let item = item.map_err(io_error)?;
        let name = item.file_name();
        if relative.components().count() >= MAX_DEPTH || !name.to_str().is_some_and(safe_segment) {
            return Err(invalid(format!(
                "模型目录含有不安全的路径：{}",
                item.path().display()
            )));
        }
        budget.entries += 1;
        if budget.entries > MAX_ENTRIES {
            return Err(invalid("模型文件夹内文件数量过多"));
        }
        let next = relative.join(name);
        if is_skipped_authoring_entry(&next) {
            continue;
        }
        let target = destination.join(&next);
        let metadata = regular_metadata(&item.path())?;
        if metadata.is_dir() {
            fs::create_dir(target).map_err(io_error)?;
            copy_model_directory(source, destination, &next, budget, models)?;
        } else if metadata.is_file() {
            budget.copy(&mut File::open(item.path()).map_err(io_error)?, &target)?;
            if model_name(&next).is_some() {
                models.push(next);
            }
        } else {
            return Err(invalid(format!(
                "模型目录含有非普通文件：{}",
                item.path().display()
            )));
        }
    }
    Ok(())
}

fn is_pro_model(path: &Path) -> bool {
    path.to_string_lossy().to_ascii_lowercase().contains("pro")
}

fn compare_model_priority(a: &Path, b: &Path) -> std::cmp::Ordering {
    is_pro_model(b)
        .cmp(&is_pro_model(a))
        .then_with(|| a.components().count().cmp(&b.components().count()))
        .then_with(|| a.cmp(b))
}

fn choose_model(models: Vec<PathBuf>) -> CoreResult<PathBuf> {
    models
        .into_iter()
        .min_by(|a, b| compare_model_priority(a, b))
        .ok_or_else(|| invalid("找不到 .model3.json，请选择完整的 Live2D 模型"))
}

fn model_name(path: &Path) -> Option<String> {
    let file = path.file_name()?.to_str()?;
    let end = file.len().checked_sub(MODEL_SUFFIX.len())?;
    let (name, suffix) = file.split_at_checked(end)?;
    (!name.is_empty() && suffix.eq_ignore_ascii_case(MODEL_SUFFIX)).then(|| name.to_owned())
}

fn extension(path: &Path, value: &str) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(value))
}

fn metadata_if_present(path: &Path) -> CoreResult<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            #[cfg(windows)]
            let reparse = {
                use std::os::windows::fs::MetadataExt;
                metadata.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let reparse = metadata.is_symlink();
            if reparse {
                return Err(invalid(format!(
                    "Live2D 路径包含符号链接或重解析点：{}",
                    path.display()
                )));
            }
            Ok(Some(metadata))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(error)),
    }
}

pub(crate) fn regular_metadata(path: &Path) -> CoreResult<Metadata> {
    metadata_if_present(path)?
        .ok_or_else(|| invalid(format!("找不到 Live2D 路径：{}", path.display())))
}

fn ensure_directory(path: &Path) -> CoreResult<()> {
    fs::create_dir_all(path).map_err(io_error)?;
    if !regular_metadata(path)?.is_dir() {
        return Err(invalid(format!("Live2D 路径不是目录：{}", path.display())));
    }
    Ok(())
}

#[derive(Default)]
struct Budget {
    bytes: u64,
    entries: usize,
}

impl Budget {
    fn copy(&mut self, source: &mut impl Read, destination: &Path) -> CoreResult<()> {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)
            .map_err(io_error)?;
        let remaining = MAX_BYTES - self.bytes;
        let bytes = io::copy(&mut source.take(remaining + 1), &mut output).map_err(io_error)?;
        if bytes > remaining {
            return Err(invalid("Live2D 导入解压后超过 2 GiB"));
        }
        self.bytes += bytes;
        Ok(())
    }
}

struct Stage(PathBuf, bool);

impl Stage {
    fn restore(&mut self, backup: &Path, target: &Path, original: &CoreError) -> CoreResult<()> {
        fs::rename(backup, target).map_err(|recovery| {
            self.1 = true;
            invalid(format!(
                "{original}；恢复到 {} 失败：{recovery}；旧副本保留于 {}",
                target.display(),
                backup.display()
            ))
        })
    }

    fn new(dir: &Path) -> CoreResult<Self> {
        static ID: AtomicU64 = AtomicU64::new(0);
        loop {
            let ticket = ID.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".import-{}-{ticket}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path, false)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io_error(error)),
            }
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.1 {
            return;
        }
        if let Err(error) = fs::remove_dir_all(&self.0) {
            if error.kind() != io::ErrorKind::NotFound {
                eprintln!("清理 Live2D 临时目录失败：{error}");
            }
        }
    }
}

fn io_error(error: io::Error) -> CoreError {
    CoreError::Storage(format!("无法读写 Live2D 文件：{error}"))
}

fn zip_error(error: zip::result::ZipError) -> CoreError {
    invalid(format!("无法读取 Live2D ZIP：{error}"))
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::InvalidInput(message.into())
}

#[cfg(test)]
mod tests;

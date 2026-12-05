use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use nihonco_core::{CoreError, CoreResult};

use crate::runtime::checked_managed_removal;

pub(crate) fn preinstall_aivmx(roaming_data: &Path, source: &Path) -> CoreResult<()> {
    if !source
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("aivmx"))
    {
        return Err(CoreError::InvalidInput("请选择存在的 .aivmx 文件".into()));
    }
    let mut model = fs::File::open(source)?;
    let metadata = model.metadata()?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(CoreError::InvalidInput("请选择非空的 .aivmx 文件".into()));
    }
    // AivisSpeech Engine 1.3.0 run.py uses get_save_dir() / "Models".
    let directory = roaming_data.join("AivisSpeech-Engine").join("Models");
    fs::create_dir_all(&directory)?;
    let destination = directory
        .join(source.file_name().unwrap())
        .with_extension("aivmx");
    if destination
        .canonicalize()
        .is_ok_and(|path| source.canonicalize().is_ok_and(|source| path == source))
    {
        return Ok(());
    }
    // Publish only a complete file, so a concurrent engine scan cannot load a partial model.
    let mut staging = tempfile::NamedTempFile::new_in(directory)?;
    io::copy(&mut model, &mut staging)?;
    staging.as_file().sync_all()?;
    staging.persist_noclobber(&destination).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            CoreError::InvalidInput(format!("已存在同名声线文件：{}", destination.display()))
        } else {
            error.error.into()
        }
    })?;
    Ok(())
}

pub(crate) fn managed_engine_version(root: &Path, directory: &Path) -> CoreResult<Option<PathBuf>> {
    let Some(base) = root.parent() else {
        return Ok(None);
    };
    if !checked_managed_removal(base, root)? {
        return Ok(None);
    }
    let root = root.canonicalize()?;
    let directory = match directory.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Some(Component::Normal(version)) = directory
        .strip_prefix(&root)
        .ok()
        .and_then(|path| path.components().next())
    else {
        return Ok(None);
    };
    let version = root.join(version);
    checked_managed_removal(&root, &version)?;
    Ok(Some(version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preinstalls_models_in_roaming_directory_without_overwriting() {
        let source = tempfile::tempdir().unwrap();
        let roaming = tempfile::tempdir().unwrap();
        let file = source.path().join("Voice.AIVMX");
        fs::write(&file, b"model file").unwrap();
        preinstall_aivmx(roaming.path(), &file).unwrap();
        let installed = roaming.path().join("AivisSpeech-Engine/Models/Voice.aivmx");
        assert_eq!(fs::read(&installed).unwrap(), b"model file");
        preinstall_aivmx(roaming.path(), &installed).unwrap();
        fs::write(&file, b"different model").unwrap();
        assert!(preinstall_aivmx(roaming.path(), &file).is_err());
        assert_eq!(fs::read(&installed).unwrap(), b"model file");
        assert_eq!(
            fs::read_dir(installed.parent().unwrap()).unwrap().count(),
            1
        );
    }
}

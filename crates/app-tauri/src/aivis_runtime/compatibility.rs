use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use nihonco_core::CoreResult;
use sha2::{Digest, Sha256};

fn selection_file(store: &Path, directory: &Path) -> PathBuf {
    // The key identifies the canonical path. It never reads the engine's contents.
    let key = hex::encode(Sha256::digest(directory.as_os_str().as_encoded_bytes()));
    store.with_extension("compatibility").join(key)
}

pub(super) fn version(store: &Path, directory: &Path) -> CoreResult<Option<String>> {
    match fs::read_to_string(selection_file(store, directory)) {
        Ok(version) => Ok(Some(version)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn remember_local(store: &Path, directory: &Path) -> CoreResult<()> {
    fs::create_dir_all(store.with_extension("compatibility"))?;
    // An empty record marks a local selection with no release metadata.
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(selection_file(store, directory))
    {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn remember(store: &Path, directory: &Path, version: &str) -> CoreResult<()> {
    let file = selection_file(store, directory);
    let parent = store.with_extension("compatibility");
    fs::create_dir_all(&parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(version.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(file).map_err(|error| error.error)?;
    Ok(())
}

pub(super) fn forget(store: &Path, directory: &Path) {
    // An absent directory cannot be used even if its selection file survives cleanup.
    if let Err(error) = fs::remove_file(selection_file(store, directory)) {
        if error.kind() != io::ErrorKind::NotFound {
            tracing::warn!(%error, "无法清理 AivisSpeech 兼容安装记录");
        }
    }
}

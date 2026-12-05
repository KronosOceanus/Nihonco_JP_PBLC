use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use nihonco_core::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Written outside the engine tree, only after every archive part matched official metadata.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Origin {
    pub tag: String,
    pub parts: Vec<(String, String)>,
}

const PENDING: &str =
    "AivisSpeech 来源待核。请在资源中心点击「下载官方便携版」重新核验或获取已验证副本。";

pub(super) fn pending() -> CoreError {
    CoreError::Asset(PENDING.into())
}

pub(super) fn fingerprint(dir: &Path, cancelled: impl Fn() -> bool) -> CoreResult<String> {
    let mut hash = Sha256::new();
    let mut pending_dirs = vec![PathBuf::new()];
    let mut buffer = vec![0; 128 * 1024];
    while let Some(relative) = pending_dirs.pop() {
        let mut entries = fs::read_dir(dir.join(&relative))?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if cancelled() {
                return Err(CoreError::Asset("AivisSpeech 下载已取消".into()));
            }
            let path = relative.join(entry.file_name());
            let name = path.to_str().ok_or_else(pending)?.as_bytes();
            let metadata = fs::symlink_metadata(entry.path())?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x400 != 0 {
                    return Err(pending());
                }
            }
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name);
            if metadata.is_dir() {
                hash.update(b"D");
                pending_dirs.push(path);
            } else if metadata.is_file() {
                hash.update(b"F");
                hash.update(metadata.len().to_le_bytes());
                let mut file = File::open(entry.path())?;
                let mut content = Sha256::new();
                loop {
                    if cancelled() {
                        return Err(CoreError::Asset("AivisSpeech 下载已取消".into()));
                    }
                    let len = file.read(&mut buffer)?;
                    if len == 0 {
                        break;
                    }
                    content.update(&buffer[..len]);
                }
                hash.update(content.finalize());
            } else {
                return Err(pending());
            }
        }
    }
    Ok(hex::encode(hash.finalize()))
}

pub(super) fn record(store: &Path, hash: &str, origin: &Origin) -> CoreResult<()> {
    fs::create_dir_all(store)?;
    let mut tmp = tempfile::NamedTempFile::new_in(store)?;
    tmp.write_all(&serde_json::to_vec(origin)?)?;
    tmp.as_file().sync_all()?;
    tmp.persist(store.join(hash)).map_err(|err| err.error)?;
    Ok(())
}

pub(super) fn verified(
    store: &Path,
    dir: &Path,
    cancelled: impl Fn() -> bool,
) -> CoreResult<Origin> {
    if !store.is_dir() {
        return Err(pending());
    }
    let key = fingerprint(dir, cancelled)?;
    let bytes = fs::read(store.join(key)).map_err(|_| pending())?;
    serde_json::from_slice(&bytes).map_err(|_| pending())
}

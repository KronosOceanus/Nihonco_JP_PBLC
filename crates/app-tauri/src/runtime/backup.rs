use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use nihonco_core::config;
use nihonco_core::traits::StudyStore;
use nihonco_core::{CoreError, CoreResult};

use super::{config_lock_error, open_directory_in_explorer, AppState};
use crate::commands::dto::WordbookPageDto;

impl AppState {
    // Persistent commands may run concurrently. A backup excludes writers while it
    // checkpoints SQLite and copies the main database file.
    pub(crate) fn with_database_write<T>(
        &self,
        work: impl FnOnce() -> CoreResult<T>,
    ) -> CoreResult<T> {
        let _write = self.database_writes.read().map_err(database_lock_error)?;
        work()
    }

    pub(crate) fn wordbook_page(&self, limit: u32, offset: u32) -> CoreResult<WordbookPageDto> {
        Ok(WordbookPageDto {
            total: self.store.count_words()? as f64,
            items: self.store.list_words(limit, offset)?,
        })
    }

    pub(crate) fn open_data_dir(&self) -> CoreResult<()> {
        let dir = self
            .config_path
            .parent()
            .filter(|dir| dir.is_dir())
            .ok_or_else(|| CoreError::NotFound("应用数据目录不存在".into()))?;
        open_directory_in_explorer(dir)
    }

    pub(crate) fn export_data_backup(&self, target_dir: &Path) -> CoreResult<PathBuf> {
        if target_dir.as_os_str().is_empty() {
            return Err(CoreError::InvalidInput("请输入备份目标目录".into()));
        }
        let target = std::path::absolute(target_dir)?;
        fs::create_dir_all(&target)?;
        let _database = self.database_writes.write().map_err(database_lock_error)?;
        let _config = self.config_write.lock().map_err(config_lock_error)?;
        let database = self
            .store
            .path()
            .ok_or_else(|| CoreError::Storage("没有可备份的数据库文件".into()))?;
        #[cfg(test)]
        probe::observe(probe::Phase::BeforeCheckpoint, database);
        self.store.checkpoint()?;
        let mut wal = database.as_os_str().to_os_string();
        wal.push("-wal");
        let wal = Path::new(&wal);
        verify_empty_wal(wal)?;

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let name = format!("nihonco-backup-{timestamp}");
        let pending = target.join(format!("{name}.incomplete"));
        let backup = target.join(name);
        fs::create_dir(&pending)?;
        let result = (|| -> CoreResult<()> {
            match fs::copy(&self.config_path, pending.join("config.json")) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    config::save(&pending.join("config.json"), &self.core.get_config()?)?;
                }
                Err(error) => return Err(error.into()),
            }
            let copy = pending.join("nihonco.db");
            copy_database(database, &copy)?;
            #[cfg(test)]
            probe::observe(probe::Phase::BeforeWalRecheck, &copy);
            verify_empty_wal(wal)?;
            self.store.verify_summary_revocation_flushed()?;
            fs::rename(&pending, &backup)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(pending.join("config.json"));
            let _ = fs::remove_file(pending.join("nihonco.db"));
            let _ = fs::remove_dir(&pending);
        }
        result?;
        Ok(backup)
    }
}

fn copy_database(source: &Path, destination: &Path) -> io::Result<()> {
    use std::io::{Read, Write};
    let mut input = fs::File::open(source)?;
    let mut output = fs::File::create_new(destination)?;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let bytes = match input.read(&mut buffer) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if bytes == 0 {
            break;
        }
        output.write_all(&buffer[..bytes])?;
        #[cfg(test)]
        probe::observe(probe::Phase::Copying, destination);
    }
    output.set_permissions(input.metadata()?.permissions())
}

fn verify_empty_wal(path: &Path) -> CoreResult<()> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.len() > 0 => Err(CoreError::Storage(
            "数据库仍有待落盘数据，请关闭其他访问数据库的程序后重试备份".into(),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn database_lock_error<T>(error: std::sync::PoisonError<T>) -> CoreError {
    CoreError::Storage(format!("locking database writes: {error}"))
}

#[cfg(test)]
pub(super) mod probe {
    use super::Path;
    use std::cell::RefCell;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(in crate::runtime) enum Phase {
        BeforeCheckpoint,
        Copying,
        BeforeWalRecheck,
    }

    type Observer = Box<dyn FnMut(Phase, &Path)>;
    thread_local! { static HOOK: RefCell<Option<Observer>> = const { RefCell::new(None) }; }

    pub(in crate::runtime) fn set(hook: Option<Observer>) {
        HOOK.with(|slot| slot.replace(hook));
    }

    pub(super) fn observe(phase: Phase, path: &Path) {
        HOOK.with_borrow_mut(|slot| {
            if let Some(hook) = slot {
                hook(phase, path);
            }
        });
    }
}

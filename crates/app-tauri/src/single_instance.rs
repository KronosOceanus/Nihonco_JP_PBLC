//! Windows desktop ownership and activation for the profile containing nihonco.db.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::Arc;
use std::{ptr, thread};

use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};
use windows_sys::Win32::Foundation::{ERROR_SHARING_VIOLATION, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows_sys::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

// The plugin is initialized before the shortcut plugin and before user setup. Resolve the
// directory through the same Tauri resolver as AppState, including directory overrides.
pub(super) fn init() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("nihonco-single-instance")
        .setup(|app, _| {
            match Primary::elect(&app.path().app_config_dir()?)? {
                Some(primary) => app.manage(primary),
                None => std::process::exit(0),
            };
            Ok(())
        })
        .build()
}

struct Event(OwnedHandle);

impl Event {
    fn new(name: Option<&[u16]>) -> io::Result<Self> {
        // Non-inheritable auto-reset event; coalesces cold-start activation requests.
        let handle =
            unsafe { CreateEventW(ptr::null(), 0, 0, name.map_or(ptr::null(), |s| s.as_ptr())) };
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
        }
    }

    fn signal(&self) -> io::Result<()> {
        if unsafe { SetEvent(self.0.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub(super) struct Primary {
    // Windows holds this writer reservation until the last owner handle closes, even on crash.
    // The small file can stay on disk between launches. The PID only grants foreground rights.
    _writer: File,
    activate: Arc<Event>,
    stop: Arc<Event>,
}

impl Primary {
    fn elect(dir: &Path) -> io::Result<Option<Self>> {
        fs::create_dir_all(dir)?;
        let directory = dir.canonicalize()?;
        let digest = Sha256::digest(
            directory
                .as_os_str()
                .encode_wide()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let name: Vec<u16> = format!("Global\\Nihonco-activate-{}", hex::encode(digest))
            .encode_utf16()
            .chain([0])
            .collect();
        // Open the event before competing for ownership: a request from a second launch
        // remains signalled even while the primary is still opening SQLite and its windows.
        let activate = Arc::new(Event::new(Some(&name))?);
        let path = directory.join("desktop-instance.lock");
        match OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
        {
            Ok(mut writer) => {
                writer.write_all(&std::process::id().to_le_bytes())?;
                Ok(Some(Self {
                    _writer: writer,
                    activate,
                    stop: Arc::new(Event::new(None)?),
                }))
            }
            Err(err) if err.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
                let mut pid = [0; 4];
                if File::open(&path)
                    .and_then(|mut file| file.read_exact(&mut pid))
                    .is_ok()
                {
                    // Foreground rights are best-effort under Windows focus policy.
                    unsafe { AllowSetForegroundWindow(u32::from_le_bytes(pid)) };
                }
                activate.signal()?;
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    pub(super) fn listen(&self, app: AppHandle) -> io::Result<()> {
        let activate = self.activate.clone();
        let stop = self.stop.clone();
        thread::Builder::new()
            .name("desktop-activation".into())
            .spawn(move || {
                let handles = [stop.0.as_raw_handle(), activate.0.as_raw_handle()];
                loop {
                    match unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) } {
                        WAIT_OBJECT_0 => break,
                        value if value == WAIT_OBJECT_0 + 1 => {
                            let handle = app.clone();
                            if app
                                .run_on_main_thread(move || {
                                    if let Err(error) = crate::window::show_pet(&handle) {
                                        eprintln!("Could not activate the desktop pet: {error}");
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                        _ => {
                            eprintln!(
                                "Desktop activation wait failed: {}",
                                io::Error::last_os_error()
                            );
                            break;
                        }
                    }
                }
            })?;
        Ok(())
    }

    pub(super) fn stop(&self) {
        let _ = self.stop.signal();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    #[test]
    fn simultaneous_launches_elect_one_writer_and_queue_one_wake_before_ui() {
        let profile = tempfile::tempdir().unwrap();
        let barrier = Barrier::new(8);
        let primaries: Vec<_> = thread::scope(|scope| {
            (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        Primary::elect(profile.path()).unwrap()
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .filter_map(|job| job.join().unwrap())
                .collect()
        });
        assert_eq!(primaries.len(), 1);
        let signal = primaries[0].activate.0.as_raw_handle();
        assert_eq!(unsafe { WaitForSingleObject(signal, 0) }, WAIT_OBJECT_0);
        assert_eq!(unsafe { WaitForSingleObject(signal, 0) }, WAIT_TIMEOUT);
        assert!(Primary::elect(profile.path()).unwrap().is_none());
        assert_eq!(unsafe { WaitForSingleObject(signal, 0) }, WAIT_OBJECT_0);
        drop(primaries);
        assert!(Primary::elect(profile.path()).unwrap().is_some());
    }

    #[test]
    fn process_death_releases_writer() {
        const FIXTURE: &str = "NIHONCO_TEST_INSTANCE_DEATH_PROFILE";
        if let Some(dir) = std::env::var_os(FIXTURE) {
            let path = Path::new(&dir);
            let _owner = Primary::elect(path).unwrap().unwrap();
            fs::write(path.join("ready"), []).unwrap();
            thread::sleep(Duration::from_secs(20));
            return;
        }
        let profile = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "single_instance::tests::process_death_releases_writer",
            ])
            .env(FIXTURE, profile.path())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !profile.path().join("ready").exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let secondary = Primary::elect(profile.path());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(secondary.unwrap().is_none());
        assert!(Primary::elect(profile.path()).unwrap().is_some());
    }
}

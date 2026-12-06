use nihonco_core::{
    commands::VoiceCommandAction,
    dto::{SmtcCommandResult, SmtcSessionInfo},
    CoreError, CoreResult,
};

#[cfg(any(windows, test))]
fn matches_target(aumid: &str, target: &str) -> bool {
    aumid.eq_ignore_ascii_case(target)
}

/// A locked request never even queries the system's current session.
#[cfg(any(windows, test))]
fn select_session<T, E>(
    target: Option<&str>,
    current: impl FnOnce() -> Result<Option<T>, E>,
    available: impl FnOnce() -> Result<Vec<(String, T)>, E>,
) -> Result<Option<T>, E> {
    match target {
        None => current(),
        Some(target) => Ok(available()?
            .into_iter()
            .find(|(id, _)| matches_target(id, target))
            .map(|(_, session)| session)),
    }
}

#[cfg(any(windows, test))]
fn missing_session(target: Option<&str>) -> SmtcCommandResult {
    SmtcCommandResult {
        target_aumid: target.map(str::to_owned),
        message: if target.is_some() {
            "目标播放器当前未运行或未上报媒体会话"
        } else {
            "当前没有可用的媒体会话"
        }
        .into(),
        ..Default::default()
    }
}

#[cfg(any(windows, test))]
fn now_playing(title: &str, artist: &str) -> String {
    match (title.trim(), artist.trim()) {
        ("", "") => "播放器未提供曲目信息".into(),
        ("", artist) => format!("正在播放：{artist}"),
        (title, "") => format!("正在播放：《{title}》"),
        (title, artist) => format!("正在播放：《{title}》 - {artist}"),
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows::{
        core::{Error, Result},
        Media::Control::{
            GlobalSystemMediaTransportControlsSession as Session,
            GlobalSystemMediaTransportControlsSessionManager as Manager,
            GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
        },
        Win32::{
            Foundation::{E_POINTER, RPC_E_CHANGED_MODE},
            System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
        },
    };

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { RoUninitialize() }
        }
    }

    // IPC calls us on a blocking worker. If its apartment was set by another user
    // of the pool, use a fresh thread before creating any WinRT objects.
    fn on_mta<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> CoreResult<T> {
        let run = || {
            let _apartment = Apartment;
            work()
        };
        let result = match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => run(),
            Err(e) if e.code() == RPC_E_CHANGED_MODE => std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
                        run()
                    })
                    .join()
            })
            .map_err(|_| CoreError::Audio("媒体控制线程异常结束".into()))?,
            Err(e) => Err(e),
        };
        result.map_err(|e| CoreError::Audio(format!("Windows 媒体会话访问失败：{e}")))
    }

    fn manager() -> Result<Manager> {
        Manager::RequestAsync()?.join()
    }

    fn current(manager: &Manager) -> Result<Option<Session>> {
        match manager.GetCurrentSession() {
            Ok(session) => Ok(Some(session)),
            Err(e) if e.code() == E_POINTER || e.code() == Error::empty().code() => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn track(session: &Session) -> (String, String) {
        session
            .TryGetMediaPropertiesAsync()
            .and_then(|op| op.join())
            .map(|p| {
                (
                    p.Title().unwrap_or_default().to_string(),
                    p.Artist().unwrap_or_default().to_string(),
                )
            })
            .unwrap_or_default()
    }

    pub fn list_sessions() -> CoreResult<Vec<SmtcSessionInfo>> {
        on_mta(|| {
            let manager = manager()?;
            let current_id = current(&manager)?
                .and_then(|s| s.SourceAppUserModelId().ok())
                .map(|id| id.to_string());
            let sessions = manager.GetSessions()?;
            let mut infos = Vec::new();
            for i in 0..sessions.Size()? {
                let session = sessions.GetAt(i)?;
                let aumid = session.SourceAppUserModelId()?.to_string();
                let (title, artist) = track(&session);
                let playback_status =
                    match session.GetPlaybackInfo().and_then(|p| p.PlaybackStatus()) {
                        Ok(Status::Playing) => "playing",
                        Ok(Status::Paused) => "paused",
                        Ok(Status::Stopped) => "stopped",
                        Ok(Status::Closed) => "closed",
                        Ok(Status::Changing) => "changing",
                        Ok(Status::Opened) => "opened",
                        _ => "unknown",
                    }
                    .into();
                infos.push(SmtcSessionInfo {
                    is_current: current_id
                        .as_ref()
                        .is_some_and(|id| matches_target(&aumid, id)),
                    aumid,
                    title,
                    artist,
                    playback_status,
                });
            }
            Ok(infos)
        })
    }

    pub fn execute_media_action(
        action: &VoiceCommandAction,
        target: Option<&str>,
    ) -> CoreResult<SmtcCommandResult> {
        on_mta(|| {
            let manager = manager()?;
            let selected = select_session(
                target,
                || current(&manager),
                || {
                    let sessions = manager.GetSessions()?;
                    (0..sessions.Size()?)
                        .map(|i| {
                            let session = sessions.GetAt(i)?;
                            Ok((session.SourceAppUserModelId()?.to_string(), session))
                        })
                        .collect()
                },
            )?;
            let Some(session) = selected else {
                return Ok(missing_session(target));
            };
            let aumid = session.SourceAppUserModelId()?.to_string();
            use VoiceCommandAction::*;
            let (ok, message) = match action {
                MediaNext => (session.TrySkipNextAsync()?.join()?, "⏭ 下一首"),
                MediaPrev => (session.TrySkipPreviousAsync()?.join()?, "⏮ 上一首"),
                MediaPause => (session.TryPauseAsync()?.join()?, "已暂停"),
                MediaPlay => (session.TryPlayAsync()?.join()?, "已继续播放"),
                MediaNowPlaying => {
                    let (title, artist) = track(&session);
                    return Ok(SmtcCommandResult {
                        ok: true,
                        target_aumid: Some(aumid),
                        message: now_playing(&title, &artist),
                        title: Some(title),
                        artist: Some(artist),
                    });
                }
                _ => (false, "不支持此媒体操作"),
            };
            Ok(SmtcCommandResult {
                ok,
                target_aumid: Some(aumid),
                message: if ok {
                    message
                } else {
                    "播放器未执行此操作"
                }
                .into(),
                ..Default::default()
            })
        })
    }
}

#[cfg(windows)]
pub use platform::{execute_media_action, list_sessions};

#[cfg(not(windows))]
pub fn list_sessions() -> CoreResult<Vec<SmtcSessionInfo>> {
    Err(CoreError::NotImplemented(
        "当前平台不支持 Windows 媒体控制".into(),
    ))
}
#[cfg(not(windows))]
pub fn execute_media_action(
    _: &VoiceCommandAction,
    _: Option<&str>,
) -> CoreResult<SmtcCommandResult> {
    Err(CoreError::NotImplemented(
        "当前平台不支持 Windows 媒体控制".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn locked_target_must_match_whole_aumid() {
        let ids = ["Browser.Video", "Music.Player.Beta", "Music.Player"];
        let select = |target| {
            select_session(
                Some(target),
                || panic!("queried current browser"),
                || Ok::<_, ()>(ids.map(|id| (id.to_owned(), id)).to_vec()),
            )
            .unwrap()
        };
        assert_eq!(select("music.PLAYER"), Some("Music.Player"));
        assert_eq!(select("Other.Player"), None);
        let result = missing_session(Some("Other.Player"));
        assert!(!result.ok);
        assert_eq!(result.target_aumid.as_deref(), Some("Other.Player"));
        assert!(result.message.contains("未运行"));
    }
    #[test]
    fn formats_available_metadata() {
        assert_eq!(now_playing("帰路", "凛"), "正在播放：《帰路》 - 凛");
        assert_eq!(now_playing("帰路", ""), "正在播放：《帰路》");
        assert_eq!(now_playing("", ""), "播放器未提供曲目信息");
    }
}

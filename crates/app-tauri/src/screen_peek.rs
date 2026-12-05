use std::sync::{Mutex, TryLockError};

use nihonco_core::dto::{ScreenCaptureScope, ScreenPeekRequest, ScreenPeekResponse};
use nihonco_core::{ApiError, CoreError, CoreResult};
use tauri::{async_runtime::spawn_blocking, AppHandle, Manager};

use crate::AppState;

#[cfg(windows)]
mod jpeg;
#[cfg(windows)]
mod windows;

#[derive(Default)]
pub(crate) struct ScreenPeekState(Mutex<Option<LastCapture>>);

struct LastCapture {
    generation: u64,
    scope: ScreenCaptureScope,
    target: usize,
    fingerprint: Fingerprint,
}

#[derive(Debug, PartialEq, Eq)]
enum Skip {
    Privacy { keyword: String },
    NoWindow,
    ChangedWindow,
}

impl Skip {
    fn error(self) -> CoreError {
        CoreError::InvalidInput(match self {
            Self::Privacy { keyword } => {
                format!("当前画面有窗口命中隐私黑名单关键词「{keyword}」，已跳过看屏")
            }
            Self::NoWindow => "没有可看的前台窗口，请解锁电脑并打开一个应用后重试".into(),
            Self::ChangedWindow => "看屏时窗口发生切换，请重试".into(),
        })
    }
}

#[tauri::command]
#[specta::specta]
pub async fn capture_and_peek_screen(
    app: AppHandle,
    user_hint: Option<String>,
    auto: bool,
    expected_generation: Option<String>,
) -> Result<Option<ScreenPeekResponse>, ApiError> {
    let generation = app.state::<AppState>().core.chat_generation();
    crate::commands::chat::check_generation(expected_generation.as_deref(), generation)?;
    spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut last = match state.screen_peek.0.try_lock() {
            Ok(last) => last,
            Err(TryLockError::WouldBlock) if auto => return Ok(None),
            Err(TryLockError::WouldBlock) => {
                return Err(CoreError::InvalidInput("正在看屏幕，请稍候".into()));
            }
            Err(TryLockError::Poisoned(_)) => {
                return Err(CoreError::InvalidInput("看屏状态不可用，请重启应用".into()));
            }
        };
        let cfg = state.core.get_config()?.screen_peek;
        if auto && !cfg.auto_enabled {
            return Ok(None);
        }
        let captured = match capture(cfg.capture_scope, &cfg.blocked_window_keywords)? {
            Ok(captured) => captured,
            Err(_) if auto => return Ok(None),
            Err(reason) => return Err(reason.error()),
        };
        let fingerprint = captured.frame.fingerprint();
        if auto
            && last.as_ref().is_some_and(|previous| {
                previous.generation == generation
                    && previous.scope == cfg.capture_scope
                    && previous.target == captured.target
                    && previous.fingerprint.near(fingerprint)
            })
        {
            return Ok(None);
        }
        let request = ScreenPeekRequest {
            image_base64_jpeg: crate::commands::audio::encode_base64(
                &captured.frame.jpeg(cfg.max_image_width)?,
            ),
            window_title: cfg.send_window_title.then_some(captured.title),
            user_hint,
        };
        // Recheck preferences in case they were edited while the capture was being prepared.
        let latest = state.core.get_config()?.screen_peek;
        if (auto && !latest.auto_enabled)
            || latest.capture_scope != cfg.capture_scope
            || latest.blocked_window_keywords != cfg.blocked_window_keywords
            || latest.send_window_title != cfg.send_window_title
            || latest.max_image_width != cfg.max_image_width
        {
            return if auto {
                Ok(None)
            } else {
                Err(CoreError::InvalidInput("看屏设置已更改，请重试".into()))
            };
        }
        let response = state.core.run_admitted_screen_peek(&request, generation)?;
        *last = Some(LastCapture {
            generation,
            scope: cfg.capture_scope,
            target: captured.target,
            fingerprint,
        });
        Ok(Some(response))
    })
    .await
    .map_err(|error| CoreError::InvalidInput(format!("看屏任务失败：{error}")))?
    .map_err(ApiError::from)
}

struct Capture {
    target: usize,
    title: String,
    frame: Frame,
}

fn capture(scope: ScreenCaptureScope, keywords: &[String]) -> CoreResult<Result<Capture, Skip>> {
    #[cfg(windows)]
    return windows::capture(scope, keywords);
    #[cfg(not(windows))]
    {
        let _ = (scope, keywords);
        Err(CoreError::NotImplemented("看屏暂仅支持 Windows".into()))
    }
}

fn blocked_title(title: &str, keywords: &[String]) -> Option<String> {
    let title = title.to_lowercase();
    keywords.iter().find_map(|keyword| {
        let keyword = keyword.trim();
        (!keyword.is_empty() && title.contains(&keyword.to_lowercase()))
            .then(|| keyword.to_owned())
    })
}

struct Frame {
    width: usize,
    height: usize,
    bgra: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Fingerprint {
    edges: u64,
    mean: [u8; 3],
}

impl Fingerprint {
    fn near(self, other: Self) -> bool {
        (self.edges ^ other.edges).count_ones() <= 5
            && self
                .mean
                .into_iter()
                .zip(other.mean)
                .all(|(left, right)| left.abs_diff(right) <= 6)
    }
}

impl Frame {
    // Average each source cell. This also suppresses single-pixel noise in the fingerprint.
    fn scaled(&self, width: usize, height: usize) -> Self {
        let mut pixels = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            let top = y * self.height / height;
            let bottom = ((y + 1) * self.height / height).max(top + 1);
            for x in 0..width {
                let left = x * self.width / width;
                let right = ((x + 1) * self.width / width).max(left + 1);
                let mut channels = [0usize; 3];
                for row in top..bottom {
                    let start = (row * self.width + left) * 4;
                    let end = start + (right - left) * 4;
                    for pixel in self.bgra[start..end].as_chunks::<4>().0 {
                        channels[0] += pixel[0] as usize;
                        channels[1] += pixel[1] as usize;
                        channels[2] += pixel[2] as usize;
                    }
                }
                let count = (right - left) * (bottom - top);
                pixels.extend(channels.map(|channel| (channel / count) as u8));
                pixels.push(0);
            }
        }
        Self {
            width,
            height,
            bgra: pixels,
        }
    }

    fn fingerprint(&self) -> Fingerprint {
        let thumbnail = self.scaled(9, 8);
        let mut edges = 0u64;
        let mut channels = [0u32; 3];
        for row in thumbnail.bgra.as_chunks::<{ 9 * 4 }>().0 {
            let luma = |p: &[u8]| 29 * p[0] as u32 + 150 * p[1] as u32 + 77 * p[2] as u32;
            for x in 0..8 {
                let offset = x * 4;
                edges =
                    (edges << 1) | u64::from(luma(&row[offset..]) > luma(&row[offset + 4..]) + 256);
            }
            for pixel in row.as_chunks::<4>().0 {
                channels[0] += pixel[0] as u32;
                channels[1] += pixel[1] as u32;
                channels[2] += pixel[2] as u32;
            }
        }
        Fingerprint {
            edges,
            mean: channels.map(|channel| (channel / 72) as u8),
        }
    }

    fn jpeg(self, max_width: u32) -> CoreResult<Vec<u8>> {
        #[cfg(windows)]
        {
            let max_w = (max_width as usize).clamp(512, 1920);
            let mut frame = if self.width > max_w {
                self.scaled(max_w, (self.height * max_w / self.width).max(1))
            } else {
                self
            };
            jpeg::encode(&mut frame)
        }
        #[cfg(not(windows))]
        {
            let _ = max_width;
            Err(CoreError::NotImplemented("看屏暂仅支持 Windows".into()))
        }
    }
}

#[cfg(test)]
mod tests;

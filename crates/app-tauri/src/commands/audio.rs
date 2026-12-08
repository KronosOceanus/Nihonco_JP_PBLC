use base64::{engine::general_purpose::STANDARD, Engine as _};
use nihonco_audio::mic::{CapturedAudio, NativeMicStatus};
use nihonco_core::dto::{
    AsrOptions, MicStatusDto, MicTranscribeResult, RubySpan, SpeakerInfo, Token, TtsConfig,
    TtsProviderMode, TtsRequest, TtsResolveRequest, TtsSynthesisResponse, VoicePersonaInfo,
};
use nihonco_core::traits::TtsEngine;
use nihonco_core::{ApiError, CoreError, CoreResult};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Manager, State};

use crate::AppState;

#[tauri::command]
#[specta::specta]
pub async fn list_tts_speakers(
    app: AppHandle,
    external_url: Option<String>,
    builtin: Option<bool>,
) -> Result<Vec<SpeakerInfo>, ApiError> {
    audio_worker(move || {
        let state = app.state::<AppState>();
        match external_url {
            Some(url) => crate::runtime::open_external_tts(&url)?.list_speakers(),
            None if builtin == Some(true) => state.list_builtin_tts_speakers(),
            None => state.core.list_tts_speakers(),
        }
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub fn list_voice_personas(state: State<'_, AppState>) -> Vec<VoicePersonaInfo> {
    state.core.list_voice_personas()
}

const PREVIEW_SAMPLE_JP: &str = "こんにちは！今日も一緒に日本語を楽しもうね。";

#[tauri::command]
#[specta::specta]
pub async fn fetch_voice_persona_sample(
    app: tauri::AppHandle,
    speaker_name: String,
) -> Result<nihonco_core::dto::VoiceSampleResponse, ApiError> {
    use tauri::{Emitter, Manager};
    audio_worker(move || {
        let (bytes, cached) =
            app.state::<AppState>()
                .fetch_voice_sample(&speaker_name, |event| {
                    let _ = app.emit("voice-sample-progress", event);
                })?;
        Ok(nihonco_core::dto::VoiceSampleResponse {
            mime: "audio/wav".into(),
            data_base64: encode_base64(&bytes),
            cached,
        })
    })
    .await
}

/// Unified TTS preview for all three modes (built-in VOICEVOX, External HTTP, Cloud AI)
/// using the unsaved draft settings so users can audition voice/style/prosody before saving.
#[tauri::command]
#[specta::specta]
pub async fn preview_tts(
    app: AppHandle,
    tts: TtsConfig,
    sample_text: Option<String>,
) -> Result<String, ApiError> {
    audio_worker(move || {
        let state = app.state::<AppState>();
        state.check_tts_ready(&tts)?;
        let text = sample_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(PREVIEW_SAMPLE_JP)
            .to_string();
        match tts.mode {
            TtsProviderMode::CloudAi => {
                preview_cloud_tts(&state.core, &tts, &state.core.get_config()?.llm, text)
            }
            TtsProviderMode::ExternalHttp => {
                let url = tts.external_url.as_deref().unwrap_or_default();
                let engine = crate::runtime::open_external_tts(url)?;
                let wav = engine.synthesize(&TtsRequest {
                    text,
                    speaker_id: tts.speaker_id,
                    speed_scale: Some(tts.speed_scale),
                    cloud_pitch_scale: None,
                    pitch_scale: Some(tts.pitch_scale),
                    intonation_scale: Some(tts.intonation_scale),
                    volume_scale: Some(tts.volume_scale),
                    emotion_hint: None,
                    voice_override: None,
                    expected_ruby: None,
                    use_cache: false,
                })?;
                Ok(encode_base64(&wav))
            }
            TtsProviderMode::VoicevoxBuiltin => {
                let req = TtsRequest {
                    text,
                    speaker_id: tts.speaker_id,
                    speed_scale: Some(tts.speed_scale),
                    cloud_pitch_scale: None,
                    pitch_scale: Some(tts.pitch_scale),
                    intonation_scale: Some(tts.intonation_scale),
                    volume_scale: Some(tts.volume_scale),
                    emotion_hint: None,
                    voice_override: None,
                    expected_ruby: None,
                    use_cache: false,
                };
                if state.core.get_config()?.tts.mode == TtsProviderMode::VoicevoxBuiltin {
                    let synthesized = state.core.synthesize_tts(&req)?;
                    Ok(synthesized.wav_base64)
                } else {
                    let engine = state.open_builtin_tts_engine()?;
                    let wav = engine.synthesize(&req)?;
                    Ok(encode_base64(&wav))
                }
            }
        }
    })
    .await
}

pub(crate) fn preview_cloud_tts(
    core: &nihonco_core::CoreService,
    tts: &TtsConfig,
    llm: &nihonco_core::dto::LlmConfig,
    text: String,
) -> CoreResult<String> {
    let engine = crate::runtime::open_cloud_tts(tts, llm)?;
    let synthesis = core.synthesize_on(&engine, &TtsRequest {
        text,
        speaker_id: 0,
        speed_scale: Some(tts.speed_scale),
        cloud_pitch_scale: Some(tts.cloud_pitch_scale),
        pitch_scale: None,
        intonation_scale: None,
        volume_scale: None,
        emotion_hint: Some(if tts.cloud_steady_pace_enabled {
            nihonco_core::voice_director::STEADY_CHAT_INSTRUCTION
        } else {
            "Speak Japanese in a warm, cheerful, conversational tone."
        }.into()),
        voice_override: tts.cloud_voice.clone(),
        expected_ruby: None,
        use_cache: false,
    })?;
    Ok(synthesis.wav_base64)
}

#[tauri::command]
#[specta::specta]
pub async fn resolve_tts_request(
    app: AppHandle,
    req: TtsResolveRequest,
) -> Result<TtsRequest, ApiError> {
    audio_worker(move || {
        let state = app.state::<AppState>();
        state.check_tts_ready(&state.core.get_config()?.tts)?;
        state.core.resolve_tts_request(&req)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn preload_tts(state: State<'_, AppState>, speaker_id: u32) -> Result<(), ApiError> {
    let core = state.core.clone();
    audio_worker(move || core.preload_tts(speaker_id)).await
}

#[tauri::command]
#[specta::specta]
pub async fn synthesize_tts(
    app: AppHandle,
    req: TtsRequest,
) -> Result<TtsSynthesisResponse, ApiError> {
    audio_worker(move || app.state::<AppState>().synthesize_tts_cached(&req)).await
}

#[tauri::command]
#[specta::specta]
pub async fn synthesize_wake_reply(app: AppHandle, text: String) -> Result<TtsSynthesisResponse, ApiError> {
    audio_worker(move || app.state::<AppState>().synthesize_wake_reply(text)).await
}

#[tauri::command]
#[specta::specta]
pub async fn get_mic_status(app: AppHandle) -> Result<MicStatusDto, ApiError> {
    audio_worker(move || {
        let state = app.state::<AppState>();
        let session = state.conversation_lock()?;
        Ok(mic_status_dto(
            state.mic.status()?,
            state.is_mic_warming_up(),
            session.mute_seq,
        ))
    })
    .await
}

/// Serialize the native capture transition and its route token, including concurrent IPC callers.
#[derive(Default)]
pub(crate) struct MicSegment(std::sync::Mutex<Option<(String, u64)>>);

impl MicSegment {
    pub(crate) fn start<T>(
        &self,
        core: &nihonco_core::CoreService,
        owner: &str,
        start: impl FnOnce() -> CoreResult<T>,
    ) -> CoreResult<T> {
        let mut segment = self.0.lock().map_err(|e| CoreError::Audio(e.to_string()))?;
        if segment.is_some() {
            return Err(CoreError::Audio("其他录音正在进行中".into()));
        }
        let version = core.asr_route_version()?;
        let status = start()?;
        *segment = Some((owner.into(), version));
        Ok(status)
    }

    // Both stop and cancel consume the token, even when the recorder rejects the captured samples.
    fn end<T>(
        &self,
        owner: Option<&str>,
        finish: impl FnOnce() -> CoreResult<T>,
    ) -> CoreResult<(T, Option<u64>)> {
        let mut segment = self.0.lock().map_err(|e| CoreError::Audio(e.to_string()))?;
        if let (Some(expected), Some((actual, _))) = (owner, segment.as_ref()) {
            if expected != actual {
                return Err(CoreError::Audio("录音属于另一个窗口".into()));
            }
        }
        let version = segment.take().map(|(_, version)| version);
        Ok((finish()?, version))
    }

    pub(crate) fn cancel<T>(
        &self,
        owner: Option<&str>,
        cancel: impl FnOnce() -> CoreResult<T>,
    ) -> CoreResult<T> {
        self.end(owner, cancel).map(|(status, _)| status)
    }

    pub(crate) fn submit(
        &self,
        core: &nihonco_core::CoreService,
        owner: &str,
        options: AsrOptions,
        ordinary_chat: bool,
        stop: impl FnOnce() -> CoreResult<(CapturedAudio, MicStatusDto)>,
    ) -> CoreResult<MicTranscribeResult> {
        let ((captured, status), version) = self.end(Some(owner), stop)?;
        let version =
            version.ok_or_else(|| CoreError::InvalidInput("录音已取消，请重新录音。".into()))?;
        let evidence = nihonco_core::traits::AsrInputEvidence::RawPtt;
        let (asr, chat_text) = if ordinary_chat {
            let (asr, commas) = core.transcribe_chat_pcm_on_route(
                &captured.pcm_16k, &options, evidence, Some(version),
            )?;
            let chat_text = commas.render(&asr.text, &asr.text);
            (asr, chat_text)
        } else {
            (core.transcribe_pcm_on_route(&captured.pcm_16k, &options, evidence, Some(version))?, None)
        };
        Ok(MicTranscribeResult {
            asr,
            chat_text,
            duration_ms: captured.duration_ms,
            mic_status: status,
        })
    }
}

#[tauri::command]
#[specta::specta]
pub async fn start_mic_recording(window: tauri::WebviewWindow) -> Result<MicStatusDto, ApiError> {
    audio_worker(move || {
        let state = window.state::<AppState>();
        let session = state.conversation_lock()?;
        if state.is_mic_warming_up() {
            return Err(CoreError::Audio("语音输入正在冷启动预热，请稍候…".into()));
        }
        state
            .recording
            .start(&state.core, window.label(), || state.mic.start_recording())
            .map(|s| mic_status_dto(s, false, session.mute_seq))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn stop_mic_and_transcribe(
    window: tauri::WebviewWindow,
    options: AsrOptions,
    ordinary_chat: Option<bool>,
) -> Result<MicTranscribeResult, ApiError> {
    audio_worker(move || {
        let state = window.state::<AppState>();
        let session = state.conversation_lock()?;
        let permit = session.permit()?;
        nihonco_audio::asr_cloud::with_capture_permit(permit, || {
            state
                .recording
                .submit(&state.core, window.label(), options, ordinary_chat.unwrap_or_default(), || {
                    let (audio, status) = state.mic.stop_recording()?;
                    let dto = mic_status_dto(status, false, session.mute_seq);
                    drop(session);
                    Ok((audio, dto))
                })
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_mic_recording(window: tauri::WebviewWindow) -> Result<MicStatusDto, ApiError> {
    audio_worker(move || {
        let state = window.state::<AppState>();
        let session = state.conversation_lock()?;
        let is_warming = state.is_mic_warming_up();
        state
            .recording
            .cancel(Some(window.label()), || state.mic.cancel_recording())
            .map(|s| mic_status_dto(s, is_warming, session.mute_seq))
    })
    .await
}

pub(crate) fn mic_status_dto(
    status: NativeMicStatus,
    warming_up: bool,
    mute_seq: u64,
) -> MicStatusDto {
    MicStatusDto {
        device_name: status.device_name,
        is_bluetooth: status.is_bluetooth,
        effective_mode: status.effective_mode,
        stream_open: status.stream_open,
        recording: status.recording,
        continuous_active: status.continuous_active,
        hard_muted: status.hard_muted,
        warming_up,
        mute_seq,
    }
}

pub(crate) fn encode_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

async fn audio_worker<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Audio(format!("native audio worker failed: {error}")))?
        .map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn start_continuous_conversation(
    app: AppHandle,
    options: AsrOptions,
) -> Result<MicStatusDto, ApiError> {
    audio_worker(move || app.state::<AppState>().start_conversation(&app, options)).await
}

#[tauri::command]
#[specta::specta]
pub async fn stop_continuous_conversation(
    app: AppHandle,
    session_gen: Option<u32>,
) -> Result<MicStatusDto, ApiError> {
    audio_worker(move || {
        app.state::<AppState>().stop_conversation(&app, "stopped", session_gen.map(u64::from))
    })
    .await
}

fn check_continuous_caller(window: &tauri::WebviewWindow) -> CoreResult<()> {
    if window.label() == "pet" {
        Ok(())
    } else {
        Err(CoreError::InvalidInput("连续对话只能由桌宠窗口应答".into()))
    }
}

#[tauri::command]
#[specta::specta]
pub fn ack_continuous_utterance(
    window: tauri::WebviewWindow,
    session_gen: u32,
    utterance_id: u32,
    accepted: bool,
) -> Result<bool, ApiError> {
    check_continuous_caller(&window)?;
    Ok(window.state::<AppState>().ack_continuous_utterance(
        session_gen.into(), utterance_id.into(), accepted,
    )?)
}

#[tauri::command]
#[specta::specta]
pub fn release_continuous_turn(
    window: tauri::WebviewWindow,
    session_gen: u32,
    utterance_id: u32,
) -> Result<(), ApiError> {
    check_continuous_caller(&window)?;
    Ok(window.state::<AppState>().release_continuous_turn(session_gen.into(), utterance_id.into())?)
}

#[tauri::command]
#[specta::specta]
pub fn accept_wake_reply(window: tauri::WebviewWindow, session_gen: u32) -> Result<bool, ApiError> {
    check_continuous_caller(&window)?;
    Ok(window.state::<AppState>().accept_wake_reply(session_gen.into())?)
}

#[tauri::command]
#[specta::specta]
pub fn finish_wake_reply(window: tauri::WebviewWindow, session_gen: u32) -> Result<(), ApiError> {
    check_continuous_caller(&window)?;
    Ok(window.state::<AppState>().finish_wake_reply(session_gen.into())?)
}

#[tauri::command]
#[specta::specta]
pub async fn set_hard_mute(app: AppHandle, muted: bool) -> Result<MicStatusDto, ApiError> {
    audio_worker(move || app.state::<AppState>().change_mute(&app, Some(muted))).await
}

// WebView sends a monotonically increasing JS safe integer.
#[derive(serde::Deserialize, specta::Type)]
#[serde(transparent)]
pub struct PlaybackId(#[specta(type = u32)] u64);

#[tauri::command]
#[specta::specta]
pub fn notify_tts_playback_state(
    window: tauri::WebviewWindow,
    playback_id: PlaybackId,
    playing: bool,
) -> Result<(), ApiError> {
    check_continuous_caller(&window)?;
    Ok(window.state::<AppState>().playback_state(playback_id.0, playing)?)
}

#[tauri::command]
#[specta::specta]
pub fn tokenize_jp(state: State<'_, AppState>, text: String) -> Result<Vec<Token>, ApiError> {
    state.core.tokenize(&text).map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn furigana_jp(state: State<'_, AppState>, text: String) -> Result<Vec<RubySpan>, ApiError> {
    state.core.furigana(&text).map_err(ApiError::from)
}

#[cfg(test)]
mod tests {
    use super::encode_base64;

    #[test]
    fn wav_request_uses_standard_base64_padding() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(&[0xfb, 0xff, 0xff]), "+///");
    }
}

#[tauri::command]
#[specta::specta]
pub fn get_wake_status(
    state: State<'_, AppState>,
) -> Result<nihonco_core::dto::WakeStatusDto, ApiError> {
    Ok(state.wake_status()?)
}
#[tauri::command]
#[specta::specta]
pub fn test_wake_phrase_g2p(
    language: String,
    reading: String,
) -> Result<nihonco_core::dto::WakeG2pPreviewDto, ApiError> {
    use nihonco_core::{dto::WakeG2pPreviewDto, wake::*};
    let result = match language.as_str() {
        "ja" => kana_to_ja_phonemes(&reading),
        "zh" => pinyin_to_zh_ppinyin(&reading),
        _ => Err(CoreError::InvalidInput("请选择日语或中文".into())),
    };
    Ok(match result {
        Ok(tokens) => WakeG2pPreviewDto {
            ok: true,
            formatted_line: tokens.join(" "),
            tokens,
            error: None,
        },
        Err(e) => WakeG2pPreviewDto {
            error: Some(e.to_string()),
            ..Default::default()
        },
    })
}
#[tauri::command]
#[specta::specta]
pub fn set_wake_exclusive_hold(
    state: State<'_, AppState>,
    holder: String,
    active: bool,
) -> Result<nihonco_core::dto::WakeStatusDto, ApiError> {
    Ok(state.set_wake_hold(holder, active)?)
}
#[tauri::command]
#[specta::specta]
pub fn push_tts_reference_envelope(
    window: tauri::WebviewWindow,
    playback_id: PlaybackId,
    frames_dbfs: Vec<f32>,
) -> Result<(), ApiError> {
    check_continuous_caller(&window)?;
    Ok(window.state::<AppState>().push_reference(playback_id.0, &frames_dbfs)?)
}

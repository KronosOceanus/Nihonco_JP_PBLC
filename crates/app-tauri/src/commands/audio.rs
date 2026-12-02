use nihonco_audio::mic::{NativeMicStatus, ASR_SAMPLE_RATE};
use nihonco_audio::wav::encode_wav_pcm16;
use nihonco_core::dto::{
    AsrOptions, AsrResult, AsrTranscribeRequest, MicStatusDto, MicTranscribeResult, RubySpan,
    SpeakerInfo, Token, TtsConfig, TtsRequest, TtsResolveRequest, TtsSynthesisResponse,
    VoicePersonaInfo,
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

#[tauri::command]
#[specta::specta]
pub async fn preview_cloud_tts(
    state: State<'_, AppState>,
    tts: TtsConfig,
) -> Result<String, ApiError> {
    let core = state.core.clone();
    audio_worker(move || {
        let engine = crate::runtime::open_cloud_tts(&tts, &core.get_config()?.llm)?;
        let wav = engine.synthesize(&TtsRequest {
            text: "こんにちは！今日も一緒に日本語を楽しもうね。".into(),
            speaker_id: 0,
            speed_scale: Some(tts.speed_scale),
            pitch_scale: None,
            intonation_scale: None,
            volume_scale: None,
            emotion_hint: Some("Speak Japanese in a warm, cheerful, conversational tone.".into()),
            voice_override: tts.cloud_voice,
        })?;
        Ok(encode_base64(&wav))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn resolve_tts_request(
    state: State<'_, AppState>,
    req: TtsResolveRequest,
) -> Result<TtsRequest, ApiError> {
    let core = state.core.clone();
    audio_worker(move || core.resolve_tts_request(&req)).await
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
    state: State<'_, AppState>,
    req: TtsRequest,
) -> Result<TtsSynthesisResponse, ApiError> {
    let core = state.core.clone();
    audio_worker(move || core.synthesize_tts(&req)).await
}

#[tauri::command]
#[specta::specta]
pub async fn unload_idle_tts(state: State<'_, AppState>) -> Result<(), ApiError> {
    let core = state.core.clone();
    audio_worker(move || core.unload_idle_tts()).await
}

#[tauri::command]
#[specta::specta]
pub async fn transcribe_asr(
    state: State<'_, AppState>,
    req: AsrTranscribeRequest,
) -> Result<AsrResult, ApiError> {
    let core = state.core.clone();
    audio_worker(move || core.transcribe_asr(&req)).await
}

#[tauri::command]
#[specta::specta]
pub async fn get_mic_status(state: State<'_, AppState>) -> Result<MicStatusDto, ApiError> {
    let mic = state.mic.clone();
    audio_worker(move || mic.status().map(mic_status_dto)).await
}

#[tauri::command]
#[specta::specta]
pub async fn start_mic_recording(state: State<'_, AppState>) -> Result<MicStatusDto, ApiError> {
    let mic = state.mic.clone();
    audio_worker(move || mic.start_recording().map(mic_status_dto)).await
}

#[tauri::command]
#[specta::specta]
pub async fn stop_mic_and_transcribe(
    state: State<'_, AppState>,
    options: AsrOptions,
) -> Result<MicTranscribeResult, ApiError> {
    let mic = state.mic.clone();
    let core = state.core.clone();
    audio_worker(move || {
        let (captured, status) = mic.stop_recording()?;
        let wav = encode_wav_pcm16(&captured.pcm_16k, ASR_SAMPLE_RATE);
        let asr = core.transcribe_asr(&AsrTranscribeRequest {
            wav_base64: encode_base64(&wav),
            options,
        })?;
        Ok(MicTranscribeResult {
            asr,
            duration_ms: captured.duration_ms,
            mic_status: mic_status_dto(status),
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_mic_recording(state: State<'_, AppState>) -> Result<MicStatusDto, ApiError> {
    let mic = state.mic.clone();
    audio_worker(move || mic.cancel_recording().map(mic_status_dto)).await
}

fn mic_status_dto(status: NativeMicStatus) -> MicStatusDto {
    MicStatusDto {
        device_name: status.device_name,
        is_bluetooth: status.is_bluetooth,
        effective_mode: status.effective_mode,
        stream_open: status.stream_open,
        recording: status.recording,
    }
}

// The existing core request takes standard padded Base64. Keep the WAV in-process.
pub(crate) fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or_default();
        let third = chunk.get(2).copied().unwrap_or_default();
        encoded.push(ALPHABET[(first >> 2) as usize] as char);
        encoded.push(ALPHABET[((first & 3) << 4 | second >> 4) as usize] as char);
        encoded.push(if chunk.len() > 1 {
            ALPHABET[((second & 15) << 2 | third >> 6) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            ALPHABET[(third & 63) as usize] as char
        } else {
            '='
        });
    }
    encoded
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
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(&[0xfb, 0xff, 0xff]), "+///");
    }
}

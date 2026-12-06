use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, MutexGuard,
};

use super::AppState;
use crate::commands::audio::mic_status_dto;
use nihonco_audio::{
    asr_cloud::with_capture_permit,
    asr_reazon::StreamingSileroVad,
    endpoint::{Endpoint, EndpointEvent, SpeechFrame, FRAME},
    mic::ContinuousInput,
};
use nihonco_core::{
    assets,
    commands::match_voice_command,
    dto::{AsrOptions, MicStatusDto},
    traits::AsrInputEvidence,
    CoreError, CoreResult,
};
use tauri::{AppHandle, Emitter, Manager};

struct Active {
    endpoint: Endpoint,
    clock: Arc<AtomicU64>,
    permit: Arc<AtomicBool>,
}

pub(crate) struct Conversation {
    generation: u64,
    playback: Option<u64>,
    playback_revision: u64,
    latest_playback_id: Option<u64>,
    active: Option<Active>,
    capture: Arc<AtomicBool>,
    hard_muted: bool,
}
impl Default for Conversation {
    fn default() -> Self {
        Self {
            generation: 0,
            playback: None,
            playback_revision: 0,
            latest_playback_id: None,
            active: None,
            capture: Arc::new(true.into()),
            hard_muted: false,
        }
    }
}

impl Conversation {
    pub(crate) fn permit(&self) -> CoreResult<Arc<AtomicBool>> {
        if self.hard_muted {
            return Err(CoreError::Audio(
                "当前处于彻底闭麦状态，请先解除闭麦".into(),
            ));
        }
        Ok(self.capture.clone())
    }

    fn phase(&self, app: &AppHandle, phase: &str, reason: &str) {
        let _ = app.emit_to("pet","continuous-conversation-state",serde_json::json!({
            "active":self.active.is_some(),"sessionGen":self.generation,"phase":phase,"reason":reason
        }));
    }

    fn invalidate(&mut self) {
        if let Some(active) = self.active.take() {
            active.permit.store(false, Ordering::Release);
        }
    }
}

impl AppState {
    pub(crate) fn conversation_lock(&self) -> CoreResult<MutexGuard<'_, Conversation>> {
        self.conversation
            .lock()
            .map_err(|e| CoreError::Audio(e.to_string()))
    }

    pub(crate) fn start_conversation(
        &self,
        app: &AppHandle,
        options: AsrOptions,
    ) -> CoreResult<MicStatusDto> {
        let config = self.core.get_config()?.voice_session;
        let mut state = self.conversation_lock()?;
        state.permit()?;
        let (status, input) = self.mic.start_continuous()?;
        let clock = input.latest_captured_sample.clone();
        let mut endpoint = Endpoint::new(config, clock.load(Ordering::Acquire));
        if let Some(id) = state.playback {
            endpoint.on_tts_playback_started(id);
        }
        state.active = Some(Active {
            endpoint,
            clock,
            permit: Arc::new(true.into()),
        });
        state.generation += 1;
        let generation = state.generation;
        state.phase(
            app,
            if state.playback.is_some() {
                "playing"
            } else {
                "listening"
            },
            "",
        );
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<AppState>();
            let result = state.consume(&app, generation, input, options);
            if let Ok(mut session) = state.conversation_lock() {
                if session.generation == generation && session.active.is_some() {
                    session.invalidate();
                    let _ = state.mic.stop_continuous();
                    session.phase(&app, "idle", &result.unwrap_or_else(|e| e.to_string()));
                }
            };
        });
        Ok(mic_status_dto(status, false))
    }

    pub(crate) fn stop_conversation(
        &self,
        app: &AppHandle,
        reason: &str,
    ) -> CoreResult<MicStatusDto> {
        let mut state = self.conversation_lock()?;
        state.invalidate();
        let status = self.mic.stop_continuous()?;
        state.phase(app, "idle", reason);
        Ok(mic_status_dto(status, false))
    }

    pub(crate) fn change_mute(
        &self,
        app: &AppHandle,
        requested: Option<bool>,
    ) -> CoreResult<MicStatusDto> {
        let mut state = self.conversation_lock()?;
        let muted = requested.unwrap_or(!state.hard_muted);
        let status = if muted {
            state.capture.store(false, Ordering::Release);
            state.invalidate();
            let status = self.mic.set_hard_muted(true)?;
            self.recording.cancel(None, || Ok(()))?;
            status
        } else {
            let status = self.mic.set_hard_muted(false)?;
            if state.hard_muted {
                state.capture = Arc::new(true.into());
            }
            status
        };
        state.hard_muted = muted;
        if muted {
            state.phase(app, "idle", "hardMute");
        }
        let _ = app.emit_to("pet", "mic-hard-mute-changed", muted);
        Ok(mic_status_dto(status, false))
    }

    pub(crate) fn playback_state(&self, id: u64, playing: bool) -> CoreResult<()> {
        let mut state = self.conversation_lock()?;
        if playing {
            if state.latest_playback_id.is_some_and(|last| id <= last) {
                return Ok(());
            }
            state.latest_playback_id = Some(id);
            state.playback = Some(id);
        } else if state.playback == Some(id) {
            state.playback = None;
        } else {
            return Ok(());
        }
        state.playback_revision += 1;
        if let Some(active) = &mut state.active {
            if playing {
                active.endpoint.on_tts_playback_started(id);
            } else {
                active
                    .endpoint
                    .on_tts_playback_ended(id, active.clock.load(Ordering::Acquire));
            }
            if let Some(app) = &self.app {
                state.phase(app, if playing { "playing" } else { "listening" }, "");
            }
        }
        Ok(())
    }

    fn consume(
        &self,
        app: &AppHandle,
        generation: u64,
        input: ContinuousInput,
        options: AsrOptions,
    ) -> CoreResult<String> {
        let models = self.user_data.join("models");
        let mut vad = StreamingSileroVad::new(
            &models.join(assets::SHERPA_RUNTIME_DIR),
            &models.join("silero_vad.onnx"),
        );
        let mut pending = Vec::new();
        let mut next = 0;
        let mut revision = 0;
        let mut discard_before = 0;
        for chunk in input.rx {
            let mut state = self.conversation_lock()?;
            if state.generation != generation || state.active.is_none() {
                break;
            }
            let gap = chunk.frame_start_sample != next || state.playback_revision != revision;
            revision = state.playback_revision;
            let active = state.active.as_mut().unwrap();
            if gap {
                pending.clear();
                active.endpoint.reset_audio();
                vad.reset();
            }
            next = chunk.frame_start_sample + chunk.samples.len() as u64;
            pending.extend(chunk.samples);
            let mut end = next - pending.len() as u64;
            let mut utterance = None;
            let mut fast_route = None;
            let start = end;
            for frame in pending.as_chunks::<FRAME>().0 {
                end += FRAME as u64;
                if end <= discard_before || active.endpoint.suppressed(end - FRAME as u64) {
                    continue;
                }
                let was_speaking = active.endpoint.speaking();
                let event = active.endpoint.process(SpeechFrame {
                    samples: frame,
                    frame_end_sample: end,
                    latest_captured_sample: active.clock.load(Ordering::Acquire),
                    is_speech: vad.is_speech(frame),
                });
                if was_speaking != active.endpoint.speaking() {
                    let phase = if active.endpoint.speaking() {
                        "speaking"
                    } else {
                        "listening"
                    };
                    let _ = app.emit_to("pet","continuous-conversation-state",serde_json::json!({"active":true,"sessionGen":generation,"phase":phase,"reason":""}));
                }
                match event {
                    Some(EndpointEvent::IdleTimeout) => return Ok("idleTimeout".into()),
                    Some(EndpointEvent::Utterance { pcm_16k, speech_ms }) => {
                        utterance = Some((pcm_16k, speech_ms));
                        break;
                    }
                    None => {
                        let latest = active.clock.load(Ordering::Acquire);
                        if active.endpoint.fast_probe_due(end, latest)
                            && self.core.fast_voice_commands_enabled()?
                        {
                            if let Some(version) = self.core.local_asr_route_version()? {
                                utterance = active.endpoint.fast_probe_candidate(
                                    end,
                                    active.clock.load(Ordering::Acquire),
                                );
                                if utterance.is_some() {
                                    fast_route = Some(version);
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            pending.drain(..(end - start) as usize);
            if let Some((pcm, speech_ms)) = utterance {
                let permit = active.permit.clone();
                state.phase(app, "thinking", "");
                drop(state);
                let version = match fast_route {
                    Some(version) => version,
                    None => self.core.asr_route_version()?,
                };
                let result = with_capture_permit(permit, || {
                    self.core.transcribe_pcm_on_route(
                        &pcm,
                        &options,
                        AsrInputEvidence::Endpointed { speech_ms },
                        Some(version),
                    )
                });
                let mut state = self.conversation_lock()?;
                if state.generation != generation || state.active.is_none() || state.hard_muted {
                    break;
                }
                if state.playback_revision != revision {
                    continue;
                }
                let fast = fast_route.is_some();
                let result = match result {
                    Ok(result) => result,
                    Err(_) if fast => {
                        state.phase(app, "listening", "");
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                let config = self.core.get_config()?.voice_commands;
                if let Some(binding) = match_voice_command(&config, &result.text, fast) {
                    if fast {
                        state.active.as_mut().unwrap().endpoint.commit_fast_match();
                    }
                    let _ = app.emit_to("pet", "continuous-command-matched", serde_json::json!({
                        "sessionGen":generation, "text":result.text, "binding":binding,
                        "durationMs":pcm.len()/16, "asrElapsedMs":result.elapsed_ms, "fastPath":fast
                    }));
                } else if fast {
                    // Keep both the endpoint's utterance and unprocessed frames from this chunk.
                    state.phase(app, "listening", "");
                    continue;
                } else if !result.text.trim().is_empty() {
                    let _ = app.emit_to("pet","continuous-utterance-ready",serde_json::json!({
                        "sessionGen":generation,"text":result.text,"durationMs":pcm.len()/16,"asrElapsedMs":result.elapsed_ms
                    }));
                }
                state.phase(app, "listening", "");
                if fast {
                    discard_before = end;
                    vad.reset();
                    continue;
                }
                discard_before = input.latest_captured_sample.load(Ordering::Acquire);
                pending.clear();
                vad.reset();
            }
        }
        Ok("麦克风已断开".into())
    }
}

pub(crate) fn toggle_mute(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = app.state::<AppState>().change_mute(&app, None) {
            tracing::warn!(%error,"切换闭麦失败");
        }
    });
}

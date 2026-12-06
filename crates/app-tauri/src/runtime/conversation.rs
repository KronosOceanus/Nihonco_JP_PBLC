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
    route: u64,
    barge: Option<nihonco_audio::barge_in::BargeInDetector>,
    barge_pcm: Vec<f32>,
    wake_prefixes: Option<Vec<String>>,
    wake_backup: Vec<f32>,
    backup_start: u64,
    wake_end: u64,
    quiet_until: u64,
    endpoint: Endpoint,
    clock: Arc<AtomicU64>,
    permit: Arc<AtomicBool>,
}

pub(crate) struct Conversation {
    generation: u64,
    pub(super) playback: Option<u64>,
    playback_revision: u64,
    latest_playback_id: Option<u64>,
    active: Option<Active>,
    capture: Arc<AtomicBool>,
    hard_muted: bool,
    pub(crate) mute_seq: u64,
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
            mute_seq: 0,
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
        self.begin_conversation(app, options, None)
    }

    pub(super) fn start_conversation_from_wake(
        &self,
        app: &AppHandle,
        wake: super::wake::WakeStart,
    ) -> CoreResult<MicStatusDto> {
        let options = AsrOptions {
            language: self.core.get_config()?.asr.language,
            ..Default::default()
        };
        self.begin_conversation(app, options, Some(wake))
    }
    fn begin_conversation(
        &self,
        app: &AppHandle,
        options: AsrOptions,
        wake: Option<super::wake::WakeStart>,
    ) -> CoreResult<MicStatusDto> {
        let cfg = self.core.get_config()?;
        let config = cfg.voice_session;
        let mut state = self.conversation_lock()?;
        state.permit()?;
        let route = self.core.asr_route_version()?;
        let (status, input) = if let Some(w) = &wake {
            let guard = self.wake_lock()?;
            if route != w.route
                || guard.revision != w.revision
                || !guard.holds.is_empty()
                || state.playback.is_some()
                || state.active.is_some()
            {
                return Err(CoreError::Audio("唤醒已暂停".into()));
            }
            self.mic.promote_standby(w.replay_start)?
        } else {
            self.mic.start_continuous()?
        };
        let clock = input.latest_captured_sample.clone();
        let mut endpoint = Endpoint::new(config, clock.load(Ordering::Acquire));
        if let Some(id) = state.playback {
            endpoint.on_tts_playback_started(id);
        }
        let mut barge = cfg.wake_word.barge_in_enabled.then(|| {
            nihonco_audio::barge_in::BargeInDetector::new(cfg.wake_word.barge_in_delta_db)
        });
        if let (Some(d), Some(id)) = (&mut barge, state.playback) {
            d.on_playback_started(id);
        }
        state.active = Some(Active {
            route,
            barge,
            barge_pcm: Vec::new(),
            wake_prefixes: wake.as_ref().map(|w| w.prefixes.clone()),
            quiet_until: wake
                .as_ref()
                .filter(|w| !w.continuation)
                .map_or(0, |w| w.replay_start),
            backup_start: wake.as_ref().map_or(0, |w| w.backup_start),
            wake_end: wake.as_ref().map_or(0, |w| w.hit.wake_end_sample),
            wake_backup: wake.as_ref().map(|w| w.backup.clone()).unwrap_or_default(),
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
        if let Some(w) = &wake {
            let payload = serde_json::json!({"sessionGen":generation,"language":w.hit.lang,"label":w.hit.label,"hasContinuation":w.continuation,"chimeEnabled":cfg.wake_word.chime_enabled});
            for window in ["pet", "settings"] {
                let _ = app.emit_to(window, "wake-word-triggered", &payload);
            }
        }
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<AppState>();
            let result = state.consume(&app, generation, input, options, wake.map(|w| w.replay));
            if let Ok(mut session) = state.conversation_lock() {
                if session.generation == generation && session.active.is_some() {
                    session.invalidate();
                    let _ = state.mic.stop_continuous();
                    session.phase(&app, "idle", &result.unwrap_or_else(|e| e.to_string()));
                }
            };
        });
        Ok(mic_status_dto(status, false, state.mute_seq))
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
        Ok(mic_status_dto(status, false, state.mute_seq))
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
        state.mute_seq += 1;
        let seq = state.mute_seq;
        drop(state);
        let _ = app.emit_to(
            "pet",
            "mic-hard-mute-changed",
            serde_json::json!({ "muted": muted, "seq": seq }),
        );
        self.reconcile_wake_standby()?;
        Ok(mic_status_dto(status, false, seq))
    }

    pub(super) fn configure_barge_in(&self, enabled: bool, delta: u8) -> CoreResult<()> {
        let mut state = self.conversation_lock()?;
        if let Some(active) = state.active.as_mut() {
            if let (true, Some(detector)) = (enabled, &mut active.barge) {
                detector.set_delta(delta);
                return Ok(());
            }
            active.barge_pcm.clear();
            // A newly enabled detector starts at the next playback announcement.
            active.barge = enabled.then(|| nihonco_audio::barge_in::BargeInDetector::new(delta));
        }
        Ok(())
    }
    pub(crate) fn push_reference(&self, id: u64, frames: &[f32]) -> CoreResult<()> {
        if let Some(d) = self
            .conversation_lock()?
            .active
            .as_mut()
            .and_then(|a| a.barge.as_mut())
        {
            d.push_reference_frames(id, frames);
        }
        Ok(())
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
        if playing {
            self.mic.set_standby_enabled(false)?;
        }
        state.playback_revision += 1;
        if let Some(active) = &mut state.active {
            active.barge_pcm.clear();
            if let Some(d) = &mut active.barge {
                if playing {
                    d.on_playback_started(id)
                } else {
                    d.on_playback_ended(id)
                }
            }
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
        replay: Option<nihonco_audio::mic::ContinuousChunk>,
    ) -> CoreResult<String> {
        let models = self.user_data.join("models");
        let mut vad = StreamingSileroVad::new(
            &models.join(assets::SHERPA_RUNTIME_DIR),
            &models.join("silero_vad.onnx"),
        );
        let mut pending = Vec::new();
        let mut next = 0;
        let mut revision = 0;
        let mut skip_opening = replay.is_none();
        let mut discard_before = 0;
        for chunk in replay.into_iter().chain(input.rx) {
            let mut state = self.conversation_lock()?;
            if state.generation != generation || state.active.is_none() {
                break;
            }
            let gap = chunk.frame_start_sample != next || state.playback_revision != revision;
            revision = state.playback_revision;
            let playback = state.playback;
            let active = state.active.as_mut().unwrap();
            if skip_opening {
                discard_before = chunk.frame_start_sample + 240 * 16;
                skip_opening = false;
            }
            let route = self.core.asr_route_version()?;
            let switched = active.route != route;
            if switched {
                active.route = route;
                discard_before = self.mic.flush_continuous()?;
                let _ = app.emit_to("pet", "continuous-conversation-state", serde_json::json!({
                    "active": true, "sessionGen": generation, "phase": if playback.is_some() {"playing"} else {"listening"}, "reason": ""
                }));
                active.wake_backup.clear();
                active.wake_prefixes = None;
                active.quiet_until = 0;
            }
            if gap || switched {
                pending.clear();
                active.barge_pcm.clear();
                if chunk.frame_start_sample != next {
                    if let (Some(id), Some(d)) = (playback, &mut active.barge) {
                        d.on_playback_ended(id);
                    }
                }
                active.endpoint.reset_audio();
                vad.reset();
            }
            next = chunk.frame_start_sample + chunk.samples.len() as u64;
            pending.extend(chunk.samples);
            let mut end = next - pending.len() as u64;
            let mut utterance = None;
            let mut fast = false;
            let start = end;
            for frame in pending.as_chunks::<FRAME>().0 {
                end += FRAME as u64;
                if let (Some(id), Some(d)) = (playback, &mut active.barge) {
                    let speech = vad.is_speech(frame);
                    active.barge_pcm.extend_from_slice(frame);
                    let mut consumed = 0;
                    for window in active.barge_pcm.as_chunks::<320>().0 {
                        consumed += 320;
                        if d.process_mic_frame(nihonco_audio::barge_in::rms_dbfs(window), speech) {
                            let _ = app.emit_to(
                                "pet",
                                "tts-barge-in-requested",
                                serde_json::json!({"playbackId":id,"sessionGen":generation}),
                            );
                        }
                    }
                    active.barge_pcm.drain(..consumed);
                }
                let frame_start = end - FRAME as u64;
                if frame_start < discard_before || active.endpoint.suppressed(frame_start) {
                    continue;
                }
                if active.quiet_until > 0 {
                    if end <= active.quiet_until {
                        active.endpoint.process(SpeechFrame {
                            samples: frame,
                            frame_end_sample: end,
                            latest_captured_sample: active.clock.load(Ordering::Acquire),
                            is_speech: vad.is_speech(frame),
                        });
                        continue;
                    }
                    active.endpoint.reset_audio();
                    active.quiet_until = 0;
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
                            && self.core.local_asr_route_version()? == Some(route)
                        {
                            utterance = active
                                .endpoint
                                .fast_probe_candidate(end, active.clock.load(Ordering::Acquire));
                            if utterance.is_some() {
                                fast = true;
                                break;
                            }
                        }
                    }
                }
            }
            pending.drain(..(end - start) as usize);
            if let Some((pcm, speech_ms)) = utterance {
                let pcm_start = end.saturating_sub(pcm.len() as u64);
                let pcm = if pcm_start <= active.wake_end + 5760 {
                    let count = pcm_start.saturating_sub(active.backup_start) as usize;
                    if let Some(prefix) = active.wake_backup.get(..count) {
                        let mut full = prefix.to_vec();
                        full.extend(pcm);
                        full
                    } else {
                        pcm
                    }
                } else {
                    pcm
                };
                if !fast
                    && self.core.get_config()?.asr.provider_mode
                        == nihonco_core::dto::AsrProviderMode::CloudAi
                    && !usable_cloud_speech(&pcm, speech_ms)
                {
                    state.phase(app, "listening", "");
                    continue;
                }
                let permit = active.permit.clone();
                state.phase(app, "thinking", "");
                drop(state);
                let result = with_capture_permit(permit, || {
                    self.core.transcribe_pcm_on_route(
                        &pcm,
                        &options,
                        AsrInputEvidence::Endpointed { speech_ms },
                        Some(route),
                    )
                });
                let mut state = self.conversation_lock()?;
                if state.generation != generation || state.active.is_none() || state.hard_muted {
                    break;
                }
                if self.core.asr_route_version()? != route || state.playback_revision != revision {
                    continue;
                }
                let mut result = match result {
                    Ok(result) => result,
                    Err(_) if fast => {
                        state.phase(app, "listening", "");
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                let active = state.active.as_mut().unwrap();
                if let Some(prefixes) = &active.wake_prefixes {
                    use nihonco_core::wake::{strip_wake_prefix_with_tokens, WakePrefixOutcome};
                    let tokens = self.core.tokenize(&result.text).unwrap_or_default();
                    match strip_wake_prefix_with_tokens(&result.text, prefixes, &tokens) {
                        WakePrefixOutcome::WakeOnly => {
                            if !fast {
                                active.wake_backup.clear();
                                active.wake_prefixes = None;
                            }
                            state.phase(app, "listening", "");
                            continue;
                        }
                        WakePrefixOutcome::Remainder(clean) => result.text = clean,
                        WakePrefixOutcome::NoPrefix => {}
                    }
                    if !fast {
                        active.wake_prefixes = None;
                        active.wake_backup.clear();
                    }
                }
                let config = self.core.get_config()?.voice_commands;
                if let Some(binding) = match_voice_command(&config, &result.text, fast) {
                    if fast {
                        let a = state.active.as_mut().unwrap();
                        a.wake_prefixes = None;
                        a.wake_backup.clear();
                        a.endpoint.commit_fast_match();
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

// Count voiced windows so a single opening click followed by silence cannot pass.
fn usable_cloud_speech(pcm: &[f32], speech_ms: u32) -> bool {
    speech_ms >= 180
        && pcm
            .as_chunks::<160>()
            .0
            .iter()
            .filter(|window| {
                let mean = window.iter().sum::<f32>() / 160.0;
                window.iter().map(|s| (s - mean).powi(2)).sum::<f32>() / 160.0 > 1e-8
            })
            .take(8)
            .count()
            == 8
}

pub(crate) fn toggle_mute(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = app.state::<AppState>().change_mute(&app, None) {
            tracing::warn!(%error,"切换闭麦失败");
        }
    });
}

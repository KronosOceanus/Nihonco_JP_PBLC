use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::RecvTimeoutError,
    Arc, MutexGuard,
};
use std::time::{Duration, Instant};

use super::AppState;
use crate::commands::audio::mic_status_dto;
use nihonco_audio::{
    asr_cloud::with_capture_permit,
    asr_reazon::StreamingSileroVad,
    endpoint::{Endpoint, EndpointEvent, SpeechFrame, FRAME},
    mic::{ContinuousChunk, ContinuousInput},
};
use nihonco_core::{
    assets,
    commands::match_voice_command,
    dto::{AsrOptions, MicStatusDto},
    traits::AsrInputEvidence,
    CoreError, CoreResult,
};
use tauri::{AppHandle, Emitter, Manager};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

struct Handoff {
    // Once accepted, only the corresponding terminal operation can end the hold.
    deadline: Option<Instant>,
}

impl Handoff {
    fn pending() -> Self {
        Self {
            deadline: Some(Instant::now() + HANDSHAKE_TIMEOUT),
        }
    }

    fn accept(&mut self, now: Instant) -> bool {
        if self.expired(now) {
            return false;
        }
        self.deadline.take().is_some()
    }

    fn expired(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }
}

struct Active {
    route: u64,
    barge: Option<nihonco_audio::barge_in::BargeInDetector>,
    barge_pcm: Vec<f32>,
    wake_prefixes: Option<Vec<String>>,
    endpoint: Endpoint,
    clock: Arc<AtomicU64>,
    permit: Arc<AtomicBool>,
    wake_reply: Option<Handoff>,
    turn: Option<(u64, Handoff)>,
    next_utterance_id: u64,
    rebase_pending: bool,
    opened: bool,
}

impl Active {
    fn paused_phase(&self, playback: Option<u64>) -> Option<&'static str> {
        if playback.is_some() {
            Some("playing")
        } else if self.endpoint.suppressed(self.clock.load(Ordering::Acquire)) {
            Some("cooldown")
        } else if self.wake_reply.is_some() {
            Some("preparing")
        } else if self.turn.is_some() {
            Some("thinking")
        } else {
            None
        }
    }

    fn require_rebase(&mut self) {
        self.rebase_pending = true;
        self.opened = false;
        self.endpoint.reset_audio();
    }

    fn change_route(&mut self, route: u64) -> bool {
        if self.route == route {
            return false;
        }
        self.route = route;
        self.wake_prefixes = None;
        self.require_rebase();
        true
    }

    fn reserve_turn(&mut self, playback: Option<u64>) -> Option<u64> {
        self.recognition_permit(playback)?;
        self.next_utterance_id += 1;
        let id = self.next_utterance_id;
        self.turn = Some((id, Handoff::pending()));
        self.require_rebase();
        Some(id)
    }

    fn recognition_permit(&self, playback: Option<u64>) -> Option<Arc<AtomicBool>> {
        (self.opened
            && self.paused_phase(playback).is_none()
            && self.permit.load(Ordering::Acquire))
        .then(|| self.permit.clone())
    }

    fn resume_capture(
        &mut self,
        frames: &mut CaptureFrames,
        playback: Option<u64>,
        flush: impl FnOnce() -> CoreResult<u64>,
    ) -> CoreResult<bool> {
        if !self.rebase_pending || self.paused_phase(playback).is_some() {
            return Ok(false);
        }
        frames.discard_through(flush()?);
        self.rebase_pending = false;
        Ok(true)
    }

    fn collect(
        &mut self,
        frames: &mut CaptureFrames,
        playback: Option<u64>,
        chunk: ContinuousChunk,
        mut classify: impl FnMut(&[f32; FRAME]) -> bool,
        mut fast_enabled: impl FnMut() -> CoreResult<bool>,
    ) -> CoreResult<Collected> {
        if self.paused_phase(playback).is_some() || self.rebase_pending {
            frames.pending.clear();
            return Ok(Collected::Frames(None));
        }
        let next = frames
            .next
            .expect("capture cursor advanced before collecting");
        frames.pending.extend(chunk.samples);
        let start = next - frames.pending.len() as u64;
        let mut end = start;
        let mut candidate = None;
        for frame in frames.pending.as_chunks::<FRAME>().0 {
            let frame_start = end;
            end += FRAME as u64;
            if frame_start < frames.discard_before.unwrap_or(0) {
                continue;
            }
            if !self.opened {
                self.endpoint.resume_listening(frame_start);
                self.opened = true;
            }
            let latest = self.clock.load(Ordering::Acquire);
            match self.endpoint.process(SpeechFrame {
                samples: frame,
                frame_end_sample: end,
                latest_captured_sample: latest,
                is_speech: classify(frame),
            }) {
                Some(EndpointEvent::IdleTimeout) => return Ok(Collected::IdleTimeout),
                Some(EndpointEvent::Utterance { pcm_16k, speech_ms }) => {
                    candidate = Some(Candidate {
                        pcm: pcm_16k,
                        speech_ms,
                        fast: false,
                    });
                    break;
                }
                None if self.endpoint.fast_probe_due(end, latest) && fast_enabled()? => {
                    if let Some((pcm, speech_ms)) = self
                        .endpoint
                        .fast_probe_candidate(end, self.clock.load(Ordering::Acquire))
                    {
                        candidate = Some(Candidate {
                            pcm,
                            speech_ms,
                            fast: true,
                        });
                        break;
                    }
                }
                None => {}
            }
        }
        frames.pending.drain(..(end - start) as usize);
        Ok(Collected::Frames(candidate))
    }

    fn monitor_barge_in(
        &mut self,
        frames: &mut CaptureFrames,
        chunk: ContinuousChunk,
        mut classify: impl FnMut(&[f32; FRAME]) -> bool,
    ) -> bool {
        let Some(detector) = self.barge.as_mut() else {
            frames.pending.clear();
            return false;
        };
        let mut interrupted = false;
        frames.pending.extend(chunk.samples);
        let vad_frames = frames.pending.as_chunks::<FRAME>().0;
        for frame in vad_frames {
            let speech = classify(frame);
            self.barge_pcm.extend_from_slice(frame);
            let windows = self.barge_pcm.as_chunks::<320>().0;
            for window in windows {
                interrupted |=
                    detector.process_mic_frame(nihonco_audio::barge_in::rms_dbfs(window), speech);
            }
            let consumed = windows.len() * 320;
            self.barge_pcm.drain(..consumed);
        }
        let consumed = vad_frames.len() * FRAME;
        frames.pending.drain(..consumed);
        interrupted
    }

    fn handshake_expired(&self, now: Instant) -> bool {
        self.wake_reply
            .as_ref()
            .is_some_and(|reply| reply.expired(now))
            || self
                .turn
                .as_ref()
                .is_some_and(|(_, turn)| turn.expired(now))
    }
}

struct CaptureFrames {
    pending: Vec<f32>,
    next: Option<u64>,
    discard_before: Option<u64>,
}

impl CaptureFrames {
    fn new(wake_watermark: Option<u64>) -> Self {
        Self {
            pending: Vec::new(),
            next: None,
            discard_before: wake_watermark,
        }
    }

    fn advance(&mut self, chunk: &ContinuousChunk) -> bool {
        let gap = self
            .next
            .is_some_and(|next| chunk.frame_start_sample != next);
        self.next = Some(chunk.frame_start_sample + chunk.samples.len() as u64);
        self.discard_before
            .get_or_insert(chunk.frame_start_sample + 240 * 16);
        gap
    }

    fn discard_through(&mut self, sample: u64) {
        let discard_before = self.discard_before.get_or_insert(sample);
        *discard_before = (*discard_before).max(sample);
        self.pending.clear();
    }
}

enum Collected {
    IdleTimeout,
    Frames(Option<Candidate>),
}

struct Candidate {
    pcm: Vec<f32>,
    speech_ms: u32,
    fast: bool,
}

impl Candidate {
    fn admit(
        &self,
        active: &Active,
        playback: Option<u64>,
        cloud: bool,
    ) -> Option<Arc<AtomicBool>> {
        if cloud && !usable_cloud_speech(&self.pcm, self.speech_ms) {
            return None;
        }
        active.recognition_permit(playback)
    }

    fn submit<T>(
        &self,
        permit: Arc<AtomicBool>,
        transcribe: impl FnOnce(AsrInputEvidence) -> CoreResult<T>,
    ) -> CoreResult<T> {
        with_capture_permit(permit, || {
            transcribe(AsrInputEvidence::Endpointed {
                speech_ms: self.speech_ms,
            })
        })
    }
}

pub(crate) struct Conversation {
    generation: u64,
    seq: u64,
    last_phase: Option<&'static str>,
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
            seq: 0,
            last_phase: None,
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

    fn event(&mut self, mut payload: serde_json::Value) -> serde_json::Value {
        self.seq += 1;
        payload["sessionGen"] = self.generation.into();
        payload["seq"] = self.seq.into();
        payload
    }

    fn phase(&mut self, app: &AppHandle, phase: &'static str, reason: &str) {
        if self.last_phase == Some(phase) && reason.is_empty() {
            return;
        }
        self.last_phase = Some(phase);
        let payload = self.event(serde_json::json!({
            "active": self.active.is_some(), "phase": phase, "reason": reason
        }));
        let _ = app.emit_to("pet", "continuous-conversation-state", payload);
    }

    fn publish_utterance(
        &mut self,
        text: &str,
        duration_ms: usize,
        asr_elapsed_ms: u32,
        emit: impl FnOnce(serde_json::Value) -> bool,
    ) -> bool {
        if text.trim().is_empty() {
            return false;
        }
        let Some(id) = self
            .active
            .as_mut()
            .and_then(|active| active.reserve_turn(self.playback))
        else {
            return false;
        };
        let payload = self.event(serde_json::json!({
            "utteranceId": id, "text": text, "durationMs": duration_ms, "asrElapsedMs": asr_elapsed_ms
        }));
        if emit(payload) {
            true
        } else {
            self.active.as_mut().unwrap().turn = None;
            false
        }
    }

    fn active_in_generation(&mut self, generation: u64) -> Option<&mut Active> {
        if self.generation == generation && !self.hard_muted {
            self.active
                .as_mut()
                .filter(|active| active.permit.load(Ordering::Acquire))
        } else {
            None
        }
    }

    fn ack_utterance(&mut self, generation: u64, id: u64, accepted: bool, now: Instant) -> bool {
        if !accepted {
            if let Some(active) = self.active_in_generation(generation) {
                // A duplicate rejection must not release an already accepted turn.
                if active.turn.as_ref().is_some_and(|(current, handoff)| {
                    *current == id && handoff.deadline.is_some() && !handoff.expired(now)
                }) {
                    active.turn = None;
                }
            }
            return false;
        }
        self.active_in_generation(generation)
            .and_then(|active| active.turn.as_mut())
            .is_some_and(|(current, handoff)| *current == id && handoff.accept(now))
    }

    fn release_turn(&mut self, generation: u64, id: u64, now: Instant) {
        if let Some(active) = self.active_in_generation(generation) {
            if active
                .turn
                .as_ref()
                .is_some_and(|(current, handoff)| *current == id && !handoff.expired(now))
            {
                active.turn = None;
            }
        }
    }

    fn accept_wake(&mut self, generation: u64, now: Instant) -> bool {
        self.active_in_generation(generation)
            .and_then(|active| active.wake_reply.as_mut())
            .is_some_and(|handoff| handoff.accept(now))
    }

    fn finish_wake(&mut self, generation: u64, now: Instant) {
        if let Some(active) = self.active_in_generation(generation) {
            if active
                .wake_reply
                .as_ref()
                .is_some_and(|handoff| !handoff.expired(now))
            {
                active.wake_reply = None;
            }
        }
    }

    fn apply_playback_state(&mut self, id: u64, playing: bool) -> bool {
        if playing {
            if self.latest_playback_id.is_some_and(|last| id <= last) {
                return false;
            }
            self.latest_playback_id = Some(id);
            self.playback = Some(id);
        } else if self.playback == Some(id) {
            self.playback = None;
        } else {
            return false;
        }
        self.playback_revision += 1;
        if let Some(active) = &mut self.active {
            active.barge_pcm.clear();
            if let Some(d) = &mut active.barge {
                if playing {
                    d.on_playback_started(id);
                } else {
                    d.on_playback_ended(id);
                }
            }
            if playing {
                // A playback transition invalidates the in-flight submit token without
                // affecting the turn's separately scoped ownership.
                if active.permit.swap(false, Ordering::AcqRel) {
                    active.permit = Arc::new(true.into());
                }
                active.endpoint.on_tts_playback_started(id);
                active.require_rebase();
            } else {
                active
                    .endpoint
                    .on_tts_playback_ended(id, active.clock.load(Ordering::Acquire));
            }
        }
        true
    }

    fn retire_pet(&mut self) -> Option<u64> {
        // The pet is the sole playback reporter. A destroyed WebView may not be
        // able to send `playing = false`; do not leave an orphaned blocker.
        if let Some(id) = self.playback {
            self.apply_playback_state(id, false);
        }
        let active = self.active.as_ref()?;
        active.permit.store(false, Ordering::Release);
        Some(self.generation)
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
        if app.get_webview_window("pet").is_none() {
            return Err(CoreError::Audio("桌宠窗口已关闭".into()));
        }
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
            endpoint,
            clock,
            permit: Arc::new(true.into()),
            wake_reply: wake.as_ref().map(|_| Handoff::pending()),
            turn: None,
            next_utterance_id: 0,
            rebase_pending: wake.is_some() || state.playback.is_some(),
            opened: false,
        });
        state.generation += 1;
        state.seq = 0;
        state.last_phase = None;
        let generation = state.generation;
        let phase = if state.playback.is_some() {
            "playing"
        } else {
            "preparing"
        };
        state.phase(app, phase, "");
        if let Some(w) = &wake {
            let payload = state.event(serde_json::json!({
                "language": w.hit.lang, "label": w.hit.label, "hasContinuation": false,
                "chimeEnabled": cfg.wake_word.chime_enabled
            }));
            if app.emit_to("pet", "wake-word-triggered", &payload).is_err() {
                state.invalidate();
                let _ = self.mic.stop_continuous();
                state.phase(app, "idle", "桌宠未收到唤醒事件");
                return Err(CoreError::Audio("桌宠未收到唤醒事件".into()));
            }
            let _ = app.emit_to("settings", "wake-word-triggered", &payload);
        }
        let initial_discard_before = wake.as_ref().map(|w| w.discard_before);
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<AppState>();
            let result = state.consume(&app, generation, input, options, initial_discard_before);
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
        generation: Option<u64>,
    ) -> CoreResult<MicStatusDto> {
        let mut state = self.conversation_lock()?;
        if generation
            .is_some_and(|generation| generation != state.generation || state.active.is_none())
        {
            return Ok(mic_status_dto(self.mic.status()?, false, state.mute_seq));
        }
        state.invalidate();
        let status = self.mic.stop_continuous()?;
        state.phase(app, "idle", reason);
        Ok(mic_status_dto(status, false, state.mute_seq))
    }

    pub(crate) fn stop_conversation_for_destroyed_pet(&self, app: &AppHandle) {
        let generation = self
            .conversation_lock()
            .ok()
            .and_then(|mut state| state.retire_pet());
        if let Some(generation) = generation {
            let app = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let _ = app.state::<AppState>().stop_conversation(
                    &app,
                    "windowClosed",
                    Some(generation),
                );
            });
        }
    }

    pub(crate) fn ack_continuous_utterance(
        &self,
        generation: u64,
        id: u64,
        accepted: bool,
    ) -> CoreResult<bool> {
        Ok(self
            .conversation_lock()?
            .ack_utterance(generation, id, accepted, Instant::now()))
    }

    pub(crate) fn release_continuous_turn(&self, generation: u64, id: u64) -> CoreResult<()> {
        self.conversation_lock()?
            .release_turn(generation, id, Instant::now());
        Ok(())
    }

    pub(crate) fn accept_wake_reply(&self, generation: u64) -> CoreResult<bool> {
        Ok(self
            .conversation_lock()?
            .accept_wake(generation, Instant::now()))
    }

    pub(crate) fn finish_wake_reply(&self, generation: u64) -> CoreResult<()> {
        self.conversation_lock()?
            .finish_wake(generation, Instant::now());
        Ok(())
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
        if playing
            && self
                .app
                .as_ref()
                .is_some_and(|app| app.get_webview_window("pet").is_none())
        {
            return Ok(());
        }
        if !state.apply_playback_state(id, playing) {
            return Ok(());
        }
        if let Some(app) = self.app.as_ref().filter(|_| state.active.is_some()) {
            state.phase(app, if playing { "playing" } else { "cooldown" }, "");
        }
        if playing {
            self.mic.set_standby_enabled(false)?;
        }
        Ok(())
    }

    fn consume(
        &self,
        app: &AppHandle,
        generation: u64,
        input: ContinuousInput,
        options: AsrOptions,
        initial_discard_before: Option<u64>,
    ) -> CoreResult<String> {
        let models = self.user_data.join("models");
        let mut vad = StreamingSileroVad::new(
            &models.join(assets::SHERPA_RUNTIME_DIR),
            &models.join("silero_vad.onnx"),
        );
        let mut frames = CaptureFrames::new(initial_discard_before);
        let mut revision = 0;
        loop {
            // Periodically check the pending delivery watchdog even if the mic produces no frames.
            let chunk = match input.rx.recv_timeout(Duration::from_millis(250)) {
                Ok(chunk) => Some(chunk),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let mut state = self.conversation_lock()?;
            let Some(active) = state.active_in_generation(generation) else {
                break;
            };
            if active.handshake_expired(Instant::now()) {
                return Ok("桌宠未确认连续对话事件".into());
            }
            let Some(chunk) = chunk else { continue };
            let previous_capture_end = frames.next;
            let gap = frames.advance(&chunk);
            let playback_changed = state.playback_revision != revision;
            revision = state.playback_revision;
            let playback = state.playback;
            let active = state.active.as_mut().unwrap();
            let route = self.core.asr_route_version()?;
            let switched = active.change_route(route);
            if gap || switched || playback_changed {
                if gap {
                    let buffered = frames.pending.len() + active.barge_pcm.len();
                    let skipped = previous_capture_end
                        .and_then(|end| chunk.frame_start_sample.checked_sub(end))
                        .map(|missing| (missing.saturating_add(buffered as u64)).div_ceil(320) as usize);
                    if let (Some(id), Some(d)) = (playback, &mut active.barge) {
                        d.on_capture_gap(id, skipped);
                    }
                }
                frames.pending.clear();
                active.barge_pcm.clear();
                active.endpoint.reset_audio();
                vad.reset();
            }
            if let Some(phase) = active.paused_phase(playback) {
                if let Some(playback_id) = playback {
                    if active.monitor_barge_in(&mut frames, chunk, |frame| vad.is_speech(frame)) {
                        let payload = state.event(serde_json::json!({"playbackId": playback_id}));
                        let _ = app.emit_to("pet", "tts-barge-in-requested", payload);
                    }
                } else {
                    frames.pending.clear();
                }
                state.phase(app, phase, "");
                continue;
            }
            // Flush device/worker samples and fence queued and cross-boundary frames.
            if active.resume_capture(&mut frames, playback, || self.mic.flush_continuous())? {
                vad.reset();
            }
            let candidate = match active.collect(
                &mut frames,
                playback,
                chunk,
                |frame| vad.is_speech(frame),
                || {
                    Ok(self.core.fast_voice_commands_enabled()?
                        && self.core.local_asr_route_version()? == Some(route))
                },
            )? {
                Collected::Frames(candidate) => candidate,
                Collected::IdleTimeout => return Ok("idleTimeout".into()),
            };
            let phase = if active.endpoint.speaking() {
                "speaking"
            } else {
                "listening"
            };
            let Some(candidate) = candidate else {
                if active.opened {
                    state.phase(app, phase, "");
                }
                continue;
            };
            let cloud = !candidate.fast
                && self.core.get_config()?.asr.provider_mode
                    == nihonco_core::dto::AsrProviderMode::CloudAi;
            let Some(permit) = candidate.admit(active, playback, cloud) else {
                state.phase(app, phase, "");
                continue;
            };
            state.phase(app, "recognizing", "");
            drop(state);
            let result = candidate.submit(permit, |evidence| {
                if candidate.fast {
                    self.core
                        .transcribe_pcm_on_route(&candidate.pcm, &options, evidence, Some(route))
                        .map(|result| (result, Default::default()))
                } else {
                    self.core.transcribe_chat_pcm_on_route(
                        &candidate.pcm,
                        &options,
                        evidence,
                        Some(route),
                    )
                }
            });
            let mut state = self.conversation_lock()?;
            if state.active_in_generation(generation).is_none() {
                break;
            }
            if self.core.asr_route_version()? != route || state.playback_revision != revision {
                continue;
            }
            let (result, commas) = match result {
                Ok(result) => result,
                Err(_) if candidate.fast => {
                    state.phase(app, "listening", "");
                    continue;
                }
                Err(error) => return Err(error),
            };
            let active = state.active.as_mut().unwrap();
            let remainder;
            let mut text = result.text.as_str();
            if let Some(prefixes) = &active.wake_prefixes {
                use nihonco_core::wake::{strip_wake_prefix_with_tokens, WakePrefixOutcome};
                let tokens = self.core.tokenize(&result.text).unwrap_or_default();
                match strip_wake_prefix_with_tokens(&result.text, prefixes, &tokens) {
                    WakePrefixOutcome::WakeOnly => {
                        if !candidate.fast {
                            active.wake_prefixes = None;
                        }
                        state.phase(app, "listening", "");
                        continue;
                    }
                    WakePrefixOutcome::Remainder(clean) => {
                        remainder = clean;
                        text = &remainder;
                    }
                    WakePrefixOutcome::NoPrefix => {}
                }
                if !candidate.fast {
                    active.wake_prefixes = None;
                }
            }
            let config = self.core.get_config()?.voice_commands;
            if let Some(binding) = match_voice_command(&config, text, candidate.fast) {
                if candidate.fast {
                    active.wake_prefixes = None;
                    active.endpoint.commit_fast_match();
                }
                let payload = state.event(serde_json::json!({
                    "text": text, "binding": binding, "durationMs": candidate.pcm.len() / 16,
                    "asrElapsedMs": result.elapsed_ms, "fastPath": candidate.fast
                }));
                let _ = app.emit_to("pet", "continuous-command-matched", payload);
            } else if candidate.fast {
                // Preserve the endpoint and unprocessed frames on a fast probe miss.
                state.phase(app, "listening", "");
                continue;
            } else if !text.trim().is_empty() {
                let rendered = commas.render(&result.text, text);
                let text = rendered.as_deref().unwrap_or(text);
                if state.publish_utterance(
                    text,
                    candidate.pcm.len() / 16,
                    result.elapsed_ms,
                    |payload| {
                        app.get_webview_window("pet").is_some()
                            && app
                                .emit_to("pet", "continuous-utterance-ready", payload)
                                .is_ok()
                    },
                ) {
                    state.phase(app, "thinking", "");
                }
                continue;
            }
            state.phase(app, "listening", "");
            if !candidate.fast {
                frames.discard_through(input.latest_captured_sample.load(Ordering::Acquire));
            }
            vad.reset();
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

#[cfg(test)]
mod tests;

pub(crate) fn toggle_mute(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = app.state::<AppState>().change_mute(&app, None) {
            tracing::warn!(%error,"切换闭麦失败");
        }
    });
}

use super::AppState;
use nihonco_audio::{
    asr_reazon::{ReazonSpeechEngine, StreamingSileroVad},
    kws::{
        replay_slice_bounds, verified_kana, DualKwsSpotter, KeywordSpotterEngine, WakeDetection,
    },
};
use nihonco_core::{
    assets,
    dto::{AppConfig, AsrOptions, AssetKind, MicKeepAliveMode, ReazonModelVariant, WakeStatusDto},
    traits::AsrEngine,
    wake::{kana_to_ja_phonemes, WakeKeywordEntry},
    CoreError, CoreResult,
};
use std::{
    collections::HashSet,
    sync::{atomic::Ordering, mpsc::RecvTimeoutError, MutexGuard},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Default)]
pub(super) struct WakeState {
    pub revision: u64,
    pub holds: HashSet<String>,
    status: WakeStatusDto,
}
pub(super) struct WakeStart {
    pub revision: u64,
    pub hit: WakeDetection,
    pub replay_start: u64,
    pub replay: nihonco_audio::mic::ContinuousChunk,
    pub backup_start: u64,
    pub backup: Vec<f32>,
    pub prefixes: Vec<String>,
    pub continuation: bool,
}

fn entries(cfg: &AppConfig) -> (Vec<WakeKeywordEntry>, Vec<WakeKeywordEntry>) {
    let w = &cfg.wake_word;
    let mut ja = w
        .ja_keywords
        .iter()
        .filter(|e| w.ja_enabled && e.enabled)
        .cloned()
        .collect::<Vec<_>>();
    if w.ja_enabled && w.follow_persona_reading {
        let reading = &cfg.persona.reading_kana;
        if let Ok(tokens) = kana_to_ja_phonemes(reading) {
            if !ja
                .iter()
                .any(|e| kana_to_ja_phonemes(&e.reading).ok().as_ref() == Some(&tokens))
            {
                ja.push(WakeKeywordEntry {
                    id: "persona".into(),
                    label: cfg.persona.name.clone(),
                    reading: reading.clone(),
                    ..Default::default()
                });
            }
        }
    }
    (
        ja,
        w.zh_keywords
            .iter()
            .filter(|e| w.zh_enabled && e.enabled)
            .cloned()
            .collect(),
    )
}

impl AppState {
    pub(super) fn wake_lock(&self) -> CoreResult<MutexGuard<'_, WakeState>> {
        self.wake
            .lock()
            .map_err(|e| CoreError::Audio(e.to_string()))
    }
    fn wake_snapshot(&self, cfg: &AppConfig) -> CoreResult<WakeStatusDto> {
        let root = self.user_data.join("models");
        let runtime = assets::asr_archive_is_installed(
            AssetKind::SherpaOnnxRuntime,
            &root.join(assets::SHERPA_RUNTIME_DIR),
        );
        let ja_ready = runtime && assets::kws_ja_installed(&root.join(assets::KWS_JA));
        let zh_ready = runtime
            && assets::asr_archive_is_installed(
                AssetKind::KwsModel,
                &root.join(assets::KWS_ZH_DIR),
            );
        let (ja, zh) = entries(cfg);
        let session = self.conversation_lock()?;
        let wake = self.wake_lock()?;
        let mic = self.mic.status()?;
        let reason = if mic.hard_muted {
            Some("hardMuted")
        } else if !cfg.wake_word.enabled {
            Some("disabled")
        } else if !wake.holds.is_empty()
            || mic.recording
            || mic.continuous_active
            || session.playback.is_some()
        {
            Some("exclusiveMode")
        } else if mic.is_bluetooth && cfg.mic.auto_downgrade_bluetooth {
            Some("bluetoothDowngraded")
        } else if mic.effective_mode != MicKeepAliveMode::AlwaysOn {
            Some("micModeNotAlwaysOn")
        } else if !(ja_ready && !ja.is_empty() || zh_ready && !zh.is_empty()) {
            Some("modelMissing")
        } else if !mic.stream_open {
            Some("micUnavailable")
        } else {
            None
        };
        Ok(WakeStatusDto {
            enabled: cfg.wake_word.enabled,
            standby_active: reason.is_none() && mic.standby_active,
            ja_ready,
            zh_ready,
            pause_reason: reason.map(String::from),
            active_ja_count: ja.len() as u32,
            active_zh_count: zh.len() as u32,
            barge_in_enabled: cfg.wake_word.barge_in_enabled,
        })
    }
    pub(crate) fn wake_status(&self) -> CoreResult<WakeStatusDto> {
        self.wake_snapshot(&self.core.get_config()?)
    }
    fn publish_wake(&self, revision: u64, status: WakeStatusDto) -> CoreResult<()> {
        let mut w = self.wake_lock()?;
        if w.revision == revision && w.status != status {
            w.status = status.clone();
            if let Some(app) = &self.app {
                for target in ["pet", "settings"] {
                    let _ = app.emit_to(target, "wake-status-changed", &status);
                }
            }
        }
        Ok(())
    }
    pub(super) fn suspend_wake_resources(&self) -> CoreResult<WakeResourceHold<'_>> {
        self.invalidate_wake(Some(("resources".into(), true)))?;
        Ok(WakeResourceHold {
            state: self,
            _resources: self
                .wake_resources
                .write()
                .map_err(|e| CoreError::Audio(e.to_string()))?,
        })
    }
    pub(crate) fn reconcile_wake_standby(&self) -> CoreResult<()> {
        self.invalidate_wake(None)?;
        let revision = self.wake_lock()?.revision;
        self.publish_wake(revision, self.wake_status()?)
    }
    fn invalidate_wake(&self, hold: Option<(String, bool)>) -> CoreResult<()> {
        let mut w = self.wake_lock()?;
        if let Some((holder, active)) = hold {
            let changed = if active {
                w.holds.insert(holder)
            } else {
                w.holds.remove(&holder)
            };
            if !changed {
                return Ok(());
            }
        }
        w.revision += 1;
        self.wake_changed.notify_all();
        self.mic.set_standby_enabled(false)?;
        Ok(())
    }
    pub(crate) fn set_wake_hold(&self, holder: String, active: bool) -> CoreResult<WakeStatusDto> {
        if !matches!(holder.as_str(), "study" | "screenPeek") {
            return Err(CoreError::InvalidInput("未知的唤醒占用方".into()));
        }
        self.invalidate_wake(Some((holder, active)))?;
        let status = self.wake_status()?;
        let rev = self.wake_lock()?.revision;
        self.publish_wake(rev, status.clone())?;
        Ok(status)
    }
    fn run_standby(
        &self,
        app: &AppHandle,
        revision: u64,
        cfg: AppConfig,
        mut status: WakeStatusDto,
    ) -> CoreResult<()> {
        let root = self.user_data.join("models");
        let runtime = root.join(assets::SHERPA_RUNTIME_DIR);
        let (ja, zh) = entries(&cfg);
        let prefixes = ja
            .iter()
            .chain(&zh)
            .flat_map(|e| [e.label.clone(), e.reading.clone()])
            .collect::<Vec<_>>();
        let mut spotter = DualKwsSpotter::default();
        if status.ja_ready && !ja.is_empty() {
            spotter.ja = Some(KeywordSpotterEngine::new(
                &runtime,
                &root.join(assets::KWS_JA),
                "ja",
                ja,
            )?);
        }
        if status.zh_ready && !zh.is_empty() {
            spotter.zh = Some(KeywordSpotterEngine::new(
                &runtime,
                &root.join(assets::KWS_ZH_DIR),
                "zh",
                zh,
            )?);
        }
        let input = {
            let session = self.conversation_lock()?;
            let w = self.wake_lock()?;
            if session.playback.is_some() || w.revision != revision {
                return Ok(());
            }
            self.mic.set_standby_enabled(true)?.1.unwrap()
        };
        status.standby_active = true;
        self.publish_wake(revision, status)?;
        let mut verifier = None;
        let mut continuation_vad = StreamingSileroVad::new(&runtime, &root.join("silero_vad.onnx"));
        loop {
            let chunk = match input.rx.recv_timeout(Duration::from_millis(300)) {
                Ok(x) => x,
                Err(RecvTimeoutError::Timeout) => {
                    if self.wake_lock()?.revision == revision {
                        continue;
                    }
                    break;
                }
                Err(_) => break,
            };
            if self.wake_lock()?.revision != revision {
                break;
            }
            let Some(hit) = spotter.accept_chunk(chunk.frame_start_sample, &chunk.samples) else {
                continue;
            };
            // Wait for sufficient post-word audio to distinguish a pure wake from joined speech.
            let target = hit.wake_end_sample + 7200;
            while input.latest_captured_sample.load(Ordering::Acquire) < target {
                if input.rx.recv_timeout(Duration::from_millis(400)).is_err() {
                    return Ok(());
                }
            }
            let latest = input.latest_captured_sample.load(Ordering::Acquire);
            let (trial, full) = replay_slice_bounds(
                hit.wake_start_sample,
                hit.wake_end_sample,
                latest,
                latest.saturating_sub(32000),
            );
            let captured = self.mic.read_history_range(full.min(trial), latest)?;
            let full = latest - captured.len() as u64;
            if captured.is_empty() || hit.wake_start_sample < full {
                break;
            }
            let trial = trial.max(full);
            let tail = &captured[(hit.wake_end_sample.clamp(full, latest) - full) as usize..];
            continuation_vad.reset();
            let mut run = 0;
            let mut quiet = false;
            let mut continuation = false;
            for frame in tail.as_chunks::<512>().0 {
                if continuation_vad.is_speech(frame) {
                    run += 512;
                    if run >= 5760 || quiet {
                        continuation = true;
                        break;
                    }
                } else {
                    run = 0;
                    quiet = true;
                }
            }
            if cfg.wake_word.ja_reazon_verify && hit.lang == "ja" {
                let variant = [
                    cfg.asr.reazon_variant,
                    ReazonModelVariant::Int8,
                    ReazonModelVariant::Fp32,
                ]
                .into_iter()
                .find(|v| {
                    assets::reazon_model_files(&assets::reazon_model_dir(&root, *v), *v).is_ok()
                });
                if let Some(v) = variant {
                    let slice = self.mic.read_history_range(
                        hit.wake_start_sample.saturating_sub(2560),
                        hit.wake_end_sample + 2560,
                    )?;
                    if slice.is_empty() {
                        break;
                    }
                    if verifier.is_none() {
                        verifier = Some(ReazonSpeechEngine::new(
                            &assets::reazon_model_dir(&root, v),
                            &runtime,
                            v,
                            None,
                        )?);
                    }
                    let raw = verifier
                        .as_ref()
                        .unwrap()
                        .transcribe(&slice, &AsrOptions::default())?
                        .text;
                    let kana = nihonco_core::jp::reading_assist::tokens_to_study_kana(
                        &self.core.tokenize(&raw)?,
                    );
                    if !(verified_kana(&raw, &hit.reading) || verified_kana(&kana, &hit.reading)) {
                        continue;
                    }
                }
            }
            let split = (trial - full) as usize;
            let replay = nihonco_audio::mic::ContinuousChunk {
                frame_start_sample: trial,
                samples: captured[split..].to_vec(),
            };
            let backup = if continuation { captured } else { Vec::new() };
            self.start_conversation_from_wake(
                app,
                WakeStart {
                    revision,
                    hit,
                    replay_start: latest,
                    replay,
                    backup_start: full,
                    backup,
                    prefixes,
                    continuation,
                },
            )?;
            break;
        }
        Ok(())
    }
}
pub(super) struct WakeResourceHold<'a> {
    state: &'a AppState,
    _resources: std::sync::RwLockWriteGuard<'a, ()>,
}
impl Drop for WakeResourceHold<'_> {
    fn drop(&mut self) {
        let _ = self
            .state
            .invalidate_wake(Some(("resources".into(), false)));
    }
}
pub(crate) fn start(app: AppHandle) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("wake-standby".into())
        .spawn(move || loop {
            let state = app.state::<AppState>();
            let cycle = || -> CoreResult<()> {
                let rev = state.wake_lock()?.revision;
                let cfg = state.core.get_config()?;
                let status = state.wake_snapshot(&cfg)?;
                state.publish_wake(rev, status.clone())?;
                if status.pause_reason.is_none() {
                    let _resources = state
                        .wake_resources
                        .read()
                        .map_err(|e| CoreError::Audio(e.to_string()))?;
                    let result = state.run_standby(&app, rev, cfg, status.clone());
                    state.mic.set_standby_enabled(false)?;
                    let pause = if result.is_err() {
                        Some("engineUnavailable".into())
                    } else {
                        Some("exclusiveMode".into())
                    };
                    state.publish_wake(
                        rev,
                        WakeStatusDto {
                            standby_active: false,
                            pause_reason: pause,
                            ..status
                        },
                    )?;
                    result?;
                } else if !cfg.wake_word.enabled {
                    let guard = state.wake_lock()?;
                    drop(
                        state
                            .wake_changed
                            .wait_while(guard, |w| w.revision == rev)
                            .map_err(|e| CoreError::Audio(e.to_string()))?,
                    );
                }
                Ok(())
            };
            if let Err(err) = cycle() {
                tracing::warn!(%err,"唤醒待机暂停");
                std::thread::sleep(Duration::from_secs(2));
            }
            std::thread::sleep(Duration::from_millis(350));
        })?;
    Ok(())
}

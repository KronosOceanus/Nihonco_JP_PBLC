use super::AppState;
use nihonco_audio::{
    asr_reazon::ReazonSpeechEngine,
    kws::{
        hit_is_fresh, verified_kana, verifier_slice_bounds, DualKwsSpotter, KeywordSpotterEngine,
        WakeDetection,
    },
};
use nihonco_core::{
    assets,
    dto::{AppConfig, AsrOptions, AssetKind, MicKeepAliveMode, ReazonModelVariant, WakeStatusDto},
    traits::AsrEngine,
    wake::{kana_to_ja_phonemes, normalized_kana, WakeKeywordEntry},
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
    pub route: u64,
    pub revision: u64,
    pub hit: WakeDetection,
    pub replay_start: u64,
    pub discard_before: u64,
    pub prefixes: Vec<String>,
}

fn character_wake_config(cfg: &AppConfig) -> AppConfig {
    let mut next = cfg.clone();
    if let Some(character) = cfg
        .characters
        .iter()
        .find(|item| item.id == cfg.active_character_id)
    {
        if !character.wake.wake_words.is_empty() {
            next.wake_word.ja_keywords = character
                .wake
                .wake_words
                .iter()
                .enumerate()
                .map(|(index, word)| WakeKeywordEntry {
                    id: format!("character-{}-{index}", character.id),
                    label: word.clone(),
                    reading: word.clone(),
                    ..WakeKeywordEntry::default()
                })
                .collect();
        }
    }
    next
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
        let cfg = character_wake_config(cfg);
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
        let (ja, zh) = entries(&cfg);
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
        let cfg = character_wake_config(&cfg);
        let root = self.user_data.join("models");
        let runtime = root.join(assets::SHERPA_RUNTIME_DIR);
        let (ja, zh) = entries(&cfg);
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
        let verifier = if cfg.wake_word.ja_reazon_verify && spotter.ja.is_some() {
            let variant = [
                cfg.asr.reazon_variant,
                ReazonModelVariant::Int8,
                ReazonModelVariant::Fp32,
            ]
            .into_iter()
            .find(|v| assets::reazon_model_files(&assets::reazon_model_dir(&root, *v), *v).is_ok());
            variant
                .map(|v| {
                    ReazonSpeechEngine::new(&assets::reazon_model_dir(&root, v), &runtime, v, None)
                })
                .transpose()?
        } else {
            None
        };
        let route = self.core.asr_route_version()?;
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
            let verifier_engine = verifier
                .as_ref()
                .filter(|_| hit.lang == "ja" && needs_ja_reazon_verify(&hit.reading));
            if let Some(engine) = verifier_engine {
                let target = hit.detected_at_sample.saturating_add(2560);
                while input.latest_captured_sample.load(Ordering::Acquire) < target {
                    if input.rx.recv_timeout(Duration::from_millis(400)).is_err() {
                        break;
                    }
                }
                let latest = input.latest_captured_sample.load(Ordering::Acquire);
                let history_floor = latest.saturating_sub(nihonco_audio::mic::HISTORY_LEN as u64);
                let (req_start, req_end) = verifier_slice_bounds(&hit, history_floor, latest);
                let slice = self.mic.read_history_range(req_start, req_end)?;
                let actual_start = req_end.saturating_sub(slice.len() as u64);
                if slice.is_empty() || !hit_is_fresh(hit.detected_at_sample, actual_start, latest) {
                    tracing::info!(
                        entry_id = %hit.entry_id,
                        lang = hit.lang,
                        detected_at = hit.detected_at_sample,
                        latest,
                        reliable = hit.timestamps_reliable,
                        "唤醒命中过旧，继续待机"
                    );
                    continue;
                }
                let raw = engine.transcribe(&slice, &AsrOptions::default())?.text;
                let kana = nihonco_core::jp::reading_assist::tokens_to_study_kana(
                    &self.core.tokenize(&raw)?,
                );
                if !(verified_kana(&raw, &hit.reading) || verified_kana(&kana, &hit.reading)) {
                    tracing::info!(
                        entry_id = %hit.entry_id,
                        lang = hit.lang,
                        detected_at = hit.detected_at_sample,
                        reliable = hit.timestamps_reliable,
                        "唤醒复核未通过，继续待机"
                    );
                    continue;
                }
            }
            let latest = input.latest_captured_sample.load(Ordering::Acquire);
            let history_floor = latest.saturating_sub(nihonco_audio::mic::HISTORY_LEN as u64);
            if !hit_is_fresh(hit.detected_at_sample, history_floor, latest) {
                tracing::info!(
                    entry_id = %hit.entry_id,
                    lang = hit.lang,
                    detected_at = hit.detected_at_sample,
                    latest,
                    reliable = hit.timestamps_reliable,
                    "唤醒命中滞后，继续待机"
                );
                continue;
            }
            // Pure-wake-first (Option A): consume the wake utterance locally, always emit the
            // greeting, and guard post-detection audio so wake tails never leak to Cloud ASR.
            let discard_before = pure_wake_discard_before(hit.detected_at_sample, latest);
            tracing::info!(
                entry_id = %hit.entry_id,
                lang = hit.lang,
                detected_at = hit.detected_at_sample,
                latest,
                reliable = hit.timestamps_reliable,
                discard_before,
                "唤醒命中并转入纯唤醒首轮"
            );
            let prefixes = wake_prefixes_for_hit(&cfg, &hit.label, &hit.reading);
            self.start_conversation_from_wake(
                app,
                WakeStart {
                    route,
                    revision,
                    prefixes,
                    hit,
                    replay_start: latest,
                    discard_before,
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

/// Guards 240ms past the KWS detection edge (and never earlier than `latest`) so trailing
/// wake-word breath or energy never enters the continuous Endpoint or leaks to Cloud ASR.
fn pure_wake_discard_before(detected_at_sample: u64, latest: u64) -> u64 {
    latest.max(detected_at_sample.saturating_add(3840))
}

/// ReazonSpeech secondary verification guards against `にほんこ` colliding with `日本語`
/// without falsely rejecting custom wake names like `ひより` that ASR may render as kanji.
fn needs_ja_reazon_verify(reading: &str) -> bool {
    let kana = normalized_kana(reading).replace("にっぽん", "にほん");
    kana.contains("にほん")
}

fn wake_prefixes_for_hit(cfg: &AppConfig, label: &str, reading: &str) -> Vec<String> {
    let mut prefixes = vec![label.to_owned(), reading.to_owned()];
    let persona_name = cfg.persona.name.trim();
    if !persona_name.is_empty()
        && normalized_kana(&cfg.persona.reading_kana) == normalized_kana(reading)
        && !prefixes.iter().any(|p| p == persona_name)
    {
        prefixes.push(persona_name.to_owned());
    }
    prefixes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_wake_words_override_global_words_without_mutating_config() {
        let mut cfg = AppConfig::default();
        cfg.wake_word.ja_keywords = vec![WakeKeywordEntry::default()];
        cfg.characters[0].wake.wake_words = vec!["ひより".into(), "にほんこ".into()];
        let effective = character_wake_config(&cfg);
        assert_eq!(effective.wake_word.ja_keywords.len(), 2);
        assert_eq!(effective.wake_word.ja_keywords[0].label, "ひより");
        assert_eq!(effective.wake_word.ja_keywords[1].reading, "にほんこ");
        assert_eq!(cfg.wake_word.ja_keywords.len(), 1);

        cfg.characters[0].wake.wake_words.clear();
        assert_eq!(character_wake_config(&cfg).wake_word.ja_keywords.len(), 1);
    }

    #[test]
    fn pure_wake_discard_guard_never_rewinds_before_latest_or_post_detection_tail() {
        assert_eq!(pure_wake_discard_before(10_000, 10_192), 13_840);
        assert_eq!(pure_wake_discard_before(10_000, 15_000), 15_000);
    }

    #[test]
    fn reazon_verify_targets_nihon_collisions_and_prefixes_include_matching_persona_name() {
        assert!(needs_ja_reazon_verify("にほんこ"));
        assert!(needs_ja_reazon_verify("にほんこちゃん"));
        assert!(!needs_ja_reazon_verify("ひより"));
        assert!(!needs_ja_reazon_verify("さくら"));

        let mut cfg = AppConfig::default();
        cfg.persona.name = "日和".into();
        cfg.persona.reading_kana = "ひより".into();
        let prefixes = wake_prefixes_for_hit(&cfg, "hiyori", "ひより");
        assert!(prefixes.contains(&"日和".to_owned()));
        assert!(prefixes.contains(&"ひより".to_owned()));
        assert!(prefixes.contains(&"hiyori".to_owned()));
    }
}

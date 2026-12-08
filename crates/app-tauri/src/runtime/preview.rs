use std::collections::HashMap;
use std::sync::{atomic::Ordering, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use nihonco_core::dto::{TtsRequest, TtsResolveRequest, TtsSynthesisResponse};
use nihonco_core::{CoreError, CoreResult};
use tauri::{AppHandle, Manager};

use super::{config_lock_error, voice::voice_key, AppState};

const LIFETIME: Duration = Duration::from_secs(45);
const CAPACITY: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct VoiceEpoch {
    chat: u64,
    pub(super) voice: u64,
}

pub(super) struct Preview {
    text: String,
    resolved: Mutex<Option<String>>,
    routed: Condvar,
    epoch: VoiceEpoch,
    expires: Instant,
    result: Mutex<Option<Result<TtsSynthesisResponse, PreviewError>>>,
    ready: Condvar,
}

#[derive(Clone)]
enum PreviewError {
    Starting,
    Failed(String),
}

fn expired() -> CoreError {
    CoreError::Tts("首句预合成已失效".into())
}

impl Preview {
    pub(super) fn check(&self, current: VoiceEpoch) -> CoreResult<()> {
        if current != self.epoch || Instant::now() >= self.expires {
            Err(expired())
        } else {
            Ok(())
        }
    }

    pub(super) fn publish_key(&self, key: String) {
        *self.resolved.lock().unwrap() = Some(key);
        self.routed.notify_all();
    }

    fn matches(&self, key: &str) -> bool {
        let (resolved, _) = self
            .routed
            .wait_timeout_while(
                self.resolved.lock().unwrap(),
                self.expires.saturating_duration_since(Instant::now()),
                |s| s.is_none(),
            )
            .unwrap();
        resolved.as_deref() == Some(key)
    }

    fn finish(&self, result: CoreResult<TtsSynthesisResponse>) {
        if result.is_err() {
            self.resolved
                .lock()
                .unwrap()
                .get_or_insert_with(String::new);
            self.routed.notify_all();
        }
        let mut slot = self.result.lock().unwrap();
        if slot.is_none() {
            *slot = Some(result.map_err(|error| match error {
                CoreError::TtsStarting => PreviewError::Starting,
                CoreError::Tts(message) => PreviewError::Failed(message),
                other => PreviewError::Failed(other.to_string()),
            }));
            self.ready.notify_all();
        }
    }

    pub(super) fn wait(&self) -> CoreResult<TtsSynthesisResponse> {
        let slot = self.result.lock().unwrap();
        let (slot, _) = self
            .ready
            .wait_timeout_while(
                slot,
                self.expires.saturating_duration_since(Instant::now()),
                |s| s.is_none(),
            )
            .unwrap();
        slot.clone()
            .ok_or_else(expired)?
            .map_err(|error| match error {
                PreviewError::Starting => CoreError::TtsStarting,
                PreviewError::Failed(message) => CoreError::Tts(message),
            })
    }
}

#[derive(Default)]
pub(super) struct Previews(Mutex<HashMap<String, Arc<Preview>>>);

impl Previews {
    fn reserve(&self, text: String, epoch: VoiceEpoch, lifetime: Duration) -> Option<Arc<Preview>> {
        let mut entries = self.0.lock().unwrap();
        if entries.len() >= CAPACITY || entries.contains_key(&text) {
            return None;
        }
        let flight = Arc::new(Preview {
            text: text.clone(),
            resolved: Mutex::default(),
            routed: Condvar::new(),
            epoch,
            expires: Instant::now() + lifetime,
            result: Mutex::default(),
            ready: Condvar::new(),
        });
        entries.insert(text, flight.clone());
        Some(flight)
    }

    fn get(&self, text: &str) -> Option<Arc<Preview>> {
        self.0.lock().unwrap().get(text).cloned()
    }

    pub(super) fn remove(&self, flight: &Arc<Preview>) {
        let mut entries = self.0.lock().unwrap();
        if entries
            .get(&flight.text)
            .is_some_and(|entry| Arc::ptr_eq(entry, flight))
        {
            entries.remove(&flight.text);
        }
    }

    async fn expire(&self, weak: std::sync::Weak<Preview>, expires: Instant) {
        tokio::time::sleep_until(expires.into()).await;
        if let Some(flight) = weak.upgrade() {
            self.remove(&flight);
            flight.finish(Err(expired()));
        }
    }

    pub(super) fn clear(&self) {
        for (_, entry) in self.0.lock().unwrap().drain() {
            entry.finish(Err(expired()));
        }
    }
}

impl AppState {
    pub(crate) fn voice_epoch(&self) -> VoiceEpoch {
        VoiceEpoch {
            chat: self.core.chat_generation(),
            voice: self.tts_generation.load(Ordering::Acquire),
        }
    }

    pub(crate) fn clear_chat_and_previews(&self, expected_character_id: &str) -> CoreResult<u64> {
        self.with_active_character(expected_character_id, || {
            let generation = self.core.clear_chat_history()?;
            self.previews.clear();
            Ok(generation)
        })
    }

    pub(crate) fn synthesize_tts_cached(
        &self,
        req: &TtsRequest,
    ) -> CoreResult<TtsSynthesisResponse> {
        let (admitted, candidate) = {
            let _guard = self.config_write.lock().map_err(config_lock_error)?;
            let epoch = self.voice_epoch();
            let candidate = match self.previews.get(&req.text) {
                Some(flight) if flight.check(epoch).is_ok() => {
                    let key = voice_key(
                        &self.core.get_config()?,
                        self.core.tts_engine()?.engine_id(),
                        req,
                        epoch,
                    );
                    Some((flight, key))
                }
                Some(stale) => {
                    self.previews.remove(&stale);
                    None
                }
                None => None,
            };
            (epoch, candidate)
        };
        let mut epoch = admitted;
        if let Some((flight, key)) = candidate {
            let result = flight.matches(&key).then(|| flight.wait());
            let _guard = self.config_write.lock().map_err(config_lock_error)?;
            epoch = self.voice_epoch();
            if epoch.chat != admitted.chat {
                return Err(expired());
            }
            if epoch.voice != admitted.voice {
                self.previews.remove(&flight);
            } else if let Some(result) = result {
                flight.check(epoch)?;
                self.previews.remove(&flight);
                return result;
            }
        }
        self.synthesize_shared(req, None, epoch)
    }

    fn render_preview(
        &self,
        flight: &Preview,
        input: &TtsResolveRequest,
    ) -> CoreResult<TtsSynthesisResponse> {
        flight.check(self.voice_epoch())?;
        self.check_tts_ready(&self.core.get_config()?.tts)?;
        let request = self.core.resolve_tts_request(input)?;
        self.synthesize_shared(&request, Some(flight), flight.epoch)
    }

    pub(crate) fn preview_first_sentence(
        &self,
        app: &AppHandle,
        epoch: VoiceEpoch,
        input: TtsResolveRequest,
    ) {
        let flight = {
            let Ok(_guard) = self.config_write.lock() else {
                return;
            };
            if self.voice_epoch() != epoch {
                return;
            }
            let Some(flight) = self.previews.reserve(input.text.clone(), epoch, LIFETIME) else {
                return;
            };
            flight
        };
        let weak = Arc::downgrade(&flight);
        let expires = flight.expires;
        let timer_app = app.clone();
        tauri::async_runtime::spawn(async move {
            timer_app
                .state::<AppState>()
                .previews
                .expire(weak, expires)
                .await;
        });
        let worker_app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let state = worker_app.state::<AppState>();
            let result = state.render_preview(&flight, &input);
            if result.is_err() {
                state.previews.remove(&flight);
            }
            flight.finish(result);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nihonco_core::dto::SpeakerInfo;
    use nihonco_core::service::MockTtsEngine;
    use nihonco_core::traits::TtsEngine;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::{self, Receiver, Sender};

    struct CountingEngine {
        calls: AtomicUsize,
        entered: Sender<()>,
        release: Mutex<Receiver<()>>,
    }

    impl TtsEngine for CountingEngine {
        fn engine_id(&self) -> &str {
            "counted"
        }
        fn list_speakers(&self) -> CoreResult<Vec<SpeakerInfo>> {
            MockTtsEngine.list_speakers()
        }
        fn unload_idle(&self) -> CoreResult<()> {
            Ok(())
        }
        fn synthesize(&self, req: &TtsRequest) -> CoreResult<Vec<u8>> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.entered.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            MockTtsEngine.synthesize(req)
        }
    }

    fn input(text: &str) -> TtsResolveRequest {
        TtsResolveRequest {
            text: text.into(),
            mode: Some("chat".into()),
            scene_id: None,
            expression: Some("happy".into()),
            expected_ruby: None,
            instruction_override: None,
            use_cache: false,
        }
    }

    #[test]
    fn playback_joins_running_inference_and_only_acknowledgements_persist() {
        let temp = tempfile::tempdir().unwrap();
        let state = super::super::tests::app_state(temp.path());
        let (entered, started) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let engine = Arc::new(CountingEngine {
            calls: 0.into(),
            entered,
            release: Mutex::new(gate),
        });
        state.core.set_tts_engine(engine.clone()).unwrap();
        let input = input("今日は、いい天気ですね。");
        let formal = state.core.resolve_tts_request(&input).unwrap();
        let flight = state
            .previews
            .reserve(input.text.clone(), state.voice_epoch(), LIFETIME)
            .unwrap();
        std::thread::scope(|threads| {
            threads.spawn(|| flight.finish(state.render_preview(&flight, &input)));
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            let playback = threads.spawn(|| state.synthesize_tts_cached(&formal).unwrap());
            // Wait until playback holds its own reference to the running producer.
            let deadline = Instant::now() + Duration::from_secs(5);
            while Arc::strong_count(&flight) < 3 {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            release.send(()).unwrap();
            assert_eq!(
                playback.join().unwrap().wav_base64,
                flight.wait().unwrap().wav_base64
            );
        });
        assert_eq!(engine.calls.load(Ordering::Relaxed), 1);
        assert!(!state.user_data.join("tts-cache").exists());
        let short = state
            .core
            .resolve_tts_request(&self::input("うん。"))
            .unwrap();
        release.send(()).unwrap();
        let first = state.synthesize_tts_cached(&short).unwrap();
        state.tts_cache.lock().unwrap().clear();
        let hit = state.synthesize_tts_cached(&short).unwrap();
        assert_eq!(hit.wav_base64, first.wav_base64);
        assert_eq!(hit.elapsed_ms, 0);
        assert_eq!(engine.calls.load(Ordering::Relaxed), 2);
        assert_eq!(
            std::fs::read_dir(state.user_data.join("tts-cache"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn chat_audio_identity_includes_reading_route_and_voice_revision() {
        let temp = tempfile::tempdir().unwrap();
        let state = super::super::tests::app_state(temp.path());
        let mut cfg = state.core.get_config().unwrap();
        let mut req = state
            .core
            .resolve_tts_request(&input("人気です。"))
            .unwrap();
        let epoch = state.voice_epoch();
        let key = voice_key(&cfg, "voicevox", &req, epoch);
        req.expected_ruby = Some(vec![nihonco_core::dto::RubySpan {
            text: "人気".into(),
            reading: Some("ひとけ".into()),
        }]);
        assert_ne!(key, voice_key(&cfg, "voicevox", &req, epoch));
        req.expected_ruby = None;
        assert_ne!(key, voice_key(&cfg, "other-engine", &req, epoch));
        assert_ne!(
            key,
            voice_key(
                &cfg,
                "voicevox",
                &req,
                VoiceEpoch {
                    voice: epoch.voice + 1,
                    ..epoch
                }
            )
        );
        cfg.persona.reading_kana = "みお".into();
        assert_ne!(key, voice_key(&cfg, "voicevox", &req, epoch));
    }

    #[test]
    fn expiry_evicts_unconsumed_audio_without_another_chat() {
        let entries = Previews::default();
        let epoch = VoiceEpoch { chat: 1, voice: 1 };
        let flight = entries
            .reserve("うん。".into(), epoch, Duration::from_millis(5))
            .unwrap();
        tauri::async_runtime::block_on(entries.expire(Arc::downgrade(&flight), flight.expires));
        assert!(entries.get("うん。").is_none());
        assert!(flight.check(epoch).is_err());
        assert!(flight.wait().is_err());
    }

    #[test]
    fn clear_and_voice_switch_cancel_pending_and_completed_audio() {
        let temp = tempfile::tempdir().unwrap();
        let state = super::super::tests::app_state(temp.path());
        for clear_history in [true, false] {
            let input = input("わかった。");
            let epoch = state.voice_epoch();
            let flight = state
                .previews
                .reserve(input.text.clone(), epoch, LIFETIME)
                .unwrap();
            let pending = state
                .previews
                .reserve("待って。".into(), epoch, LIFETIME)
                .unwrap();
            flight.finish(state.render_preview(&flight, &input));
            if clear_history {
                state.clear_chat_and_previews(nihonco_core::dto::DEFAULT_CHARACTER_ID).unwrap();
            } else {
                state.invalidate_tts_cache();
            }
            assert!(flight.check(state.voice_epoch()).is_err());
            assert!(pending.wait().is_err());
            assert!(state.render_preview(&pending, &input).is_err());
            assert!(state.previews.get(&input.text).is_none());
        }
    }
}

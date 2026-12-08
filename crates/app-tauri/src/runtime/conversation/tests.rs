use super::*;
use crate::test_http::Receiver;
use nihonco_audio::asr_cloud::{CloudAiAsrConfig, CloudAiAsrEngine};
use nihonco_core::{dto::VoiceSessionConfig, traits::AsrEngine};

struct CaptureTest {
    state: Conversation,
    clock: Arc<AtomicU64>,
    frames: CaptureFrames,
    cursor: u64,
    classifications: usize,
    fast_checks: usize,
    flushes: usize,
}

impl CaptureTest {
    fn new(start: Option<u64>) -> Self {
        let clock: Arc<AtomicU64> = Arc::default();
        Self {
            state: Conversation {
                generation: 1,
                active: Some(Active {
                    route: 1,
                    barge: None,
                    barge_pcm: Vec::new(),
                    wake_prefixes: None,
                    endpoint: Endpoint::new(VoiceSessionConfig::default(), 0),
                    clock: clock.clone(),
                    permit: Arc::new(true.into()),
                    wake_reply: None,
                    turn: None,
                    next_utterance_id: 0,
                    rebase_pending: false,
                    opened: false,
                }),
                ..Default::default()
            },
            clock,
            frames: CaptureFrames::new(start),
            cursor: 0,
            classifications: 0,
            fast_checks: 0,
            flushes: 0,
        }
    }

    fn active(&self) -> &Active {
        self.state.active.as_ref().unwrap()
    }

    fn feed(&mut self, speech: bool, captured_ahead: u64) -> Collected {
        let samples = (0..FRAME)
            .map(|i| {
                if !speech {
                    0.0
                } else if i % 2 == 0 {
                    0.15
                } else {
                    -0.15
                }
            })
            .collect();
        let chunk = ContinuousChunk {
            frame_start_sample: self.cursor,
            samples,
        };
        self.cursor += FRAME as u64;
        self.clock
            .store(self.cursor + captured_ahead, Ordering::Release);
        self.frames.advance(&chunk);
        let active = self.state.active.as_mut().unwrap();
        active
            .resume_capture(&mut self.frames, self.state.playback, || {
                self.flushes += 1;
                Ok(self.clock.load(Ordering::Acquire))
            })
            .unwrap();
        active
            .collect(
                &mut self.frames,
                self.state.playback,
                chunk,
                |_| {
                    self.classifications += 1;
                    speech
                },
                || {
                    self.fast_checks += 1;
                    Ok(false)
                },
            )
            .unwrap()
    }

    fn without_candidate(&mut self, speech: bool, n: usize) {
        for _ in 0..n {
            assert!(matches!(self.feed(speech, 0), Collected::Frames(None)));
        }
    }

    fn sentence(&mut self) -> Candidate {
        self.without_candidate(true, 6);
        self.without_candidate(false, 42);
        let Collected::Frames(Some(candidate)) = self.feed(false, 0) else {
            panic!("expected exactly one final endpoint candidate");
        };
        assert_eq!(candidate.speech_ms, 192);
        assert!(!candidate.fast);
        candidate
    }

    fn publish(&mut self, text: &str) -> serde_json::Value {
        let mut event = None;
        assert!(self.state.publish_utterance(text, 100, 42, |payload| {
            event = Some(payload);
            true
        }));
        event.unwrap()
    }

    fn phase(&self) -> Option<&'static str> {
        self.active().paused_phase(self.state.playback)
    }
}

#[test]
fn exactly_two_real_cloud_uploads_across_llm_synthesis_playback_and_echo() {
    let server = Receiver::new();
    let engine = CloudAiAsrEngine::new(CloudAiAsrConfig::new(
        &server.address,
        "synthetic-main",
        None,
    ))
    .unwrap();
    let mut rig = CaptureTest::new(None);
    rig.without_candidate(true, 8); // 240ms click guard; whole 32ms frames are discarded.
    assert!(!rig.active().opened);
    assert_eq!(rig.classifications, 0);
    let mut submissions = 0;
    let mut submit = |rig: &CaptureTest, candidate: &Candidate| {
        let permit = candidate
            .admit(rig.active(), rig.state.playback, true)
            .unwrap();
        candidate
            .submit(permit, |evidence| {
                submissions += 1;
                assert!(matches!(
                    evidence,
                    AsrInputEvidence::Endpointed { speech_ms: 192 }
                ));
                engine.transcribe_segment(&candidate.pcm, &AsrOptions::default(), evidence)
            })
            .unwrap()
            .text
    };

    let first = rig.sentence();
    let first_event = rig.publish(&submit(&rig, &first));
    assert_eq!(first_event["utteranceId"], 1);
    let counts = (rig.classifications, rig.fast_checks);
    rig.without_candidate(true, 50); // While delivery is pending.
    assert_eq!(rig.phase(), Some("thinking"));
    assert!(rig.state.ack_utterance(1, 1, true, Instant::now()));
    rig.without_candidate(true, 4_000); // Slow LLM, beyond the idle interval.
    assert_eq!(rig.phase(), Some("thinking"));
    rig.without_candidate(true, 100); // Slow first TTS chunk; no playback yet.
    assert!(first.admit(rig.active(), None, true).is_none());
    assert!(rig.state.apply_playback_state(11, true));
    assert_eq!(rig.phase(), Some("playing"));
    rig.without_candidate(true, 120);
    assert!(!rig.state.apply_playback_state(10, false));
    assert!(rig.state.apply_playback_state(11, false));
    assert_eq!(rig.phase(), Some("cooldown"));
    rig.state.release_turn(1, 1, Instant::now());
    rig.without_candidate(true, 14); // 448ms of a 450ms echo cooldown.
    assert_eq!(rig.phase(), Some("cooldown"));
    assert_eq!((rig.classifications, rig.fast_checks), counts);
    assert_eq!(rig.flushes, 0);

    // At expiry the production flush advances beyond channel backlog. A frame crossing
    // the new watermark is discarded whole, even with a speech classification available.
    assert!(matches!(
        rig.feed(true, (FRAME / 2) as u64),
        Collected::Frames(None)
    ));
    assert!(matches!(rig.feed(true, 0), Collected::Frames(None)));
    assert_eq!(rig.flushes, 1);
    assert_eq!((rig.classifications, rig.fast_checks), counts);
    rig.without_candidate(false, 8);
    let second = rig.sentence();
    assert!(second.pcm[..3_200].iter().all(|sample| *sample == 0.0));
    let second_event = rig.publish(&submit(&rig, &second));
    assert_eq!(second_event["utteranceId"], 2);
    assert!(second_event["seq"].as_u64() > first_event["seq"].as_u64());
    assert_eq!(submissions, 2);
    assert_eq!(
        server.finish(),
        vec![("/v1/audio/transcriptions".to_owned(), "main".to_owned()); 2]
    );
}

#[test]
fn rejection_terminal_release_and_delivery_failure_cannot_unlock_a_different_turn() {
    let mut rig = CaptureTest::new(Some(0));
    rig.without_candidate(false, 1);
    assert!(!rig
        .state
        .publish_utterance("  ", 0, 0, |_| panic!("empty event")));
    assert_eq!(rig.publish("missing LLM")["utteranceId"], 1);
    let now = Instant::now();
    assert!(!rig.state.ack_utterance(1, 1, false, now));
    assert!(!rig.state.ack_utterance(1, 1, true, now));
    rig.without_candidate(false, 2);
    assert_eq!(rig.publish("canceled before ACK")["utteranceId"], 2);
    rig.state.release_turn(1, 2, now);
    assert!(!rig.state.ack_utterance(1, 2, true, now));
    rig.without_candidate(false, 2);
    assert!(!rig
        .state
        .publish_utterance("delivery fails", 100, 42, |_| false));
    assert!(rig.active().turn.is_none());
    rig.without_candidate(false, 2);
    assert_eq!(rig.publish("accepted")["utteranceId"], 4);
    assert!(rig.state.ack_utterance(1, 4, true, now));
    assert!(!rig.state.ack_utterance(1, 4, false, now));
    assert!(!rig.state.ack_utterance(1, 4, true, now));
    rig.state.release_turn(0, 4, now);
    rig.state.release_turn(1, 2, now);
    assert!(rig.state.active.as_mut().unwrap().change_route(2));
    assert_eq!(rig.phase(), Some("thinking"));
    assert_eq!(rig.active().turn.as_ref().unwrap().0, 4);
    assert!(!rig.active().handshake_expired(now + HANDSHAKE_TIMEOUT * 10));
    rig.state.release_turn(1, 4, now);
    assert!(rig.active().turn.is_none());
}

#[test]
fn no_audio_terminal_restarts_idle_clock_without_echo_cooldown() {
    let mut rig = CaptureTest::new(Some(0));
    let candidate = rig.sentence();
    let admissions = (rig.classifications, rig.fast_checks);
    assert!(candidate.admit(rig.active(), None, true).is_some());
    rig.publish("empty reply or TTS never started");
    assert!(rig.state.ack_utterance(1, 1, true, Instant::now()));
    let idle_samples = u64::from(VoiceSessionConfig::default().idle_exit_secs) * 16_000;
    rig.without_candidate(false, (idle_samples / FRAME as u64) as usize + 200);
    assert_eq!((rig.classifications, rig.fast_checks), admissions);
    rig.state.release_turn(1, 1, Instant::now());
    assert_eq!(rig.phase(), None);
    rig.without_candidate(false, 1); // Flush chunk itself.
    assert!(!rig.active().opened);
    rig.without_candidate(false, idle_samples.div_ceil(FRAME as u64) as usize - 1);
    assert!(matches!(rig.feed(false, 0), Collected::IdleTimeout));
}

#[test]
fn lost_delivery_fails_closed_and_a_new_generation_does_not_accept_old_calls() {
    let mut rig = CaptureTest::new(Some(0));
    rig.without_candidate(false, 1);
    rig.publish("no listener");
    let now = Instant::now() + HANDSHAKE_TIMEOUT;
    assert!(rig.active().handshake_expired(now));
    assert!(!rig.state.ack_utterance(1, 1, true, now));
    rig.state.release_turn(1, 1, now);
    assert!(rig.active().handshake_expired(now));
    let permit = rig.active().permit.clone();
    rig.state.invalidate();
    assert!(!permit.load(Ordering::Acquire));
    assert!(!rig.state.ack_utterance(1, 1, true, now));

    let mut rig = CaptureTest::new(Some(0));
    rig.state.generation = 2;
    rig.without_candidate(false, 1);
    assert_eq!(
        rig.publish("same utterance ID in new generation")["utteranceId"],
        1
    );
    assert!(!rig.state.ack_utterance(1, 1, true, Instant::now()));
    rig.state.release_turn(1, 1, Instant::now());
    assert!(rig.state.ack_utterance(2, 1, true, Instant::now()));
}

#[test]
fn hard_mute_revokes_admitted_work_before_any_engine_is_called() {
    let mut rig = CaptureTest::new(Some(0));
    let candidate = rig.sentence();
    let permit = candidate.admit(rig.active(), None, true).unwrap();
    rig.state.hard_muted = true;
    rig.state.invalidate();
    assert!(rig.state.permit().is_err());
    assert!(!rig.state.ack_utterance(1, 1, true, Instant::now()));
    let canceled: CoreResult<()> =
        candidate.submit(permit, |_| panic!("revoked work reached engine"));
    assert!(canceled.is_err());
}

#[test]
fn destroyed_pet_retires_capture_and_playback_even_without_a_stop_notification() {
    let mut rig = CaptureTest::new(Some(0));
    let candidate = rig.sentence();
    let permit = candidate.admit(rig.active(), None, true).unwrap();
    assert!(rig.state.apply_playback_state(32, true));
    assert!(!permit.load(Ordering::Acquire));
    assert_eq!(rig.state.retire_pet(), Some(1));
    assert!(rig.state.playback.is_none());
    assert!(rig.state.active_in_generation(1).is_none());
    assert!(!rig.state.apply_playback_state(32, true));
    assert!(!rig.state.apply_playback_state(32, false));
}

#[test]
fn wake_owns_its_preparation_and_cooling_lifecycle_without_a_chat_lease() {
    let mut rig = CaptureTest::new(Some(240 * 16));
    let active = rig.state.active.as_mut().unwrap();
    active.wake_reply = Some(Handoff::pending());
    active.require_rebase();
    rig.without_candidate(true, 32);
    assert_eq!(rig.classifications, 0);
    assert_eq!(rig.phase(), Some("preparing"));
    assert!(rig.active().turn.is_none());
    let now = Instant::now();
    assert!(!rig.state.accept_wake(0, now));
    assert!(rig.state.accept_wake(1, now));
    assert!(!rig.active().handshake_expired(now + HANDSHAKE_TIMEOUT * 10));
    rig.state.finish_wake(0, now);
    assert_eq!(rig.phase(), Some("preparing"));
    assert!(rig.state.apply_playback_state(1, true));
    rig.without_candidate(true, 16);
    assert!(rig.state.apply_playback_state(1, false));
    rig.state.finish_wake(1, now);
    rig.without_candidate(true, 14);
    assert_eq!(rig.phase(), Some("cooldown"));
    assert_eq!(rig.classifications, 0);
    rig.without_candidate(true, 1); // Flush at the sample-clock boundary.
    rig.sentence();
    assert_eq!(rig.publish("first ordinary turn")["utteranceId"], 1);
}

#[test]
fn barge_in_is_playback_only_and_interrupting_pcm_is_not_reused() {
    fn signal(i: usize) -> f32 {
        -24. + 9. * ((i * 7) as f32 * 0.19).sin() + 6. * (i as f32 * 0.31).cos()
    }
    let mut rig = CaptureTest::new(Some(0));
    rig.sentence();
    rig.publish("interruptible reply");
    assert!(rig.state.ack_utterance(1, 1, true, Instant::now()));
    rig.state.active.as_mut().unwrap().barge =
        Some(nihonco_audio::barge_in::BargeInDetector::new(9));
    assert_eq!(rig.phase(), Some("thinking"));
    rig.without_candidate(true, 64);
    assert!(rig.state.apply_playback_state(24, true));
    let reference = (0..185).map(signal).collect::<Vec<_>>();
    let active = rig.state.active.as_mut().unwrap();
    active
        .barge
        .as_mut()
        .unwrap()
        .push_reference_frames(24, &reference);
    rig.frames.pending.clear();
    let mut fired = 0;
    for i in 0..176 {
        let db = if i < 2 {
            -65.
        } else if i < 160 {
            signal(i - 2) - 14.
        } else {
            -1.
        };
        let chunk = ContinuousChunk {
            frame_start_sample: rig.cursor,
            samples: vec![10_f32.powf(db / 20.); 320],
        };
        rig.cursor += 320;
        rig.frames.advance(&chunk);
        fired += usize::from(active.monitor_barge_in(&mut rig.frames, chunk, |_| true));
    }
    assert_eq!(fired, 1);
    rig.clock.store(rig.cursor, Ordering::Release);
    assert!(rig.state.apply_playback_state(24, false));
    rig.state.release_turn(1, 1, Instant::now());
    rig.without_candidate(true, 14);
    assert_eq!(rig.phase(), Some("cooldown"));
    rig.without_candidate(true, 1);
    rig.without_candidate(false, 8);
    let fresh = rig.sentence();
    assert!(fresh.pcm[..3_200].iter().all(|sample| *sample == 0.0));
}

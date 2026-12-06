use std::collections::VecDeque;

use nihonco_core::dto::{EndpointProfile, VoiceSessionConfig};

const PRE_ROLL: usize = 3_200;
const MAX_SAMPLES: usize = 320_000;
pub const FRAME: usize = 512;

pub struct SpeechFrame<'a> {
    pub samples: &'a [f32],
    pub frame_end_sample: u64,
    pub latest_captured_sample: u64,
    pub is_speech: bool,
}

pub enum EndpointEvent {
    Utterance { pcm_16k: Vec<f32>, speech_ms: u32 },
    IdleTimeout,
}

pub struct Endpoint {
    config: VoiceSessionConfig,
    pre: VecDeque<f32>,
    utterance: Vec<f32>,
    speech_samples: usize,
    speech_end: u64,
    activity: u64,
    playback: Option<u64>,
    cooldown_end: u64,
}

impl Endpoint {
    pub fn new(config: VoiceSessionConfig, start: u64) -> Self {
        Self {
            config,
            pre: VecDeque::with_capacity(PRE_ROLL),
            utterance: Vec::new(),
            speech_samples: 0,
            speech_end: start,
            activity: start,
            playback: None,
            cooldown_end: start,
        }
    }

    pub fn reset_audio(&mut self) {
        self.utterance.clear();
        self.pre.clear();
        self.speech_samples = 0;
    }

    pub fn speaking(&self) -> bool {
        self.speech_samples > 0
    }

    pub fn on_tts_playback_started(&mut self, playback_id: u64) {
        self.playback = Some(playback_id);
        self.reset_audio();
    }

    pub fn on_tts_playback_ended(&mut self, playback_id: u64, current_sample: u64) {
        if self.playback == Some(playback_id) {
            self.playback = None;
            self.cooldown_end =
                current_sample + u64::from(self.config.echo_cooldown_ms.clamp(320, 600)) * 16;
            self.activity = self.cooldown_end;
        }
    }

    pub fn suppressed(&self, frame_start: u64) -> bool {
        self.playback.is_some() || frame_start < self.cooldown_end
    }

    pub fn process(&mut self, frame: SpeechFrame<'_>, fast_command: bool) -> Option<EndpointEvent> {
        let processed = frame.frame_end_sample;
        if self.suppressed(processed.saturating_sub(frame.samples.len() as u64)) {
            return None;
        }
        if frame.is_speech {
            if !self.speaking() {
                self.utterance.extend(self.pre.drain(..));
            }
            self.speech_samples += frame.samples.len();
            self.speech_end = processed;
            self.activity = processed;
        }
        if !self.speaking() {
            for &s in frame.samples {
                if self.pre.len() == PRE_ROLL {
                    self.pre.pop_front();
                }
                self.pre.push_back(s);
            }
            return (processed.saturating_sub(self.activity)
                >= u64::from(self.config.idle_exit_secs) * 16000)
                .then_some(EndpointEvent::IdleTimeout);
        }
        let remaining = MAX_SAMPLES - self.utterance.len();
        self.utterance.extend(frame.samples.iter().take(remaining));
        let wait_ms = if fast_command {
            480
        } else {
            match self.config.endpoint_profile {
                EndpointProfile::Steady => 1350,
                EndpointProfile::Responsive => 850,
            }
        };
        if self.utterance.len() < MAX_SAMPLES
            && (processed.saturating_sub(self.speech_end) < wait_ms * 16
                || frame.latest_captured_sample.saturating_sub(processed) > 1024)
        {
            return None;
        }
        let speech_ms = (self.speech_samples / 16) as u32;
        self.speech_samples = 0;
        let pcm_16k = std::mem::take(&mut self.utterance);
        (speech_ms >= 180).then_some(EndpointEvent::Utterance { pcm_16k, speech_ms })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Clock(u64);
    impl Clock {
        fn feed(
            &mut self,
            ep: &mut Endpoint,
            n: usize,
            speech: bool,
            lag: u64,
            fast: bool,
        ) -> Vec<EndpointEvent> {
            let mut events = Vec::new();
            for _ in 0..n {
                self.0 += FRAME as u64;
                if let Some(event) = ep.process(
                    SpeechFrame {
                        samples: &[if speech { 1. } else { 0. }; FRAME],
                        frame_end_sample: self.0,
                        latest_captured_sample: self.0 + lag,
                        is_speech: speech,
                    },
                    fast,
                ) {
                    events.push(event);
                }
            }
            events
        }
    }
    #[test]
    fn short_words_include_full_pre_roll_and_tail() {
        for n in [7, 14] {
            let mut ep = Endpoint::new(Default::default(), 0);
            let mut clock = Clock::default();
            clock.feed(&mut ep, 10, false, 0, false);
            clock.feed(&mut ep, n, true, 0, false);
            let ev = clock.feed(&mut ep, 43, false, 0, false);
            let [EndpointEvent::Utterance { pcm_16k, speech_ms }] = ev.as_slice() else {
                panic!()
            };
            assert_eq!(*speech_ms, n as u32 * 32);
            assert_eq!(pcm_16k.iter().position(|&s| s == 1.), Some(PRE_ROLL));
            assert_eq!(pcm_16k.iter().filter(|&&s| s == 1.).count(), n * FRAME);
        }
    }
    #[test]
    fn steady_joins_learning_pauses() {
        for gap in [22, 37] {
            let mut ep = Endpoint::new(Default::default(), 0);
            let mut c = Clock::default();
            c.feed(&mut ep, 8, true, 0, false);
            assert!(c.feed(&mut ep, gap, false, 0, false).is_empty());
            c.feed(&mut ep, 8, true, 0, false);
            assert!(matches!(
                c.feed(&mut ep, 43, false, 0, false).as_slice(),
                [EndpointEvent::Utterance { speech_ms: 512, .. }]
            ));
        }
    }
    #[test]
    fn fast_endpoint_waits_for_64_ms_watermark() {
        let mut ep = Endpoint::new(Default::default(), 0);
        let mut c = Clock::default();
        c.feed(&mut ep, 8, true, 0, true);
        assert!(c.feed(&mut ep, 20, false, 1025, true).is_empty());
        assert_eq!(c.feed(&mut ep, 1, false, 1024, true).len(), 1);
    }
    #[test]
    fn one_hundred_tts_rounds_never_self_trigger() {
        let mut ep = Endpoint::new(Default::default(), 0);
        let mut c = Clock::default();
        for id in 1..=100 {
            c.feed(&mut ep, 3, true, 0, false);
            ep.on_tts_playback_started(id);
            ep.on_tts_playback_ended(id - 1, c.0);
            assert!(c.feed(&mut ep, 60, true, 0, false).is_empty());
            ep.on_tts_playback_ended(id, c.0);
            assert!(c.feed(&mut ep, 14, true, 0, false).is_empty());
            assert!(c.feed(&mut ep, 50, false, 0, false).is_empty());
        }
    }
    #[test]
    fn responsive_tail_ignores_clicks_and_caps_long_speech() {
        let mut ep = Endpoint::new(VoiceSessionConfig {endpoint_profile:EndpointProfile::Responsive,..Default::default()},0);
        let mut c = Clock::default();
        c.feed(&mut ep,2,true,0,false);
        assert!(c.feed(&mut ep,30,false,0,false).is_empty());
        c.feed(&mut ep,6,true,0,false);
        assert!(c.feed(&mut ep,26,false,0,false).is_empty());
        assert_eq!(c.feed(&mut ep,1,false,0,false).len(),1);
        let events = c.feed(&mut ep,625,true,0,false);
        assert!(matches!(events.as_slice(),[EndpointEvent::Utterance{pcm_16k,..}] if pcm_16k.len()==MAX_SAMPLES));
    }
    #[test]
    fn idle_timeout_fires_on_sample_boundary() {
        let mut ep = Endpoint::new(
            VoiceSessionConfig {
                idle_exit_secs: 16,
                ..Default::default()
            },
            7000,
        );
        let mut c = Clock(7000);
        assert!(c.feed(&mut ep, 499, false, 0, false).is_empty());
        assert!(matches!(
            c.feed(&mut ep, 1, false, 0, false).as_slice(),
            [EndpointEvent::IdleTimeout]
        ));
    }
}

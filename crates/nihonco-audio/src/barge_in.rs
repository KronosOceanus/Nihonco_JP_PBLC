//! Echo-envelope comparison on 20 ms windows. All clocks restart with the playback ID.
use std::collections::VecDeque;

pub fn rms_dbfs(samples: &[f32]) -> f32 {
    let power = samples.iter().map(|x| x * x).sum::<f32>() / samples.len().max(1) as f32;
    10.0 * power.max(1e-10).log10()
}

pub struct BargeInDetector {
    playback: Option<u64>,
    reference: VecDeque<f32>,
    reference_start: usize,
    tick: usize,
    mic: VecDeque<f32>,
    gains: VecDeque<f32>,
    delay: Option<usize>,
    unlocked: usize,
    votes: u8,
    fired: bool,
    delta: f32,
    noise_floor: f32,
}
impl BargeInDetector {
    pub fn set_delta(&mut self, delta: u8) {
        self.delta = f32::from(delta);
    }

    pub fn new(delta: u8) -> Self {
        Self {
            playback: None,
            reference: VecDeque::new(),
            reference_start: 0,
            tick: 0,
            mic: VecDeque::new(),
            gains: VecDeque::new(),
            delay: None,
            unlocked: 0,
            votes: 0,
            fired: false,
            delta: f32::from(delta),
            noise_floor: -65.0,
        }
    }
    pub fn on_playback_started(&mut self, id: u64) {
        *self = Self::new(self.delta as u8);
        self.playback = Some(id);
    }
    pub fn on_playback_ended(&mut self, id: u64) {
        if self.playback == Some(id) {
            *self = Self::new(self.delta as u8);
        }
    }
    pub fn on_capture_gap(&mut self, id: u64, skipped_frames: Option<usize>) {
        if self.playback == Some(id) {
            if let Some(skipped) = skipped_frames {
                self.tick = self.tick.saturating_add(skipped);
            } else {
                // A backwards discontinuity has no position in the old reference timeline.
                self.reference.clear();
                self.reference_start = self.tick;
            }
            self.mic.clear();
            self.gains.clear();
            self.delay = None;
            self.unlocked = 0;
            self.votes = 0;
        }
    }

    pub fn push_reference_frames(&mut self, id: u64, frames: &[f32]) {
        if self.playback == Some(id) && frames.iter().all(|x| x.is_finite()) {
            if self.reference.is_empty() && self.reference_start < self.tick {
                self.reference_start = self.tick;
            }
            self.reference.extend(frames.iter().copied());
        }
    }
    fn reference_at(&self, t: usize, delay: usize) -> Option<f32> {
        self.reference
            .get(t.checked_sub(delay)?.checked_sub(self.reference_start)?)
            .copied()
    }
    fn alignment(&self, t: usize) -> Option<usize> {
        if self.mic.len() < 20 {
            return None;
        }
        (0..=12)
            .filter_map(|delay| {
                let (mut sx, mut sy, mut xx, mut yy, mut xy) = (0., 0., 0., 0., 0.);
                for (i, &y) in self.mic.iter().enumerate() {
                    let x = self.reference_at(t + 1 - self.mic.len() + i, delay)?;
                    sx += x;
                    sy += y;
                    xx += x * x;
                    yy += y * y;
                    xy += x * y;
                }
                let n = self.mic.len() as f32;
                let var_x = xx - sx * sx / n;
                let var_y = yy - sy * sy / n;
                if var_x < n || var_y < n {
                    return None;
                }
                let corr = (xy - sx * sy / n) / (var_x * var_y).sqrt();
                (corr >= 0.86).then_some((delay, corr))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|v| v.0)
    }
    pub fn process_mic_frame(&mut self, db: f32, is_speech: bool) -> bool {
        if self.playback.is_none() || self.fired {
            return false;
        }
        let t = self.tick;
        self.tick += 1;
        while self.reference_start + 40 < t && self.reference.pop_front().is_some() {
            self.reference_start += 1;
        }
        self.mic.push_back(db);
        if self.mic.len() > 24 {
            self.mic.pop_front();
        }
        if !db.is_finite() || self.reference_at(t, 0).is_none() {
            self.delay = None;
            self.gains.clear();
            self.votes = 0;
            return false;
        }
        if let Some(d) = self.alignment(t) {
            if self.delay != Some(d) {
                self.gains.clear();
                self.votes = 0;
            }
            self.delay = Some(d);
            self.unlocked = 0;
        } else {
            self.unlocked += 1;
            if self.unlocked > 8 {
                self.delay = None;
                self.gains.clear();
                self.votes = 0;
            }
        }
        let Some(echo) = self.delay.and_then(|d| self.reference_at(t, d)) else {
            return false;
        };
        let calibrated = self.gains.len() >= 20;
        let mut sorted = self.gains.iter().copied().collect::<Vec<_>>();
        sorted.sort_unstable_by(f32::total_cmp);
        let gain = sorted
            .get(sorted.len().saturating_sub(1) * 9 / 10)
            .copied()
            .unwrap_or(0.);
        let limit = (-32.0_f32)
            .max(self.noise_floor + 10.)
            .max(echo + gain + self.delta);
        let exceeds = calibrated && db > limit;
        self.votes = (self.votes << 1) | u8::from(exceeds && is_speech);
        if echo < -58. && !is_speech && db < -40. {
            self.noise_floor = 0.95 * self.noise_floor + 0.05 * db;
        }
        if !exceeds && self.unlocked == 0 && echo > -58. && db > -65. && db < -1. && echo < -1. {
            self.gains.push_back(db - echo);
            if self.gains.len() > 100 {
                self.gains.pop_front();
            }
        }
        self.fired = self.votes.count_ones() >= 6;
        self.fired
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn signal(i: usize) -> f32 {
        -24. + 9. * ((i * 7) as f32 * 0.19).sin() + 6. * (i as f32 * 0.31).cos()
    }
    #[test]
    fn hundred_solo_playbacks_and_double_talk() {
        let mut solo = 0;
        for id in 0..100 {
            let delay = 2 + id % 8;
            let gain = -14. + (id % 18) as f32;
            let reference = (0..185).map(signal).collect::<Vec<_>>();
            let mut d = BargeInDetector::new(9);
            d.on_playback_started(id as u64);
            d.push_reference_frames(id as u64, &reference);
            for i in 0..160 {
                let db = if i < delay {
                    -65.
                } else {
                    (signal(i - delay) + gain + 0.6 * (i as f32).cos()).min(-1.)
                };
                solo += usize::from(d.process_mic_frame(db, true));
            }
            let hits = (0..16).filter(|_| d.process_mic_frame(-1., true)).count();
            assert_eq!(hits, 1, "round {id}");
        }
        assert_eq!(solo, 0);
    }
    #[test]
    fn capture_gap_recalibrates_during_the_same_playback() {
        let mut d = BargeInDetector::new(9);
        d.on_playback_started(42);
        let reference: Vec<_> = (0..130).map(signal).collect();
        d.push_reference_frames(42, &reference);
        for &db in &reference[..40] {
            assert!(!d.process_mic_frame(db - 8., true));
        }
        assert!(d.delay.is_some());
        d.on_capture_gap(42, Some(7));
        assert!(d.delay.is_none());
        for &db in &reference[47..107] {
            assert!(!d.process_mic_frame(db - 8., true));
        }
        assert_eq!((0..12).filter(|_| d.process_mic_frame(-1., true)).count(), 1);
    }

    #[test]
    fn missing_stale_short_or_lost_reference_stays_half_duplex() {
        let mut d = BargeInDetector::new(6);
        d.on_playback_started(2);
        d.push_reference_frames(1, &[-22.; 100]);
        for _ in 0..60 {
            assert!(!d.process_mic_frame(-2., true));
        }
        d.push_reference_frames(2, &[-22.; 19]);
        for _ in 0..40 {
            assert!(!d.process_mic_frame(-2., true));
        }
        d.on_playback_ended(2);
        assert!(!d.process_mic_frame(-1., true));
    }
}

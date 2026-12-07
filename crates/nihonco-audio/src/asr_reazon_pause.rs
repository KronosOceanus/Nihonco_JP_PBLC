use std::ffi::CStr;
use std::ops::Range;

use nihonco_core::pause_comma::TimedBoundary;
use unicode_segmentation::UnicodeSegmentation;

use super::{
    DecodeOrigin, MODEL_PAD_SAMPLES, OfflineRecognizerResult, SAMPLES_PER_MS, fundamental,
};

const HOP: usize = 10 * SAMPLES_PER_MS;
const FRAME: usize = 2 * HOP;
const SHOULDER: usize = 240 * SAMPLES_PER_MS;
const MIN_VALLEY: usize = 320 * SAMPLES_PER_MS;
const MIN_ACTIVITY: usize = 80 * SAMPLES_PER_MS;
const FLOOR_DB: f32 = -96.0;

// SAFETY: Both arrays are owned by the live result of the version-checked
// sherpa API. For a positive count that ABI provides count entries per array.
pub(super) unsafe fn anchors(
    result: &OfflineRecognizerResult,
    raw: &CStr,
    input_len: usize,
    origin: DecodeOrigin<'_>,
) -> Option<Vec<TimedBoundary>> {
    let text = raw.to_str().ok()?;
    let count = usize::try_from(result.count).ok()?;
    // Reazon's greedy decoder emits at most once per 4 × 10 ms feature frames.
    // The extra frame allows for an edge frame at the end of the input.
    if count == 0
        || count > input_len.div_ceil(4 * HOP) + 1
        || count > text.len()
        || result.timestamps.is_null()
        || result.tokens_arr.is_null()
    {
        return None;
    }
    let times = unsafe { std::slice::from_raw_parts(result.timestamps, count) };
    let pieces = unsafe { std::slice::from_raw_parts(result.tokens_arr, count) };
    let trimmed = text.trim();
    let start = text.len() - text.trim_start().len();
    let end = start + trimmed.len();
    let mut graphemes = trimmed.grapheme_indices(true).peekable();
    let mut remaining = text;
    let mut previous_time = 0.0;
    let mut previous_sample = None;
    let mut boundaries = Vec::new();
    for (&time, &pointer) in times.iter().zip(pieces) {
        let position = (f64::from(time) * 16_000.0).round();
        if pointer.is_null()
            || !time.is_finite()
            || time < previous_time
            || !(0.0..input_len as f64).contains(&position)
        {
            return None;
        }
        let piece = unsafe { CStr::from_ptr(pointer) }.to_str().ok()?;
        let mut chars = piece.chars();
        let ch = chars.next()?;
        if chars.next().is_some() || ch == '▁' || ch.is_control() {
            return None;
        }
        let offset = text.len() - remaining.len();
        remaining = remaining.strip_prefix(piece)?;
        let sample = origin.start as i64 + position as i64 - MODEL_PAD_SAMPLES as i64;
        let valid = sample >= origin.physical.start as i64 && sample < origin.physical.end as i64;
        if let Some(left) = previous_sample {
            if valid && sample > left && (start + 1..end).contains(&offset) {
                let byte = offset - start;
                while graphemes.peek().is_some_and(|(i, _)| *i < byte) {
                    graphemes.next();
                }
                if graphemes.peek().is_some_and(|(i, _)| *i == byte) {
                    boundaries.push(TimedBoundary {
                        byte,
                        sample: left + (sample - left) / 2,
                    });
                }
            }
        }
        previous_time = time;
        previous_sample = valid.then_some(sample);
    }
    remaining.is_empty().then_some(boundaries)
}

fn log_rms(frame: &[f32]) -> f32 {
    let mean = frame.iter().sum::<f32>() / frame.len() as f32;
    let power = frame
        .iter()
        .map(|&value| (value - mean).powi(2))
        .sum::<f32>()
        / frame.len() as f32;
    (10.0 * power.log10()).max(FLOOR_DB)
}

fn percentile(levels: &[f32], percent: usize) -> f32 {
    let mut sorted = levels.to_vec();
    let index = (sorted.len() - 1) * percent / 100;
    *sorted.select_nth_unstable_by(index, f32::total_cmp).1
}

fn voiced_shoulder(samples: &[f32], levels: &[f32], indices: Range<usize>, gate: f32) -> bool {
    let shoulder = &levels[indices.clone()];
    // A decaying tail can stay periodic, including across the activity floor.
    if shoulder[0] - shoulder[shoulder.len() - 1] >= 10.0
        && shoulder.windows(2).all(|pair| pair[1] <= pair[0] + 0.5)
    {
        return false;
    }

    let mut coverage = 0;
    let mut covered_end = 0;
    let mut pitches = Vec::new();
    let mut shapes = Vec::new();
    for index in indices {
        if levels[index] < gate {
            continue;
        }
        let start = index * HOP;
        let frame = &samples[start..start + FRAME];
        // A brief spike has neither periodicity nor sustained structure.
        let Some(pitch) = fundamental(frame) else {
            continue;
        };
        let mean = frame.iter().sum::<f32>() / FRAME as f32;
        let lag = 8;
        let (mut cross, mut left, mut right) = (0.0, 0.0, 0.0);
        for (&a, &b) in frame.iter().zip(&frame[lag..]) {
            let (a, b) = (a - mean, b - mean);
            cross += a * b;
            left += a * a;
            right += b * b;
        }
        shapes.push(cross / (left * right).sqrt().max(f32::MIN_POSITIVE));
        pitches.push(pitch);
        coverage += start + FRAME - start.max(covered_end);
        covered_end = start + FRAME;
    }
    // A stationary fan can be periodic. Require sustained periodic frames
    // whose pitch or short-lag correlation varies independently of amplitude.
    coverage >= MIN_ACTIVITY
        && (percentile(&pitches, 85) >= percentile(&pitches, 15) * 1.025
            || percentile(&shapes, 85) - percentile(&shapes, 15) >= 0.08)
}

pub(super) fn valleys(pcm: &[f32], physical: Range<usize>) -> Vec<Range<usize>> {
    let samples = &pcm[physical.clone()];
    if samples.len() < MIN_VALLEY + 2 * MIN_ACTIVITY {
        return Vec::new();
    }
    let levels: Vec<_> = samples.windows(FRAME).step_by(HOP).map(log_rms).collect();
    let noise = percentile(&levels, 10);
    let mut low_runs: Vec<Range<usize>> = Vec::new();
    for (index, &level) in levels.iter().enumerate() {
        if level <= noise + 6.0 {
            let start = index * HOP;
            if let Some(last) = low_runs.last_mut().filter(|last| start <= last.end) {
                last.end = start + FRAME;
            } else {
                low_runs.push(start..start + FRAME);
            }
        }
    }

    let mut valleys = Vec::new();
    let mut runs = low_runs.into_iter().peekable();
    while let Some(first) = runs.next() {
        let mut end = first.end;
        let mut coverage = first.len();
        let mut second = None;
        if let Some(next) = runs.next_if(|next| next.start - end <= FRAME) {
            coverage += next.len();
            end = next.end;
            second = Some(next);
        }
        if coverage < MIN_VALLEY {
            continue;
        }
        let left = first.start.saturating_sub(SHOULDER).div_ceil(HOP)
            ..(first.start + HOP).saturating_sub(FRAME) / HOP;
        let right = end.div_ceil(HOP)..((end + SHOULDER - FRAME) / HOP + 1).min(levels.len());
        if left.is_empty() || right.is_empty() {
            continue;
        }
        let left_reference = percentile(&levels[left.clone()], 75);
        let right_reference = percentile(&levels[right.clone()], 75);
        let reference = left_reference.min(right_reference);
        let limit = (reference - 10.0).min(noise + 6.0);
        let entirely_low = |run: &Range<usize>| {
            levels[run.start / HOP..=(run.end - FRAME) / HOP]
                .iter()
                .all(|&db| db <= limit)
        };
        if entirely_low(&first)
            && second.as_ref().is_none_or(entirely_low)
            && voiced_shoulder(
                samples,
                &levels,
                left,
                (left_reference - 4.0).max(noise + 10.0),
            )
            && voiced_shoulder(
                samples,
                &levels,
                right,
                (right_reference - 4.0).max(noise + 10.0),
            )
        {
            valleys.push(physical.start + first.start..physical.start + end);
        }
    }
    valleys
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;
    use std::ptr::null;

    use super::*;

    fn metadata(
        raw: &[u8],
        pieces: &[Option<&[u8]>],
        times: &[f32],
        count: i32,
    ) -> Option<Vec<TimedBoundary>> {
        let text = CString::new(raw).unwrap();
        let strings: Vec<_> = pieces
            .iter()
            .map(|p| p.map(|p| CString::new(p).unwrap()))
            .collect();
        let pointers: Vec<_> = strings
            .iter()
            .map(|piece| piece.as_ref().map_or(null(), |p| p.as_ptr()))
            .collect();
        // All fields in this fixture's C layout are pointers or integers.
        let mut native: OfflineRecognizerResult = unsafe { std::mem::zeroed() };
        native.text = text.as_ptr();
        native.count = count;
        if !times.is_empty() {
            native.timestamps = times.as_ptr().cast_mut();
        }
        if !pieces.is_empty() {
            native.tokens_arr = pointers.as_ptr();
        }
        unsafe {
            anchors(
                &native,
                &text,
                64_000,
                DecodeOrigin {
                    start: 8_000,
                    physical: &(9_000..24_000),
                    collect_pauses: true,
                },
            )
        }
    }

    #[test]
    fn corrupt_metadata_cannot_change_the_transcript() {
        let pieces = [Some("学".as_bytes()), Some("校".as_bytes())];
        let raw = "学校".as_bytes();
        let times = [1.0, 1.1];
        for count in [0, -1, 255] {
            assert!(metadata(raw, &pieces, &times, count).is_none());
        }
        assert!(metadata(raw, &[], &times, 2).is_none());
        assert!(metadata(raw, &pieces, &[], 2).is_none());
        assert!(metadata(raw, &[pieces[0], None], &times, 2).is_none());
        assert!(metadata(raw, &[pieces[0], Some(&[])], &times, 2).is_none());
        assert!(metadata(raw, &[pieces[0], Some(&[0xff])], &times, 2).is_none());
        assert!(metadata(&[0xff], &pieces, &times, 2).is_none());
        assert!(metadata(raw, &[Some(raw)], &times, 1).is_none());
        assert!(metadata(raw, &[Some("▁".as_bytes()), pieces[1]], &times, 2).is_none());
        assert!(metadata(raw, &[pieces[1], pieces[0]], &times, 2).is_none());
        for malformed in [
            [f32::NAN, 1.1],
            [1.0, f32::INFINITY],
            [1.1, 1.0],
            [-0.1, 1.0],
            [1.0, 4.0],
        ] {
            assert!(metadata(raw, &pieces, &malformed, 2).is_none());
        }
        assert!(metadata(raw, &pieces, &[1.0, 1.0], 2).unwrap().is_empty());
    }

    #[test]
    fn trim_offsets_and_graphemes_survive_outside_anchors() {
        let text = " Ａか\u{3099}か Ａ ";
        let pieces: Vec<_> = text
            .char_indices()
            .map(|(byte, ch)| Some(&text.as_bytes()[byte..byte + ch.len_utf8()]))
            .collect();
        let cuts = metadata(
            text.as_bytes(),
            &pieces,
            &[0.0, 0.5, 1.0, 1.1, 1.2, 1.3, 1.4, 3.5],
            8,
        )
        .unwrap();
        assert_eq!(
            cuts.iter()
                .map(|cut| (cut.byte, cut.sample))
                .collect::<Vec<_>>(),
            [(9, 12_000), (12, 13_600), (13, 15_200)]
        );
        let kanji = [
            Some("気".as_bytes()),
            Some("象".as_bytes()),
            Some("庁".as_bytes()),
        ];
        assert!(
            metadata("気象庁".as_bytes(), &kanji, &[0.0, 0.48, 0.68], 3)
                .unwrap()
                .is_empty()
        );
    }

    fn voice(ms: usize, amplitude: f32) -> Vec<f32> {
        use std::f32::consts::TAU;
        (0..ms * SAMPLES_PER_MS)
            .map(|i| {
                let t = i as f32 / 16_000.0;
                amplitude * (TAU * (145.0 * t + 120.0 * t * t) + 0.9).sin()
            })
            .collect()
    }

    fn with_gap(left: &[f32], gap: &[f32], right: &[f32]) -> Vec<f32> {
        [left, gap, right].concat()
    }

    #[test]
    fn valleylength_uses_frame_union_and_only_one_bridge() {
        let shoulder = voice(240, 0.08);
        for (delta, expected) in [(-1, 0), (0, 1), (1, 1)] {
            let silent = vec![0.0; (MIN_VALLEY as isize + delta) as usize];
            let pcm = with_gap(&shoulder, &silent, &shoulder);
            assert_eq!(valleys(&pcm, 0..pcm.len()).len(), expected, "delta {delta}");
        }
        let mut silent = vec![0.0; 500 * SAMPLES_PER_MS];
        silent[250 * SAMPLES_PER_MS] = 1.0;
        let pcm = with_gap(&shoulder, &silent, &shoulder);
        assert_eq!(valleys(&pcm, 0..pcm.len()).len(), 1);
        let pcm = with_gap(&shoulder, &silent[..MIN_VALLEY], &shoulder);
        assert!(valleys(&pcm, 0..pcm.len()).is_empty());
    }

    #[test]
    fn valleys_require_two_sustained_speech_shoulders() {
        let speech = voice(240, 0.08);
        let weak = voice(50, 0.003);
        let fan: Vec<_> = (0..240 * SAMPLES_PER_MS)
            .map(|i| (i as f32 * 0.056).sin() * 0.02)
            .collect();
        let silence = vec![0.0; 500 * SAMPLES_PER_MS];
        let mut click = vec![0.0; fan.len()];
        click[120 * SAMPLES_PER_MS] = 0.9;
        let weak_fan: Vec<_> = fan
            .iter()
            .zip(weak.iter().chain(std::iter::repeat(&0.0)))
            .map(|(fan, voice)| fan + voice)
            .collect();
        let fading: Vec<_> = speech
            .iter()
            .enumerate()
            .map(|(i, x)| x * (1.0 - i as f32 / speech.len() as f32).powi(6))
            .collect();
        let breathing: Vec<_> = (0..speech.len())
            .map(|i| ((i * 827) as f32).sin() * ((i * 179) as f32).cos() * 0.02)
            .collect();
        let gain_step: Vec<_> = fan.iter().map(|x| x * 5.0).collect();
        for (case, (left, gap, right)) in [
            (&fan[..], &silence[..], &fan[..]),
            (&weak_fan, &silence, &speech),
            (&click, &silence, &speech),
            (&speech, &silence, &click),
            (&speech, &silence, &fading),
            (&speech, &silence, &breathing),
            (&gain_step, &silence, &fan),
            (&speech, &silence[..100 * SAMPLES_PER_MS], &speech),
            (&silence, &silence, &speech),
        ]
        .into_iter()
        .enumerate()
        {
            let pcm = with_gap(left, gap, right);
            assert!(valleys(&pcm, 0..pcm.len()).is_empty(), "case {case}");
        }
    }
}

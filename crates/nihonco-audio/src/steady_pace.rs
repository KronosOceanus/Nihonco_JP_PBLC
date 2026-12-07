//! Conservative phrase-level pace detection and edit planning on original-rate mono PCM.

use std::f32::consts::PI;
use std::ops::Range;

use crate::time_stretch;

#[derive(Debug)]
struct Activity {
    bounds: Range<usize>,
    pauses: Vec<Range<usize>>,
}

fn milliseconds(sample_rate: u32, ms: usize) -> usize {
    (sample_rate as usize * ms + 500) / 1000
}

fn activity(samples: &[f32], sample_rate: u32) -> Option<Activity> {
    let window = milliseconds(sample_rate, 20);
    let hop = milliseconds(sample_rate, 10);
    if samples.len() < window || hop == 0 || samples.iter().any(|s| !s.is_finite()) {
        return None;
    }
    let levels: Vec<f32> = samples
        .windows(window)
        .step_by(hop)
        .map(|frame| frame.iter().map(|s| s * s).sum::<f32>() / window as f32)
        .collect();
    let mut percentile = levels.clone();
    let rank = (percentile.len() - 1) * 9 / 10;
    let (_, p90, _) = percentile.select_nth_unstable_by(rank, f32::total_cmp);
    // These are mean-square levels: 10*log10(power) gives the same dBFS as 20*log10(RMS).
    let floor = 1e-6_f32.max(*p90 * 0.000_316_227_8);
    let first = levels.iter().position(|&level| level >= floor)?;
    let last = levels.iter().rposition(|&level| level >= floor)?;
    let mut pauses = Vec::new();
    let mut quiet_from = None;
    for (i, &level) in levels.iter().enumerate().take(last + 1).skip(first + 1) {
        if level < floor {
            quiet_from.get_or_insert(i);
        } else if let Some(start) = quiet_from.take() {
            let pause = start * hop + window / 2..i * hop + window / 2;
            if pause.len() >= milliseconds(sample_rate, 200) {
                pauses.push(pause);
            }
        }
    }
    Some(Activity {
        bounds: first * hop..last * hop + window,
        pauses,
    })
}

fn pace_speed(activity: &Activity, sample_rate: u32, mora: usize, target: f32) -> Option<f32> {
    if mora < 12 {
        return None;
    }
    let mut conservative_rate = f32::INFINITY;
    // All three pause definitions must agree. Use the least aggressive correction they support.
    for ms in [250, 200, 300] {
        let paused: usize = activity
            .pauses
            .iter()
            .filter(|p| p.len() >= milliseconds(sample_rate, ms))
            .map(Range::len)
            .sum();
        let duration = (activity.bounds.len() - paused) as f32 / sample_rate as f32;
        let rate = mora as f32 / duration;
        if duration < 1.0 || rate <= 1.10 * target {
            return None;
        }
        conservative_rate = conservative_rate.min(rate);
    }
    Some((target / conservative_rate).clamp(0.88, 1.0))
}

/// Each edit keeps its original boundary samples and all long pauses in place relative to speech.
/// When trustworthy timestamps are available, each phrase is evaluated on its own.
pub(crate) fn apply(
    samples: &[f32],
    sample_rate: u32,
    target: f32,
    counts: &[Option<usize>],
    timed_ranges: Option<&[Range<usize>]>,
    allow_pause_split: bool,
) -> Option<Vec<f32>> {
    if !(8_000..=192_000).contains(&sample_rate) || !(5.0..=8.5).contains(&target) {
        return None;
    }
    let mut edits = Vec::new();
    if let Some(ranges) = timed_ranges {
        for (range, &count) in ranges.iter().zip(counts) {
            if let Some(mora) = count {
                plan(
                    samples,
                    range.clone(),
                    sample_rate,
                    mora,
                    target,
                    &mut edits,
                );
            }
        }
    } else {
        let whole = activity(samples, sample_rate)?;
        if let (true, [Some(first), Some(second)], [pause]) =
            (allow_pause_split, counts, &whole.pauses[..])
        {
            let left = 0..pause.start;
            let right = pause.end..samples.len();
            if pause.len() >= milliseconds(sample_rate, 300)
                && *first >= 12
                && *second >= 12
                && [left.clone(), right.clone()].iter().all(|range| {
                    activity(&samples[range.clone()], sample_rate)
                        .is_some_and(|a| a.bounds.len() >= sample_rate as usize)
                })
            {
                plan(samples, left, sample_rate, *first, target, &mut edits);
                plan(samples, right, sample_rate, *second, target, &mut edits);
                return render(samples, sample_rate, edits);
            }
        }
        let total: usize = counts.iter().copied().sum::<Option<usize>>()?;
        plan_activity(&whole, 0, sample_rate, total, target, &mut edits);
    }
    render(samples, sample_rate, edits)
}

fn plan(
    samples: &[f32],
    range: Range<usize>,
    sample_rate: u32,
    mora: usize,
    target: f32,
    edits: &mut Vec<(Range<usize>, f32)>,
) {
    if mora >= 12 {
        if let Some(activity) = activity(&samples[range.clone()], sample_rate) {
            plan_activity(&activity, range.start, sample_rate, mora, target, edits);
        }
    }
}

fn plan_activity(
    activity: &Activity,
    offset: usize,
    sample_rate: u32,
    mora: usize,
    target: f32,
    edits: &mut Vec<(Range<usize>, f32)>,
) {
    let Some(speed) = pace_speed(activity, sample_rate, mora, target) else {
        return;
    };
    let mut start = activity.bounds.start;
    for pause in activity
        .pauses
        .iter()
        .filter(|p| p.len() >= milliseconds(sample_rate, 250))
    {
        edits.push((offset + start..offset + pause.start, speed));
        start = pause.end;
    }
    edits.push((offset + start..offset + activity.bounds.end, speed));
}

fn render(samples: &[f32], sample_rate: u32, edits: Vec<(Range<usize>, f32)>) -> Option<Vec<f32>> {
    let mut output = Vec::new();
    let mut cursor = 0;
    for (range, speed) in edits {
        let original = &samples[range.clone()];
        let Some(mut stretched) = time_stretch::stretch(original, sample_rate, speed) else {
            continue;
        };
        // Crossfade inside the edited span so adjacent waveform and breath gaps do not shrink.
        let fade = milliseconds(sample_rate, 6);
        let output_len = stretched.len();
        for i in 0..fade {
            let weight = 0.5 - 0.5 * (PI * i as f32 / (fade - 1) as f32).cos();
            let tail = output_len - 1 - i;
            stretched[i] = original[i] * (1.0 - weight) + stretched[i] * weight;
            stretched[tail] =
                original[original.len() - 1 - i] * (1.0 - weight) + stretched[tail] * weight;
        }
        output.extend_from_slice(&samples[cursor..range.start]);
        output.extend(stretched);
        cursor = range.end;
    }
    if output.is_empty() {
        return None;
    }
    output.extend_from_slice(&samples[cursor..]);
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    const RATE: u32 = 24_000;

    fn sound(ms: usize) -> Vec<f32> {
        (0..milliseconds(RATE, ms))
            .map(|i| (2.0 * PI * 220.0 * i as f32 / RATE as f32).sin() * 0.4)
            .collect()
    }

    #[test]
    fn short_and_unknown_phrases_are_exempt() {
        assert!(apply(&sound(1200), RATE, 6.8, &[Some(11)], None, false).is_none());
        assert!(apply(&sound(990), RATE, 6.8, &[Some(20)], None, false).is_none());
        assert!(apply(&sound(1500), RATE, 6.8, &[None], None, false).is_none());
        assert!(apply(
            &vec![0.0; RATE as usize * 2],
            RATE,
            6.8,
            &[Some(25)],
            None,
            false
        )
        .is_none());
    }

    #[test]
    fn pause_threshold_flip_vetoes_edit() {
        let mut samples = sound(1140);
        samples.resize(samples.len() + milliseconds(RATE, 270), 0.0);
        samples.extend(sound(1140));
        let evidence = activity(&samples, RATE).unwrap();
        let pause = &evidence.pauses[0];
        assert!((milliseconds(RATE, 250)..milliseconds(RATE, 300)).contains(&pause.len()));
        let rate_with_pause_removed =
            18.0 * RATE as f32 / (evidence.bounds.len() - pause.len()) as f32;
        let rate_with_pause = 18.0 * RATE as f32 / evidence.bounds.len() as f32;
        assert!(rate_with_pause_removed > 1.10 * 6.8 && rate_with_pause < 1.10 * 6.8);
        assert!(apply(&samples, RATE, 6.8, &[Some(18)], None, false).is_none());
    }

    #[test]
    fn wav_only_split_needs_one_clear_comma_and_one_long_pause() {
        let mut samples = sound(3600);
        let first = samples.len();
        samples.resize(first + milliseconds(RATE, 400), 0.0);
        let tail = samples.len();
        samples.extend(sound(2000));
        let counts = [Some(18), Some(18)];
        assert!(apply(&samples, RATE, 6.8, &counts, None, false).is_none());
        let output = apply(&samples, RATE, 6.8, &counts, None, true).unwrap();
        assert_eq!(&output[..tail], &samples[..tail]);
        assert!(output.len() > samples.len());
        let mut two_pauses = sound(1600);
        two_pauses.resize(two_pauses.len() + milliseconds(RATE, 400), 0.0);
        two_pauses.extend(sound(2000));
        two_pauses.extend_from_slice(&samples[first..]);
        assert!(apply(&two_pauses, RATE, 6.8, &counts, None, true).is_none());
    }
}

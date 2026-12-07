//! Waveform-similarity overlap-add for gentle mono time stretching.

use std::f32::consts::PI;

pub(crate) fn stretch(input: &[f32], sample_rate: u32, speed: f32) -> Option<Vec<f32>> {
    let hop = (f64::from(sample_rate) * 0.014).round() as usize;
    let window = 2 * hop;
    let radius = (f64::from(sample_rate) * 0.011).round() as usize;
    if hop < 2 || input.len() < 2 * window || !(0.88..1.0).contains(&speed) {
        return None;
    }
    let output_len = (input.len() as f64 / f64::from(speed)).round() as usize;
    if output_len <= input.len() {
        return None;
    }

    let mut output = Vec::with_capacity(output_len);
    output.extend_from_slice(&input[..window]);
    let input_tail = input.len() - window;
    let output_tail = output_len - window;
    let fade: Vec<f32> = (0..=window)
        .map(|i| 0.5 - 0.5 * (PI * i as f32 / window as f32).cos())
        .collect();
    let mut position = 0;
    let mut input_position = 0;
    while position < output_tail {
        position = (position + hop).min(output_tail);
        let overlap = output.len() - position;
        let expected = (position as f64 * input_tail as f64 / output_tail as f64).round() as usize;
        let source = if position == output_tail {
            input_tail
        } else {
            let start = expected
                .saturating_sub(radius)
                .max(input_position + 1)
                .min(input_tail);
            let end = (expected + radius).min(input_tail).max(start);
            best_match(
                input,
                &output[position..],
                expected.clamp(start, end),
                start,
                end,
            )
        };
        for (i, (previous, &next)) in output[position..]
            .iter_mut()
            .zip(&input[source..])
            .enumerate()
        {
            let weight = fade[i * window / (overlap - 1)];
            *previous = *previous * (1.0 - weight) + next * weight;
        }
        output.extend_from_slice(&input[source + overlap..source + window]);
        input_position = source;
    }
    Some(output)
}

fn best_match(input: &[f32], tail: &[f32], expected: usize, start: usize, end: usize) -> usize {
    // Search the full 22 ms at a coarse resolution, then refine around the best phase.
    let coarse = search::<8, 8>(input, tail, expected, start, end);
    let around = |center: usize, radius: usize| {
        (
            center.saturating_sub(radius).max(start),
            (center + radius).min(end),
        )
    };
    let (a, b) = around(coarse, 7);
    let refined = search::<2, 2>(input, tail, coarse, a, b);
    let (a, b) = around(refined, 1);
    search::<1, 1>(input, tail, refined, a, b)
}

fn search<const CANDIDATE_STEP: usize, const SAMPLE_STEP: usize>(
    input: &[f32],
    tail: &[f32],
    center: usize,
    start: usize,
    end: usize,
) -> usize {
    let score = |offset| {
        let (mut dot, mut energy) = (0.0, 0.0);
        for (&a, &b) in tail
            .iter()
            .zip(&input[offset..][..tail.len()])
            .step_by(SAMPLE_STEP)
        {
            dot += a * b;
            energy += b * b;
        }
        dot / (energy + 1e-12_f32).sqrt()
    };
    let mut best = center;
    let mut best_score = score(center);
    for offset in (start..=end).step_by(CANDIDATE_STEP) {
        let candidate = score(offset);
        if candidate > best_score {
            best = offset;
            best_score = candidate;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const RATE: u32 = 24_000;

    pub(crate) fn tone(len: usize, hz: f32, harmonics: bool) -> Vec<f32> {
        (0..len)
            .map(|i| {
                let phase = 2.0 * PI * i as f32 * hz / RATE as f32;
                0.45 * phase.sin()
                    + if harmonics {
                        0.22 * (2.0 * phase).sin()
                    } else {
                        0.0
                    }
            })
            .collect()
    }

    fn fundamental(samples: &[f32]) -> u32 {
        let slice = &samples[4800..24_000];
        (190..=250)
            .max_by(|&a, &b| {
                let power = |hz| {
                    let (cosine, sine) =
                        slice.iter().enumerate().fold((0.0, 0.0), |(x, y), (i, s)| {
                            let (sin, cos) =
                                (2.0 * PI * i as f32 * hz as f32 / RATE as f32).sin_cos();
                            (x + s * cos, y + s * sin)
                        });
                    cosine * cosine + sine * sine
                };
                power(a).total_cmp(&power(b))
            })
            .unwrap()
    }

    #[test]
    fn preserves_duration_and_pitch_for_sine_and_harmonics() {
        for harmonics in [false, true] {
            let source = tone(2 * RATE as usize, 220.0, harmonics);
            let before = fundamental(&source);
            for speed in [0.92, 0.88] {
                let stretched = stretch(&source, RATE, speed).unwrap();
                let expected = source.len() as f32 / speed;
                assert!((stretched.len() as f32 / expected - 1.0).abs() < 0.03);
                assert!(stretched.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
                let after = fundamental(&stretched);
                println!("harmonics={harmonics} speed={speed}: {before} Hz -> {after} Hz");
                assert!((after as f32 / before as f32 - 1.0).abs() < 0.03);
            }
        }
    }
}

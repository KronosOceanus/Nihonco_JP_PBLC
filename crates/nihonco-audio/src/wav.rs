//! PCM16 WAV encode/decode, peak normalization, 10ms anti-pop edge fades,
//! and windowed-sinc (Lanczos-3) 16kHz resampling.

use std::f64::consts::PI;

use nihonco_core::{CoreError, CoreResult};

/// Decoded mono float32 audio in `[-1.0, 1.0]`.
#[derive(Debug, Clone)]
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub channels: u16,
    /// Mono float32 samples (multi-channel WAVs are averaged down to mono).
    pub samples: Vec<f32>,
}

/// Parses a PCM16 (format 1) or IEEE Float32 (format 3) WAV byte buffer into mono f32 samples.
pub fn decode_wav(bytes: &[u8]) -> CoreResult<DecodedAudio> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(CoreError::Audio("invalid WAV header (missing RIFF/WAVE)".into()));
    }

    let mut pos = 12usize;
    let mut audio_format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size =
            u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]])
                as usize;
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(chunk_size).min(bytes.len());

        if chunk_id == b"fmt " && body_end >= body_start + 16 {
            audio_format = Some(u16::from_le_bytes([bytes[body_start], bytes[body_start + 1]]));
            channels = Some(u16::from_le_bytes([
                bytes[body_start + 2],
                bytes[body_start + 3],
            ]));
            sample_rate = Some(u32::from_le_bytes([
                bytes[body_start + 4],
                bytes[body_start + 5],
                bytes[body_start + 6],
                bytes[body_start + 7],
            ]));
            bits_per_sample = Some(u16::from_le_bytes([
                bytes[body_start + 14],
                bytes[body_start + 15],
            ]));
        } else if chunk_id == b"data" {
            data_slice = Some(&bytes[body_start..body_end]);
        }

        // RIFF chunks are word-aligned (padded by 1 byte if chunk_size is odd).
        pos = body_start.saturating_add(chunk_size + (chunk_size % 2));
    }

    let fmt = audio_format.ok_or_else(|| CoreError::Audio("WAV missing fmt chunk".into()))?;
    let ch = channels
        .filter(|&c| c > 0)
        .ok_or_else(|| CoreError::Audio("WAV invalid channel count".into()))?;
    let sr = sample_rate
        .filter(|&r| r > 0)
        .ok_or_else(|| CoreError::Audio("WAV invalid sample rate".into()))?;
    let bps = bits_per_sample.ok_or_else(|| CoreError::Audio("WAV missing bit depth".into()))?;
    let data = data_slice.ok_or_else(|| CoreError::Audio("WAV missing data chunk".into()))?;

    let mut mono = Vec::new();
    match (fmt, bps) {
        (1, 16) => {
            let frame_bytes = 2 * ch as usize;
            mono.reserve(data.len() / frame_bytes);
            for frame in data.chunks_exact(frame_bytes) {
                let mut acc = 0.0_f32;
                for c in 0..ch as usize {
                    let s = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]);
                    acc += s as f32 / 32768.0;
                }
                mono.push((acc / ch as f32).clamp(-1.0, 1.0));
            }
        }
        (3, 32) => {
            let frame_bytes = 4 * ch as usize;
            mono.reserve(data.len() / frame_bytes);
            for frame in data.chunks_exact(frame_bytes) {
                let mut acc = 0.0_f32;
                for c in 0..ch as usize {
                    let s = f32::from_le_bytes([
                        frame[c * 4],
                        frame[c * 4 + 1],
                        frame[c * 4 + 2],
                        frame[c * 4 + 3],
                    ]);
                    acc += s;
                }
                mono.push((acc / ch as f32).clamp(-1.0, 1.0));
            }
        }
        _ => {
            return Err(CoreError::Audio(format!(
                "unsupported WAV format={fmt}, bits_per_sample={bps} (expected PCM16 or Float32)"
            )));
        }
    }

    Ok(DecodedAudio {
        sample_rate: sr,
        channels: ch,
        samples: mono,
    })
}

/// Encodes mono f32 samples in `[-1.0, 1.0]` into a standard PCM16 mono WAV byte stream.
pub fn encode_wav_pcm16(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);

    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk length
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    buf.extend_from_slice(&1u16.to_le_bytes()); // Mono
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // Byte rate
    buf.extend_from_slice(&2u16.to_le_bytes()); // Block align
    buf.extend_from_slice(&16u16.to_le_bytes()); // Bits per sample
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());

    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let pcm = if clamped <= -1.0 {
            i16::MIN
        } else {
            (clamped * 32767.0).round() as i16
        };
        buf.extend_from_slice(&pcm.to_le_bytes());
    }
    buf
}

/// Peak-normalizes samples to `target_peak` (e.g. `0.95`).
/// Signals below `min_peak` (`1e-4`) are treated as silence and left untouched to avoid boosting noise.
pub fn peak_normalize(samples: &mut [f32], target_peak: f32) {
    let peak = sample_peak(samples);
    normalize_with_peak(samples, target_peak, peak);
}

pub(crate) fn sample_peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()))
}

fn normalize_with_peak(samples: &mut [f32], target_peak: f32, max_abs: f32) {
    let target = target_peak.clamp(0.01, 0.999);
    if max_abs < 1e-4 {
        return;
    }
    let gain = target / max_abs;
    for s in samples.iter_mut() {
        *s = (*s * gain).clamp(-1.0, 1.0);
    }
}

/// High-quality windowed-sinc (Lanczos-3) resampler for converting TTS/mic audio to 16kHz ASR input.
pub fn resample_mono(samples: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    let mut converter = StreamingResampler::new(from_rate, to_rate);
    let mut output = Vec::new();
    converter.process(samples, &mut output);
    converter.finish(&mut output);
    output
}

/// Lanczos-3 interpolation anchored to the absolute output index. Delay each
/// output until its right-hand taps arrive, extending the edge only at EOF.
pub struct StreamingResampler {
    from: u32,
    to: u32,
    base: u64,
    next: u64,
    history: Vec<f32>,
}

impl StreamingResampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        Self {
            from: from_rate,
            to: to_rate,
            base: 0,
            next: 0,
            history: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.base = 0;
        self.next = 0;
        self.history.clear();
    }

    pub fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        if self.from == 0 || self.to == 0 {
            return;
        }
        if self.from == self.to {
            output.extend_from_slice(input);
            return;
        }
        self.history.extend_from_slice(input);
        self.emit(output, false);
    }

    pub fn finish(&mut self, output: &mut Vec<f32>) {
        if !self.history.is_empty() {
            self.emit(output, true);
        }
        self.reset();
    }

    fn emit(&mut self, output: &mut Vec<f32>, finish: bool) {
        let end = self.base + self.history.len() as u64;
        if end == 0 {
            return;
        }
        let ratio = self.to as f64 / self.from as f64;
        let scale = ratio.min(1.0);
        let support = 3.0 / scale;
        let count = (end as f64 * ratio).round().max(1.0) as u64;
        while self.next < count {
            let pos = (self.next as f64 + 0.5) / ratio - 0.5;
            let right = (pos + support).ceil() as i64;
            if !finish && right >= end as i64 {
                break;
            }
            let mut acc = 0.0;
            let mut weights = 0.0;
            for j in (pos - support).floor() as i64..=right {
                let idx = j.clamp(0, end as i64 - 1) as u64 - self.base;
                let w = lanczos_kernel((pos - j as f64) * scale, 3.0);
                acc += self.history[idx as usize] as f64 * w;
                weights += w;
            }
            output.push(if weights.abs() > 1e-12 {
                ((acc / weights) as f32).clamp(-1.0, 1.0)
            } else {
                0.0
            });
            self.next += 1;
        }
        let keep = (((self.next as f64 + 0.5) / ratio - 0.5 - support)
            .floor()
            .max(0.0) as u64)
            .min(end);
        self.history.drain(..(keep - self.base) as usize);
        self.base = keep;
    }
}

#[inline]
fn lanczos_kernel(x: f64, a: f64) -> f64 {
    let ax = x.abs();
    if ax < 1e-12 {
        1.0
    } else if ax >= a {
        0.0
    } else {
        let pix = PI * ax;
        (pix.sin() / pix) * ((pix / a).sin() / (pix / a))
    }
}

/// Convenience helper: decodes a WAV buffer and resamples it to 16kHz mono float32 for Whisper ASR.
pub fn wav_to_16k_f32(wav_bytes: &[u8]) -> CoreResult<Vec<f32>> {
    let decoded = decode_wav(wav_bytes)?;
    Ok(resample_mono(&decoded.samples, decoded.sample_rate, 16_000))
}

/// Trims low-level trailing breath/silence noise below `threshold` (e.g. `0.015`) while keeping
/// a short `keep_tail_ms` safety margin and preserving at least `min_duration_ms` of audio.
/// Must run BEFORE peak normalization so weak breath noise is removed rather than amplified.
pub fn trim_trailing_breath_noise(
    samples: &mut Vec<f32>,
    sample_rate: u32,
    threshold: f32,
    keep_tail_ms: f32,
    min_duration_ms: f32,
) {
    if samples.is_empty() || sample_rate == 0 {
        return;
    }
    let Some(last_loud) = samples.iter().rposition(|&s| s.abs() >= threshold) else {
        return;
    };
    let keep_tail_samples = ((sample_rate as f32 * keep_tail_ms / 1000.0).round() as usize).max(1);
    let min_samples = ((sample_rate as f32 * min_duration_ms / 1000.0).round() as usize).min(samples.len());
    let target_len = (last_loud + 1 + keep_tail_samples).max(min_samples).min(samples.len());
    samples.truncate(target_len);
}

/// Applies raised-cosine fade-in (`fade_in_ms`) and fade-out (`fade_out_ms`) independently.
pub fn apply_asymmetric_edge_fade(
    samples: &mut [f32],
    sample_rate: u32,
    fade_in_ms: f32,
    fade_out_ms: f32,
) {
    if samples.is_empty() || sample_rate == 0 {
        return;
    }
    let len = samples.len();
    if fade_in_ms > 0.0 {
        let fade_in = ((sample_rate as f32 * fade_in_ms / 1000.0).round() as usize).min(len / 2);
        for (i, sample) in samples.iter_mut().take(fade_in).enumerate() {
            let t = i as f32 / fade_in as f32;
            let gain = 0.5 * (1.0 - (std::f32::consts::PI * t).cos());
            *sample *= gain;
        }
    }
    if fade_out_ms > 0.0 {
        let fade_out = ((sample_rate as f32 * fade_out_ms / 1000.0).round() as usize).min(len / 2);
        for i in 0..fade_out {
            let t = i as f32 / fade_out as f32;
            let gain = 0.5 * (1.0 - (std::f32::consts::PI * t).cos());
            samples[len - 1 - i] *= gain;
        }
    }
}

/// Post-processes synthesized TTS WAV audio:
/// 1. Trims weak trailing breath noise (`< 0.015`) BEFORE peak normalization so breath tails are not amplified.
/// 2. Peak-normalizes to `0.92`.
/// 3. Applies 10ms anti-pop fade-in and smooth 45ms raised-cosine tail fade-out (sample 05 clean ending).
pub fn postprocess_tts_wav(wav_bytes: &[u8]) -> CoreResult<Vec<u8>> {
    Ok(finalize_tts_pcm(decode_wav(wav_bytes)?, None))
}

pub(crate) fn finalize_tts_pcm(mut decoded: DecodedAudio, reference_peak: Option<f32>) -> Vec<u8> {
    trim_trailing_breath_noise(&mut decoded.samples, decoded.sample_rate, 0.015, 25.0, 120.0);
    if let Some(peak) = reference_peak {
        normalize_with_peak(&mut decoded.samples, 0.92, peak);
    } else {
        peak_normalize(&mut decoded.samples, 0.92);
    }
    apply_asymmetric_edge_fade(&mut decoded.samples, decoded.sample_rate, 10.0, 45.0);
    encode_wav_pcm16(&decoded.samples, decoded.sample_rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_resampling_matches_whole_sine() {
        for rate in [16_000, 44_100, 48_000] {
            let input: Vec<_> = (0..rate)
                .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin())
                .collect();
            let reference = resample_mono(&input, rate, 16_000);
            let mut converter = StreamingResampler::new(rate, 16_000);
            let mut out = Vec::new();
            for chunk in input.chunks(127) {
                converter.process(chunk, &mut out);
            }
            converter.finish(&mut out);
            assert_eq!(out.len(), 16_000);
            assert_eq!(out, reference);
        }
    }

    #[test]
    fn roundtrip_encode_decode_normalize_fade() {
        let sr = 24_000u32;
        let len = (sr / 2) as usize; // 500ms
        let mut raw = Vec::with_capacity(len);
        for i in 0..len {
            let t = i as f32 / sr as f32;
            raw.push((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.2);
        }

        let wav = encode_wav_pcm16(&raw, sr);
        let processed = postprocess_tts_wav(&wav).expect("postprocess should succeed");
        let decoded = decode_wav(&processed).expect("decode should succeed");

        assert_eq!(decoded.sample_rate, sr);
        assert_eq!(decoded.samples.len(), len);
        // Peak should be close to 0.92
        let peak = decoded
            .samples
            .iter()
            .fold(0.0_f32, |acc, &s| acc.max(s.abs()));
        assert!((peak - 0.92).abs() < 0.03, "unexpected peak={peak}");
        // First & last samples should be faded to ~0
        assert!(decoded.samples[0].abs() < 0.01);
        assert!(decoded.samples[len - 1].abs() < 0.01);
    }

    #[test]
    fn postprocess_preserves_ten_and_forty_five_ms_envelope() {
        let input = encode_wav_pcm16(&[0.5; 200], 1000);
        let wav = postprocess_tts_wav(&input).unwrap();
        let samples = decode_wav(&wav).unwrap().samples;
        assert_eq!(samples.len(), 200);
        for (index, &sample) in samples.iter().enumerate() {
            let phase = (index as f32 / 10.0).min((199 - index) as f32 / 45.0).min(1.0);
            let expected = 0.46 * (1.0 - (std::f32::consts::PI * phase).cos());
            assert!((sample - expected).abs() < 0.0001, "sample {index}: {sample}");
        }
    }

    #[test]
    fn resample_24k_to_16k_preserves_duration_and_frequency() {
        let from_sr = 24_000u32;
        let to_sr = 16_000u32;
        let samples: Vec<f32> = (0..from_sr)
            .map(|i| (2.0 * std::f32::consts::PI * 500.0 * i as f32 / from_sr as f32).sin())
            .collect();
        let resampled = resample_mono(&samples, from_sr, to_sr);
        assert_eq!(resampled.len(), to_sr as usize);
        let max_abs = resampled.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()));
        assert!(max_abs > 0.95 && max_abs <= 1.0, "max_abs={max_abs}");
    }
}

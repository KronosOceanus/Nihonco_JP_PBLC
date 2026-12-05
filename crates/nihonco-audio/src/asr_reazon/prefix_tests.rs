#![cfg(all(windows, target_arch = "x86_64"))]

use super::{AsrEngine, AsrOptions, ReazonModelVariant, ReazonSpeechEngine, SAMPLE_RATE};
use nihonco_core::assets::SHERPA_RUNTIME_DIR;
use std::{env, fs, path::PathBuf};

#[test]
#[ignore = "requires installed int8, sherpa, Silero and official test_wavs (2.wav and 3.wav)"]
fn preserves_distinct_prefix_and_suffix_and_rejects_noise() {
    let env_path = |name: &str| PathBuf::from(env::var_os(name).expect(name));
    let models = env_path("NIHONCO_REAZON_SMOKE_MODELS");
    let vad = env_path("NIHONCO_REAZON_SMOKE_VAD");
    let fixture = env_path("NIHONCO_REAZON_SMOKE_WAV");
    let read_clip = |name: &str| {
        let path = fixture.parent().unwrap().join(name);
        let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        crate::wav::wav_to_16k_f32(&bytes).unwrap()
    };
    let prefix = read_clip("3.wav");
    let suffix = read_clip("2.wav");
    let engine = ReazonSpeechEngine::new(
        &models.join("reazonspeech-ja-int8"),
        &models.join(SHERPA_RUNTIME_DIR),
        ReazonModelVariant::Int8,
        Some(&vad),
    )
    .unwrap();
    assert!(
        engine.session.lock().unwrap().vad.is_some(),
        "Silero required"
    );
    let decode = |audio: &[f32]| engine.transcribe(audio, &AsrOptions::default()).unwrap();

    for (gain, lead_samples, click_at, click_width) in [
        (1.0_f32, 0, 0, 0),
        (0.04, 0, 0, 0),
        (0.012, 0, 0, 0),
        (0.012, 0, 4_000, 1),
        (0.012, 8_000, 1_000, 2),
        (0.012, 8_000, 1_000, 16), // 1 ms click before speech
    ] {
        let mut audio = vec![0.0; lead_samples];
        audio.extend(prefix.iter().map(|sample| sample * gain));
        audio[click_at..click_at + click_width].fill(0.25);
        audio.resize(audio.len() + SAMPLE_RATE as usize / 2, 0.0);
        audio.extend_from_slice(&suffix);
        let text = decode(&audio).text;
        let mut remaining = text.as_str();
        for marker in ["ヤンバルクイナ", "おじいさん", "たかったのです"] {
            assert_eq!(
                text.matches(marker).count(),
                1,
                "gain={gain}, click={click_width}: {text}"
            );
            remaining = remaining
                .split_once(marker)
                .unwrap_or_else(|| panic!("out of order at {marker}, gain={gain}: {text}"))
                .1;
        }
    }

    // Fixed-seed broadband noise makes the waveform identical on every run.
    let mut state = 42_u32;
    let noise: Vec<_> = (0..2 * SAMPLE_RATE)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((state >> 16) as f32 / 32768.0 - 1.0) * 0.012
        })
        .collect();
    let mut interrupted = noise.clone();
    interrupted[14_400..17_600].fill(0.0); // 200 ms of silence between two noise runs.
    for audio in [&noise[..], &interrupted[..], &vec![0.0; noise.len()][..]] {
        let result = decode(audio);
        assert!(
            result.text.is_empty() && result.segments.is_empty(),
            "{result:?}"
        );
    }

    // The reference speaker reads in kana. The recognizer also emits these kanji spellings.
    let normalize_suffix = |text: String| {
        text.replace("早く", "はやく")
            .replace('男', "おとこ")
            .replace('話', "はなし")
            .replace('聞', "き")
    };
    let clean = normalize_suffix(decode(&suffix).text);
    assert!(
        clean.contains("おじいさん") && clean.ends_with("たかったのです"),
        "{clean}"
    );
    let mut prefixed = noise;
    prefixed.extend_from_slice(&suffix);
    assert_eq!(normalize_suffix(decode(&prefixed).text), clean);

    for with_quiet_voice in [false, true] {
        let mut mixed = vec![0.0; 3 * SAMPLE_RATE as usize];
        mixed.extend(prefix.iter().map(|sample| {
            if with_quiet_voice {
                sample * 0.012
            } else {
                0.0
            }
        }));
        mixed.resize(mixed.len() + SAMPLE_RATE as usize / 2, 0.0);
        mixed.extend_from_slice(&suffix);
        add_modulated_fan(&mut mixed);
        let result = decode(&mixed);
        assert!(
            result.segments.iter().all(|s| s.start_ms >= 3_000),
            "fan-only lead: {result:?}"
        );
        assert!(result.text.contains("おじいさん"), "{result:?}");
        if !with_quiet_voice {
            assert_eq!(normalize_suffix(result.text), clean);
        }
    }
}

// A low-frequency motor and its harmonic plus filtered airflow, with periodic speed changes.
fn add_modulated_fan(audio: &mut [f32]) {
    let mut state = 127u32;
    let mut recent = [0.0; 20];
    let mut fan = Vec::with_capacity(audio.len());
    for i in 0..audio.len() {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let white = ((state >> 16) as f32 / 32768.0 - 1.0) * 3.0_f32.sqrt();
        recent[i % 20] = white;
        let phase = std::f32::consts::TAU * i as f32 / SAMPLE_RATE as f32;
        let motor = (83.0 * phase).sin() + 0.3 * (166.0 * phase).sin();
        let airflow = recent.iter().sum::<f32>() / 20.0;
        let envelope = 0.15 + 0.85 * (0.5 + 0.5 * (0.76 * phase).sin()).powf(1.8);
        fan.push((0.45 * motor + 1.2 * airflow + 0.09 * white) * envelope);
    }
    let peak = fan
        .iter()
        .fold(0.0_f32, |max, sample| max.max(sample.abs()));
    for (sample, noise) in audio.iter_mut().zip(fan) {
        *sample += noise * 0.01 / peak;
    }
}

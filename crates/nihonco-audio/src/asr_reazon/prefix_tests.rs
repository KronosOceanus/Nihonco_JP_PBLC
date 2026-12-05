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

    for gain in [1.0_f32, 0.04, 0.012] {
        let mut audio: Vec<_> = prefix.iter().map(|sample| sample * gain).collect();
        audio.resize(audio.len() + SAMPLE_RATE as usize / 2, 0.0);
        audio.extend_from_slice(&suffix);
        let text = decode(&audio).text;
        let mut remaining = text.as_str();
        for marker in ["ヤンバルクイナ", "おじいさん", "たかったのです"] {
            assert_eq!(text.matches(marker).count(), 1, "gain={gain}: {text}");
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
    for audio in [&noise[..], &vec![0.0; noise.len()][..]] {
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
}

//! Track B M1/M2 Real Hardware Benchmark CLI:
//! - Synthesizes real Japanese speech using `voicevox_core` 0.16 (`15.vvm` 小夜/SAYO),
//!   measures short & normal utterance latency AND Windows RSS Working Set / Private memory
//!   before load, after load, and after `unload_idle()`.
//! - Runs `whisper.cpp` dynamic backend (`vulkan` | `cuda` | `cpu`) on that real Japanese audio
//!   using `ggml-small-q5_1.bin` and prints exact device name + cold/warm ms latencies.
//! - Verifies `lindera` external IPADIC tokenization & kanji-level furigana on the recognized text.
//!
//! Usage:
//!   cargo run --release -p nihonco-audio --example m1_bench -- --mode tts
//!   cargo run --release -p nihonco-audio --example m1_bench -- --mode asr --backend vulkan
//!   cargo run --release -p nihonco-audio --example m1_bench -- --mode asr --backend cuda
//!   cargo run --release -p nihonco-audio --example m1_bench -- --mode asr --backend cpu

use std::path::{Path, PathBuf};
use std::time::Instant;

use nihonco_audio::asr_whisper::{WhisperConfig, WhisperDynamicEngine};
use nihonco_audio::tokenizer::LinderaTokenizer;
use nihonco_audio::tts_voicevox::{VoicevoxConfig, VoicevoxCoreEngine};
use nihonco_audio::wav;
use nihonco_core::dto::{AsrBackendPreference, AsrOptions, TtsRequest};
use nihonco_core::traits::{AsrEngine, Tokenizer, TtsEngine};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = arg_value(&args, "--mode").unwrap_or("all");
    let backend = arg_value(&args, "--backend").unwrap_or("vulkan");

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dev_runtime = repo_root.join(".dev-runtime");
    let wav_fixture = dev_runtime.join("m1_sayo_sample.wav");

    if mode == "tts" || mode == "all" {
        run_tts_and_tokenizer(&dev_runtime, &wav_fixture);
    }
    if mode == "asr" || mode == "all" {
        run_asr(&dev_runtime, &wav_fixture, backend);
    }
}

fn run_tts_and_tokenizer(dev_runtime: &Path, wav_out: &Path) {
    println!("=== [1] VOICEVOX Core 0.16 (15.vvm 小夜/SAYO) ===");
    println!("  mem (baseline) : {}", format_process_mem());
    let vv_root = dev_runtime.join("voicevox");
    let tts = VoicevoxCoreEngine::new(VoicevoxConfig::from_runtime_root(&vv_root))
        .expect("init voicevox_core");
    println!("  version        : {}", tts.core_version());
    println!(
        "  mem (init 0vvm): {} (loaded={} models)",
        format_process_mem(),
        tts.loaded_model_count()
    );

    let normal_req = TtsRequest {
        text: "こんにちは！今日も日本語を話しましょう。".to_string(),
        speaker_id: 46,
        speed_scale: Some(1.0),
        cloud_pitch_scale: None,
        pitch_scale: None,
        intonation_scale: None,
        volume_scale: None,
        emotion_hint: None,
        voice_override: None,
        expected_ruby: None,
        use_cache: false,
    };
    let short_req = TtsRequest {
        text: "こんにちは！".to_string(),
        speaker_id: 46,
        speed_scale: Some(1.0),
        cloud_pitch_scale: None,
        pitch_scale: None,
        intonation_scale: None,
        volume_scale: None,
        emotion_hint: None,
        voice_override: None,
        expected_ruby: None,
        use_cache: false,
    };

    let t0 = Instant::now();
    let wav_cold = tts.synthesize(&normal_req).expect("cold tts");
    let cold_ms = t0.elapsed().as_millis();

    let t1 = Instant::now();
    let wav_warm = tts.synthesize(&normal_req).expect("warm tts");
    let warm_ms = t1.elapsed().as_millis();

    let t2 = Instant::now();
    let wav_short = tts.synthesize(&short_req).expect("short tts");
    let short_ms = t2.elapsed().as_millis();

    let decoded = wav::decode_wav(&wav_warm).expect("decode normal wav");
    let decoded_short = wav::decode_wav(&wav_short).expect("decode short wav");
    let dur_s = decoded.samples.len() as f64 / decoded.sample_rate as f64;
    let short_dur_s = decoded_short.samples.len() as f64 / decoded_short.sample_rate as f64;
    std::fs::write(wav_out, &wav_warm).expect("save sample wav");

    println!(
        "  long text      : {} ({:.2}s, {} bytes, {}Hz)",
        normal_req.text,
        dur_s,
        wav_cold.len(),
        decoded.sample_rate
    );
    println!("  cold (incl vvm): {cold_ms} ms");
    println!("  warm (3.36s)   : {warm_ms} ms");
    println!(
        "  short ({:.2}s)  : {} ms ({})",
        short_dur_s, short_ms, short_req.text
    );
    println!(
        "  mem (1vvm load): {} (loaded={} models)",
        format_process_mem(),
        tts.loaded_model_count()
    );
    tts.unload_idle().expect("unload_idle");
    println!(
        "  mem (unloaded) : {} (loaded={} models)",
        format_process_mem(),
        tts.loaded_model_count()
    );

    println!("\n=== [2] Lindera External IPADIC Tokenizer ===");
    let t_tok0 = Instant::now();
    let tok = LinderaTokenizer::from_dir(dev_runtime.join("lindera-ipadic"))
        .expect("load external lindera-ipadic");
    let load_ms = t_tok0.elapsed().as_millis();
    let t_tok1 = Instant::now();
    let ruby = tok.furigana(&normal_req.text).expect("furigana");
    let furigana_us = t_tok1.elapsed().as_micros();
    println!("  mmap load      : {load_ms} ms");
    println!("  furigana time  : {furigana_us} us");
    println!("  mem (w/ mmap)  : {}", format_process_mem());
    println!("  ruby spans     : {ruby:?}");
}

fn run_asr(dev_runtime: &Path, wav_path: &Path, backend: &str) {
    println!("\n=== [3] Whisper.cpp Dynamic Backend ({backend}) ===");
    let wav_bytes = std::fs::read(wav_path).unwrap_or_else(|_| {
        panic!(
            "missing sample wav at {} (run --mode tts first)",
            wav_path.display()
        )
    });
    let pcm_16k = wav::wav_to_16k_f32(&wav_bytes).expect("resample wav to 16kHz");

    let model_path = PathBuf::from(r"C:\nihonco\.whisper\models\ggml-small-q5_1.bin");
    let (runtime_dir, pref) = match backend {
        "vulkan" => (
            dev_runtime.join("whisper/vulkan"),
            AsrBackendPreference::Vulkan,
        ),
        "cuda" => (
            PathBuf::from(r"C:\nihonco\.electron-data\asr\cuda-12.4"),
            AsrBackendPreference::Cuda,
        ),
        "cpu" => (
            dev_runtime.join("whisper/vulkan"),
            AsrBackendPreference::Cpu,
        ),
        other => panic!("unknown --backend '{other}', expected vulkan|cuda|cpu"),
    };

    let t_load = Instant::now();
    let engine = WhisperDynamicEngine::new(WhisperConfig {
        runtime_dir,
        model_path,
        backend_preference: pref,
        n_threads: 0,
        flash_attn: true,
    })
    .expect("init WhisperDynamicEngine");
    let load_ms = t_load.elapsed().as_millis();

    println!("  whisper version: {}", engine.whisper_version());
    println!("  devices found  :");
    for d in engine.discovered_devices() {
        println!(
            "    - {} | {} | kind={:?} | discrete={} | gpu_idx={:?} | vram={} MiB",
            d.name,
            d.description,
            d.kind,
            d.is_discrete_gpu,
            d.whisper_gpu_index,
            d.total_vram_bytes / (1024 * 1024)
        );
    }
    let active = engine.active_backend();
    println!(
        "  active backend : {:?} | {} | discrete={} | fallback={:?}",
        active.kind, active.device_name, active.is_discrete_gpu, active.fallback_reason
    );
    println!("  model load     : {load_ms} ms");
    println!("  mem (loaded)   : {}", format_process_mem());

    let opts = AsrOptions {
        language: "ja".to_string(),
        initial_prompt: None,
        translate: false,
        study_mode: Default::default(),
    };

    let r1 = engine.transcribe(&pcm_16k, &opts).expect("run 1");
    let r2 = engine.transcribe(&pcm_16k, &opts).expect("run 2");
    let r3 = engine.transcribe(&pcm_16k, &opts).expect("run 3");

    println!("  run #1 (cold)  : {} ms -> {}", r1.elapsed_ms, r1.text);
    println!("  run #2 (warm)  : {} ms -> {}", r2.elapsed_ms, r2.text);
    println!("  run #3 (warm)  : {} ms -> {}", r3.elapsed_ms, r3.text);
}

fn arg_value<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == key).map(|w| w[1].as_str())
}

#[cfg(windows)]
fn format_process_mem() -> String {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            ppsmem_counters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> i32;
    }

    let mut counters = ProcessMemoryCountersEx {
        cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
        ..Default::default()
    };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    if ok != 0 {
        let ws_mb = counters.working_set_size as f64 / (1024.0 * 1024.0);
        let priv_mb = counters.private_usage as f64 / (1024.0 * 1024.0);
        format!("WorkingSet={ws_mb:.1} MiB, Private={priv_mb:.1} MiB")
    } else {
        "unavailable".to_string()
    }
}

#[cfg(not(windows))]
fn format_process_mem() -> String {
    "n/a".to_string()
}

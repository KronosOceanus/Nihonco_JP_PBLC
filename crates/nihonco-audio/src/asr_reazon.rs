//! Japanese offline Zipformer inference using the sherpa-onnx v1.12.29 C API.

use std::ffi::{c_char, CStr, CString};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use bzip2::read::BzDecoder;
use libloading::Library;
use nihonco_core::assets::{
    asr_archive_dir, asr_archive_is_installed, reazon_model_files, SHERPA_ONNX_VERSION,
};
use nihonco_core::dto::{
    AsrBackendInfo, AsrBackendKind, AsrOptions, AsrResult, AsrSegment, AssetKind,
    ReazonModelVariant,
};
use nihonco_core::traits::AsrEngine;
use nihonco_core::{CoreError, CoreResult};

const SAMPLE_RATE: i32 = 16_000;
const SAMPLES_PER_MS: usize = SAMPLE_RATE as usize / 1_000;
const MIN_AUDIO_SAMPLES: usize = 1_600;
const ENERGY_WINDOW: usize = 320;
const MIN_SPEECH_RMS: f32 = 0.001;
const TRIM_PADDING: usize = 1_920;
const PAUSE_MS: u32 = 260;
const PAUSE_CONTEXT_SAMPLES: usize = 120 * SAMPLES_PER_MS;
const MIN_SPEECH_WINDOWS: usize = 2;
const MIN_QUIET_WINDOWS: usize = 5;
const ZIPFORMER_FRAME_MS: u32 = 40;

// Layouts from include/sherpa-onnx/c-api/c-api.h in the v1.12.29
// win-x64-shared-MT-Release-no-tts release. Even unused models are inline in the ABI.
#[repr(C)]
struct FeatureConfig {
    sample_rate: i32,
    feature_dim: i32,
}

#[repr(C)]
struct TransducerConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    joiner: *const c_char,
}

// Paraformer, Nemo CTC, TDNN, Dolphin, Zipformer CTC, Wenet CTC, Omnilingual,
// MedASR and FireRed CTC each contain the same single `const char *model`.
#[repr(C)]
struct SingleModelConfig {
    model: *const c_char,
}

#[repr(C)]
struct WhisperConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    language: *const c_char,
    task: *const c_char,
    tail_paddings: i32,
    enable_token_timestamps: i32,
    enable_segment_timestamps: i32,
}

#[repr(C)]
struct SenseVoiceConfig {
    model: *const c_char,
    language: *const c_char,
    use_itn: i32,
}

#[repr(C)]
struct MoonshineConfig {
    preprocessor: *const c_char,
    encoder: *const c_char,
    uncached_decoder: *const c_char,
    cached_decoder: *const c_char,
    merged_decoder: *const c_char,
}

#[repr(C)]
struct FireRedConfig {
    encoder: *const c_char,
    decoder: *const c_char,
}

#[repr(C)]
struct CanaryConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    src_lang: *const c_char,
    tgt_lang: *const c_char,
    use_pnc: i32,
}

#[repr(C)]
struct FunAsrNanoConfig {
    encoder_adaptor: *const c_char,
    llm: *const c_char,
    embedding: *const c_char,
    tokenizer: *const c_char,
    system_prompt: *const c_char,
    user_prompt: *const c_char,
    max_new_tokens: i32,
    temperature: f32,
    top_p: f32,
    seed: i32,
    language: *const c_char,
    itn: i32,
    hotwords: *const c_char,
}

#[repr(C)]
struct OfflineModelConfig {
    transducer: TransducerConfig,
    paraformer: SingleModelConfig,
    nemo_ctc: SingleModelConfig,
    whisper: WhisperConfig,
    tdnn: SingleModelConfig,
    tokens: *const c_char,
    num_threads: i32,
    debug: i32,
    provider: *const c_char,
    model_type: *const c_char,
    modeling_unit: *const c_char,
    bpe_vocab: *const c_char,
    telespeech_ctc: *const c_char,
    sense_voice: SenseVoiceConfig,
    moonshine: MoonshineConfig,
    fire_red_asr: FireRedConfig,
    dolphin: SingleModelConfig,
    zipformer_ctc: SingleModelConfig,
    canary: CanaryConfig,
    wenet_ctc: SingleModelConfig,
    omnilingual: SingleModelConfig,
    medasr: SingleModelConfig,
    funasr_nano: FunAsrNanoConfig,
    fire_red_asr_ctc: SingleModelConfig,
}

#[repr(C)]
struct OfflineLmConfig {
    model: *const c_char,
    scale: f32,
}

#[repr(C)]
struct HomophoneReplacerConfig {
    dict_dir: *const c_char,
    lexicon: *const c_char,
    rule_fsts: *const c_char,
}

#[repr(C)]
struct OfflineRecognizerConfig {
    feat_config: FeatureConfig,
    model_config: OfflineModelConfig,
    lm_config: OfflineLmConfig,
    decoding_method: *const c_char,
    max_active_paths: i32,
    hotwords_file: *const c_char,
    hotwords_score: f32,
    rule_fsts: *const c_char,
    rule_fars: *const c_char,
    blank_penalty: f32,
    hr: HomophoneReplacerConfig,
}

#[repr(C)]
struct OfflineRecognizerResult {
    text: *const c_char,
    timestamps: *mut f32,
    count: i32,
    tokens: *const c_char,
    tokens_arr: *const *const c_char,
    json: *const c_char,
    lang: *const c_char,
    emotion: *const c_char,
    event: *const c_char,
    durations: *mut f32,
    ys_log_probs: *mut f32,
    segment_timestamps: *const f32,
    segment_durations: *const f32,
    segment_texts: *const c_char,
    segment_texts_arr: *const *const c_char,
    segment_count: i32,
}

enum OfflineRecognizer {}
enum OfflineStream {}

type Destroy<T> = unsafe extern "C" fn(*const T);

struct SherpaApi {
    create_recognizer:
        unsafe extern "C" fn(*const OfflineRecognizerConfig) -> *const OfflineRecognizer,
    destroy_recognizer: Destroy<OfflineRecognizer>,
    create_stream: unsafe extern "C" fn(*const OfflineRecognizer) -> *const OfflineStream,
    destroy_stream: Destroy<OfflineStream>,
    accept_waveform: unsafe extern "C" fn(*const OfflineStream, i32, *const f32, i32),
    decode_stream: unsafe extern "C" fn(*const OfflineRecognizer, *const OfflineStream),
    get_result: unsafe extern "C" fn(*const OfflineStream) -> *const OfflineRecognizerResult,
    destroy_result: Destroy<OfflineRecognizerResult>,
    // Drop the C API before its dependencies.
    _library: Library,
    _providers: Option<Library>,
    _onnxruntime: Library,
}

impl SherpaApi {
    fn load(dir: &Path) -> CoreResult<Self> {
        if !asr_archive_is_installed(AssetKind::SherpaOnnxRuntime, dir) {
            return Err(CoreError::Asr(
                "请在设置的资源中心下载 sherpa-onnx 运行库。".into(),
            ));
        }
        let onnxruntime = load_dll(&dir.join("onnxruntime.dll"))?;
        let providers = dir.join("onnxruntime_providers_shared.dll");
        let providers = providers
            .is_file()
            .then(|| load_dll(&providers))
            .transpose()?;
        let library = load_dll(&dir.join("sherpa-onnx-c-api.dll"))?;
        // SAFETY: Resolve the version function before using any version-specific ABI.
        unsafe {
            let version_fn: unsafe extern "C" fn() -> *const c_char =
                load_symbol(&library, b"SherpaOnnxGetVersionStr\0")?;
            let version = version_fn();
            if version.is_null()
                || CStr::from_ptr(version).to_bytes() != SHERPA_ONNX_VERSION.as_bytes()
            {
                return Err(CoreError::Asr(format!(
                    "sherpa-onnx 运行库版本不匹配，请在资源中心安装 v{SHERPA_ONNX_VERSION}。"
                )));
            }
            Ok(Self {
                create_recognizer: load_symbol(&library, b"SherpaOnnxCreateOfflineRecognizer\0")?,
                destroy_recognizer: load_symbol(&library, b"SherpaOnnxDestroyOfflineRecognizer\0")?,
                create_stream: load_symbol(&library, b"SherpaOnnxCreateOfflineStream\0")?,
                destroy_stream: load_symbol(&library, b"SherpaOnnxDestroyOfflineStream\0")?,
                accept_waveform: load_symbol(&library, b"SherpaOnnxAcceptWaveformOffline\0")?,
                decode_stream: load_symbol(&library, b"SherpaOnnxDecodeOfflineStream\0")?,
                get_result: load_symbol(&library, b"SherpaOnnxGetOfflineStreamResult\0")?,
                destroy_result: load_symbol(
                    &library,
                    b"SherpaOnnxDestroyOfflineRecognizerResult\0",
                )?,
                _library: library,
                _providers: providers,
                _onnxruntime: onnxruntime,
            })
        }
    }
}

unsafe fn load_symbol<T: Copy>(library: &Library, name: &[u8]) -> CoreResult<T> {
    Ok(*library.get(name).map_err(|error| {
        CoreError::Asr(format!(
            "sherpa-onnx 缺少入口 {}: {error}",
            String::from_utf8_lossy(&name[..name.len() - 1])
        ))
    })?)
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn load_dll(path: &Path) -> CoreResult<Library> {
    use libloading::os::windows::{
        Library as WindowsLibrary, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    let path = std::path::absolute(path)?;
    // SAFETY: The DLLs are installed from the verified release. Resolve dependencies from
    // the same directory and System32 using per-load flags.
    unsafe {
        WindowsLibrary::load_with_flags(
            &path,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map(Library::from)
    .map_err(|error| {
        CoreError::Asr(format!(
            "无法加载 {}: {error}。请在资源中心检查运行库。",
            path.display()
        ))
    })
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn load_dll(_path: &Path) -> CoreResult<Library> {
    Err(CoreError::Asr(
        "ReazonSpeech 本地运行库适用于 Windows x64。".into(),
    ))
}

struct Handle<T> {
    ptr: NonNull<T>,
    destroy: Destroy<T>,
}

impl<T> Handle<T> {
    fn new(ptr: *const T, destroy: Destroy<T>, error: &str) -> CoreResult<Self> {
        let ptr = NonNull::new(ptr.cast_mut()).ok_or_else(|| CoreError::Asr(error.into()))?;
        Ok(Self { ptr, destroy })
    }
}

impl<T> Drop for Handle<T> {
    fn drop(&mut self) {
        // SAFETY: Each handle uniquely owns a live object and is dropped before its DLL.
        unsafe { (self.destroy)(self.ptr.as_ptr()) }
    }
}

// SAFETY: The recognizer has no thread affinity. The mutex serializes C API access
// and every per-call stream/result is freed before releasing that mutex.
unsafe impl Send for Handle<OfflineRecognizer> {}

pub struct ReazonSpeechEngine {
    // The recognizer is destroyed before its DLLs are unloaded.
    recognizer: Mutex<Handle<OfflineRecognizer>>,
    api: SherpaApi,
    variant: ReazonModelVariant,
}

impl ReazonSpeechEngine {
    pub fn new(
        model_dir: &Path,
        runtime_dir: &Path,
        variant: ReazonModelVariant,
    ) -> CoreResult<Self> {
        let paths = reazon_model_files(model_dir, variant)
            .map_err(|error| CoreError::Asr(error.to_string()))?;
        let [encoder, decoder, joiner, tokens] = paths.each_ref().map(|path| {
            CString::new(
                path.to_str()
                    .ok_or_else(|| CoreError::Asr("ReazonSpeech 模型路径须使用 UTF-8".into()))?,
            )
            .map_err(|_| CoreError::Asr("ReazonSpeech 模型路径包含 NUL".into()))
        });
        let (encoder, decoder, joiner, tokens) = (encoder?, decoder?, joiner?, tokens?);
        let api = SherpaApi::load(runtime_dir)?;
        // SAFETY: The C defaults are null pointers and zero scalars. All strings stay alive
        // through recognizer creation, which copies them into native configuration strings.
        let mut config: OfflineRecognizerConfig = unsafe { std::mem::zeroed() };
        config.feat_config = FeatureConfig {
            sample_rate: SAMPLE_RATE,
            feature_dim: 80,
        };
        config.model_config.transducer = TransducerConfig {
            encoder: encoder.as_ptr(),
            decoder: decoder.as_ptr(),
            joiner: joiner.as_ptr(),
        };
        config.model_config.tokens = tokens.as_ptr();
        config.model_config.model_type = c"transducer".as_ptr();
        config.model_config.provider = c"cpu".as_ptr();
        config.model_config.num_threads =
            std::thread::available_parallelism().map_or(1, |n| n.get().min(4) as i32);
        config.decoding_method = c"greedy_search".as_ptr();
        let recognizer = Handle::new(
            unsafe { (api.create_recognizer)(&config) },
            api.destroy_recognizer,
            "无法初始化 ReazonSpeech 日语识别模型，请在资源中心检查安装。",
        )?;
        Ok(Self {
            recognizer: Mutex::new(recognizer),
            api,
            variant,
        })
    }
}

impl AsrEngine for ReazonSpeechEngine {
    fn active_backend(&self) -> AsrBackendInfo {
        AsrBackendInfo {
            kind: AsrBackendKind::Cpu,
            device_name: format!(
                "ReazonSpeech v2.1 ({} · sherpa-onnx CPU)",
                match self.variant {
                    ReazonModelVariant::Int8 => "int8",
                    ReazonModelVariant::Fp32 => "fp32",
                }
            ),
            is_discrete_gpu: false,
            fallback_reason: None,
        }
    }

    fn transcribe(&self, pcm_16k: &[f32], opts: &AsrOptions) -> CoreResult<AsrResult> {
        let language = opts.language.trim();
        if opts.translate || (!language.is_empty() && !language.eq_ignore_ascii_case("ja")) {
            return Err(CoreError::InvalidInput(
                "ReazonSpeech 仅支持日语语音转写。".into(),
            ));
        }
        if pcm_16k.is_empty() || pcm_16k.iter().any(|sample| !sample.is_finite()) {
            return Err(CoreError::InvalidInput(
                "ReazonSpeech 音频为空或含无效采样。".into(),
            ));
        }
        let mut result = AsrResult {
            text: String::new(),
            segments: Vec::new(),
            backend: self.active_backend(),
            elapsed_ms: 0,
        };
        let Some((offset, samples)) = trim_silence(pcm_16k) else {
            return Ok(result);
        };
        let count = i32::try_from(samples.len())
            .map_err(|_| CoreError::InvalidInput("ReazonSpeech 音频过长。".into()))?;
        let started = Instant::now();
        let recognizer = self
            .recognizer
            .lock()
            .map_err(|e| CoreError::Asr(e.to_string()))?;

        // SAFETY: The mutex guards all recognizer access. Handles keep their native
        // objects alive through decoding and the Rust samples live through accept_waveform.
        unsafe {
            let recognizer = recognizer.ptr.as_ptr();
            let stream = Handle::new(
                (self.api.create_stream)(recognizer),
                self.api.destroy_stream,
                "无法创建 ReazonSpeech 音频流。",
            )?;
            let stream_ptr = stream.ptr.as_ptr();
            (self.api.accept_waveform)(stream_ptr, SAMPLE_RATE, samples.as_ptr(), count);
            (self.api.decode_stream)(recognizer, stream_ptr);
            let native = Handle::new(
                (self.api.get_result)(stream_ptr),
                self.api.destroy_result,
                "无法读取 ReazonSpeech 识别结果。",
            )?;
            (result.text, result.segments) = read_result(native.ptr.as_ref(), offset, samples);
        }
        result.elapsed_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
        Ok(result)
    }
}

fn trim_silence(samples: &[f32]) -> Option<(usize, &[f32])> {
    if samples.len() < MIN_AUDIO_SAMPLES {
        return None;
    }
    let mut speech_windows = samples
        .chunks(ENERGY_WINDOW)
        .enumerate()
        .filter(|(_, window)| has_speech_energy(window));
    let (first, _) = speech_windows.next()?;
    let last = speech_windows.next_back().map_or(first, |(index, _)| index);
    let start = (first * ENERGY_WINDOW).saturating_sub(TRIM_PADDING);
    let end = ((last + 1) * ENERGY_WINDOW + TRIM_PADDING).min(samples.len());
    Some((start, &samples[start..end]))
}

fn has_speech_energy(window: &[f32]) -> bool {
    let energy = window.iter().map(|sample| sample * sample).sum::<f32>();
    energy >= MIN_SPEECH_RMS.powi(2) * window.len() as f32
}

fn has_acoustic_pause(samples: &[f32], left: usize, right: usize) -> bool {
    let start = left.saturating_sub(PAUSE_CONTEXT_SAMPLES);
    let end = (right + PAUSE_CONTEXT_SAMPLES).min(samples.len());
    let mut voiced_windows = 0;
    let mut quiet_windows = 0;
    let mut heard_speech = false;
    let mut heard_pause = false;
    let (windows, _) = samples[start..end].as_chunks::<ENERGY_WINDOW>();
    for (index, window) in windows.iter().enumerate() {
        if has_speech_energy(window) {
            voiced_windows += 1;
            quiet_windows = 0;
            if voiced_windows == MIN_SPEECH_WINDOWS {
                if heard_pause {
                    return true;
                }
                heard_speech = true;
            }
        } else {
            voiced_windows = 0;
            let window_start = start + index * ENERGY_WINDOW;
            // Only count the valley inside the token gap. Speech can extend
            // outside it because the timestamps mark token positions.
            if heard_speech && window_start >= left && window_start + ENERGY_WINDOW <= right {
                quiet_windows += 1;
                heard_pause |= quiet_windows >= MIN_QUIET_WINDOWS;
            }
        }
    }
    false
}

unsafe fn read_result(
    result: &OfflineRecognizerResult,
    offset: usize,
    samples: &[f32],
) -> (String, Vec<AsrSegment>) {
    if result.text.is_null() {
        return (String::new(), Vec::new());
    }
    let text = CStr::from_ptr(result.text)
        .to_string_lossy()
        .trim()
        .to_owned();
    if text.is_empty() {
        return (text, Vec::new());
    }
    let samples_per_ms = SAMPLES_PER_MS as u64;
    let start_ms = (offset as u64 / samples_per_ms).min(u32::MAX as u64) as u32;
    let end_ms =
        ((offset as u64 + samples.len() as u64) / samples_per_ms).min(u32::MAX as u64) as u32;
    let fallback = || {
        vec![AsrSegment {
            start_ms,
            end_ms,
            text: text.clone(),
        }]
    };
    let segments = if result.count > 0
        && !result.timestamps.is_null()
        && !result.tokens.is_null()
        && !result.tokens_arr.is_null()
    {
        let count = result.count as usize;
        let timestamps = std::slice::from_raw_parts(result.timestamps, count);
        let tokens = std::slice::from_raw_parts(result.tokens_arr, count);
        let tokens: Option<Vec<_>> = tokens
            .iter()
            .map(|&token| (!token.is_null()).then(|| CStr::from_ptr(token).to_bytes()))
            .collect();
        tokens
            .and_then(|tokens| {
                timed_segments(&text, &tokens, timestamps, start_ms, end_ms, samples)
            })
            .unwrap_or_else(fallback)
    } else {
        fallback()
    };
    (text, segments)
}

fn timed_segments(
    text: &str,
    tokens: &[&[u8]],
    timestamps: &[f32],
    offset_ms: u32,
    end_ms: u32,
    samples: &[f32],
) -> Option<Vec<AsrSegment>> {
    let mut times = Vec::with_capacity(timestamps.len());
    for &time in timestamps {
        if !time.is_finite() || time < 0.0 {
            return None;
        }
        let time = offset_ms
            .saturating_add((time * 1_000.0).round() as u32)
            .min(end_ms);
        if times.last().is_some_and(|&last| time < last) {
            return None;
        }
        times.push(time);
    }
    let mut segments = Vec::new();
    let mut start = 0;
    let mut joined = String::new();
    for (end, pair) in times.windows(2).enumerate() {
        if pair[1] - pair[0] >= PAUSE_MS
            && has_acoustic_pause(
                samples,
                (pair[0] - offset_ms) as usize * SAMPLES_PER_MS,
                (pair[1] - offset_ms) as usize * SAMPLES_PER_MS,
            )
        {
            let part = token_text(&tokens[start..=end])?;
            joined.push_str(&part);
            segments.push(AsrSegment {
                start_ms: times[start],
                end_ms: pair[0],
                text: part,
            });
            start = end + 1;
        }
    }
    let part = token_text(&tokens[start..])?;
    joined.push_str(&part);
    segments.push(AsrSegment {
        start_ms: times[start],
        end_ms: times.last()?.saturating_add(ZIPFORMER_FRAME_MS).min(end_ms),
        text: part,
    });
    // Some models apply text normalization after decoding. Keep the canonical text
    // when individual token pieces can't reproduce it.
    if joined.trim() != text {
        return None;
    }
    segments.retain(|segment| !segment.text.trim().is_empty());
    Some(segments)
}

fn token_text(tokens: &[&[u8]]) -> Option<String> {
    String::from_utf8(tokens.concat())
        .ok()
        .map(|text| text.replace('▁', " "))
}

/// Installs an already verified official archive in its managed directory.
/// Extraction only writes the selected regular files under a fresh staging directory.
pub fn install_archive(kind: AssetKind, archive: &Path, cancelled: &AtomicBool) -> CoreResult<()> {
    let dir_name =
        asr_archive_dir(kind).ok_or_else(|| CoreError::Asset("未知 ASR 压缩包".into()))?;
    let parent = archive
        .parent()
        .ok_or_else(|| CoreError::Asset("缺少 ASR 资源目录".into()))?;
    let target = parent.join(dir_name);
    if asr_archive_is_installed(kind, &target) {
        return Ok(());
    }

    let staging = tempfile::Builder::new()
        .prefix(".asr-install-")
        .tempdir_in(parent)?;
    let files = staging.path().join("files");
    fs::create_dir(&files)?;
    let file = File::open(archive)?;
    extract_archive(kind, BzDecoder::new(file), &files, cancelled)?;
    if !asr_archive_is_installed(kind, &files) {
        return Err(CoreError::Asset("ASR 压缩包缺少必需文件".into()));
    }
    check_install_cancelled(cancelled)?;
    let previous = staging.path().join("previous");
    let replacing = match fs::symlink_metadata(&target) {
        Ok(metadata) if metadata.file_type().is_dir() => {
            fs::rename(&target, &previous)?;
            true
        }
        Ok(_) => return Err(CoreError::Asset("ASR 安装路径不是普通目录".into())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if let Err(error) = fs::rename(files, &target) {
        if replacing {
            if let Err(restore) = fs::rename(previous, &target) {
                let backup = staging.keep();
                return Err(CoreError::Asset(format!(
                    "ASR 安装失败：{error}，恢复失败：{restore}。旧文件保留在 {}",
                    backup.display()
                )));
            }
        }
        return Err(error.into());
    }
    Ok(())
}

fn extract_archive(
    kind: AssetKind,
    reader: impl Read,
    output: &Path,
    cancelled: &AtomicBool,
) -> CoreResult<()> {
    let mut archive = tar::Archive::new(reader);
    let mut buffer = [0; 64 * 1024];
    for entry in archive.entries()? {
        check_install_cancelled(cancelled)?;
        let mut entry = entry?;
        let entry_type = entry.header().entry_type();
        let path = entry.path_bytes();
        let path = std::str::from_utf8(&path)
            .map_err(|_| CoreError::Asset("ASR 压缩包含无效路径".into()))?;
        if path.starts_with('/')
            || path.contains(['\\', ':', '\0'])
            || path.split('/').any(|p| p == "..")
        {
            return Err(CoreError::Asset(format!("ASR 压缩包含越界路径：{path}")));
        }
        if entry_type.is_dir() {
            continue;
        }
        if !entry_type.is_file() {
            return Err(CoreError::Asset(format!(
                "ASR 压缩包含链接或特殊文件：{path}"
            )));
        }
        let Some(name) = archive_filename(kind, path) else {
            continue;
        };
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .open(output.join(name))?;
        loop {
            check_install_cancelled(cancelled)?;
            let count = entry.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            file.write_all(&buffer[..count])?;
        }
        file.sync_all()?;
    }
    Ok(())
}

fn archive_filename(kind: AssetKind, path: &str) -> Option<&str> {
    match kind {
        AssetKind::SherpaOnnxRuntime => {
            let (root, path) = path.split_once('/')?;
            let name = path.strip_prefix("lib/")?;
            (Some(root) == asr_archive_dir(kind)
                && matches!(
                    name,
                    "sherpa-onnx-c-api.dll"
                        | "onnxruntime.dll"
                        | "onnxruntime_providers_shared.dll"
                ))
            .then_some(name)
        }
        _ => None,
    }
}

fn check_install_cancelled(cancelled: &AtomicBool) -> CoreResult<()> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(CoreError::Asset("ASR 安装已取消".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bzip2::write::BzEncoder;
    use bzip2::Compression;
    use nihonco_core::assets::SHERPA_RUNTIME_DIR;
    use tar::{Builder, EntryType, Header};

    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn pinned_abi_matches_windows_release_header() {
        use std::mem::{offset_of, size_of};

        assert_eq!(size_of::<FeatureConfig>(), 8);
        assert_eq!(size_of::<TransducerConfig>(), 24);
        assert_eq!(size_of::<OfflineModelConfig>(), 408);
        assert_eq!(offset_of!(OfflineModelConfig, tokens), 96);
        assert_eq!(offset_of!(OfflineModelConfig, provider), 112);
        assert_eq!(offset_of!(OfflineModelConfig, fire_red_asr_ctc), 400);
        assert_eq!(size_of::<OfflineRecognizerConfig>(), 512);
        assert_eq!(offset_of!(OfflineRecognizerConfig, model_config), 8);
        assert_eq!(offset_of!(OfflineRecognizerConfig, decoding_method), 432);
        assert_eq!(offset_of!(OfflineRecognizerConfig, hr), 488);
        assert_eq!(size_of::<OfflineRecognizerResult>(), 128);
        assert_eq!(offset_of!(OfflineRecognizerResult, timestamps), 8);
        assert_eq!(offset_of!(OfflineRecognizerResult, count), 16);
        assert_eq!(offset_of!(OfflineRecognizerResult, tokens), 24);
        assert_eq!(offset_of!(OfflineRecognizerResult, tokens_arr), 32);
        assert_eq!(offset_of!(OfflineRecognizerResult, segment_count), 120);
    }

    #[test]
    fn trims_short_speech_with_120ms_padding() {
        let mut pcm = vec![0.0001; 16_000];
        assert!(trim_silence(&[0.08; 320]).is_none());
        assert!(trim_silence(&pcm).is_none());
        pcm[4_800..6_400].fill(0.05);
        let (offset, trimmed) = trim_silence(&pcm).unwrap();
        assert_eq!(offset, 2_880);
        assert_eq!(trimmed, &pcm[2_880..8_320]);
    }

    #[test]
    fn segments_keep_the_recording_offset_and_exact_pause_threshold() {
        let tokens = ["読", "む", "話", "す"].map(str::as_bytes);
        let mut samples = vec![0.05; 780 * SAMPLES_PER_MS];
        samples[160 * SAMPLES_PER_MS..360 * SAMPLES_PER_MS].fill(0.0001);
        let segments = timed_segments(
            "読む話す",
            &tokens,
            &[0.04, 0.10, 0.36, 0.44],
            120,
            900,
            &samples,
        )
        .unwrap();
        assert_eq!(segments.len(), 2);
        assert_eq!(
            (
                segments[0].text.as_str(),
                segments[0].start_ms,
                segments[0].end_ms
            ),
            ("読む", 160, 220)
        );
        assert_eq!(
            (
                segments[1].text.as_str(),
                segments[1].start_ms,
                segments[1].end_ms
            ),
            ("話す", 480, 600)
        );
        assert!(timed_segments(
            "読む話す",
            &tokens,
            &[0.0, 0.04, f32::NAN, 0.08],
            0,
            100,
            &samples
        )
        .is_none());
    }

    #[test]
    fn leading_quiet_audio_does_not_split_a_word() {
        let tokens = ["気", "象", "庁"].map(str::as_bytes);
        let mut samples = vec![0.0001; 960 * SAMPLES_PER_MS];
        samples[500 * SAMPLES_PER_MS..].fill(0.05);
        let segments =
            timed_segments("気象庁", &tokens, &[0.0, 0.48, 0.68], 0, 960, &samples).unwrap();
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].text, "気象庁");
    }

    fn archive_bytes(entries: &[(&str, EntryType)]) -> Vec<u8> {
        let encoder = BzEncoder::new(Vec::new(), Compression::fast());
        let mut tar = Builder::new(encoder);
        for &(path, kind) in entries {
            let content: &[u8] = if kind.is_file() { b"fixture" } else { b"" };
            let mut header = Header::new_ustar();
            header.set_entry_type(kind);
            header.set_size(content.len() as u64);
            // Write the raw name to permit malicious paths as test fixtures.
            assert!(path.len() < 100);
            header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
            if kind.is_symlink() || kind.is_hard_link() {
                header.set_link_name("file").unwrap();
            }
            header.set_cksum();
            tar.append(&header, content).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn tar_bz2_installs_only_runtime_lib_dlls() {
        let directory = tempfile::tempdir().unwrap();
        let archive = directory.path().join("runtime.tar.bz2");
        let members = [
            "bin/onnxruntime.dll",
            "lib/onnxruntime.dll",
            "lib/sherpa-onnx-c-api.dll",
            "lib/onnxruntime_providers_shared.dll",
            "lib/sherpa-onnx-cxx-api.dll",
            "lib/cargs.dll",
        ]
        .map(|name| format!("{SHERPA_RUNTIME_DIR}/{name}"));
        let entries = members
            .each_ref()
            .map(|name| (name.as_str(), EntryType::Regular));
        fs::write(&archive, archive_bytes(&entries)).unwrap();
        install_archive(
            AssetKind::SherpaOnnxRuntime,
            &archive,
            &AtomicBool::new(false),
        )
        .unwrap();
        let target = directory.path().join(SHERPA_RUNTIME_DIR);
        assert!(asr_archive_is_installed(
            AssetKind::SherpaOnnxRuntime,
            &target
        ));
        assert!(target.join("onnxruntime_providers_shared.dll").is_file());
        assert_eq!(fs::read_dir(target).unwrap().count(), 3);
    }

    #[test]
    fn tar_bz2_rejects_unsafe_entries_even_after_valid_files() {
        let directory = tempfile::tempdir().unwrap();
        let archive = directory.path().join("runtime.tar.bz2");
        let dll = format!("{SHERPA_RUNTIME_DIR}/lib/onnxruntime.dll");
        let cancelled = AtomicBool::new(false);
        for (unsafe_path, entry_type) in [
            ("../outside", EntryType::Regular),
            ("/absolute", EntryType::Regular),
            ("C:/absolute", EntryType::Regular),
            ("some\\..\\outside", EntryType::Regular),
            ("ln", EntryType::Symlink),
            ("hard-link", EntryType::Link),
        ] {
            fs::write(
                &archive,
                archive_bytes(&[
                    (dll.as_str(), EntryType::Regular),
                    (unsafe_path, entry_type),
                ]),
            )
            .unwrap();
            let error =
                install_archive(AssetKind::SherpaOnnxRuntime, &archive, &cancelled).unwrap_err();
            assert!(error.to_string().contains(unsafe_path), "{error}");
            assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn model_discovery_requires_all_files_at_the_selected_precision() {
        use nihonco_core::assets::{asr_asset_definitions, scan_definitions, REAZON_MODEL_DIR};
        use nihonco_core::dto::AssetStatus;

        let root = tempfile::tempdir().unwrap();
        let model = root.path().join(REAZON_MODEL_DIR);
        fs::create_dir(&model).unwrap();
        let [encoder, decoder, joiner, fp32_decoder, tokens] = [
            "encoder-epoch-99-avg-1.int8.onnx",
            "decoder-epoch-99-avg-1.int8.onnx",
            "joiner-epoch-99-avg-1.int8.onnx",
            "decoder-epoch-99-avg-1.onnx",
            "tokens.txt",
        ]
        .map(|name| model.join(name));
        for file in [&encoder, &fp32_decoder, &joiner, &tokens] {
            fs::write(file, b"fixture").unwrap();
        }
        assert!(reazon_model_files(&model, ReazonModelVariant::Int8).is_err());
        fs::write(&decoder, b"fixture").unwrap();
        assert_eq!(
            reazon_model_files(&model, ReazonModelVariant::Int8).unwrap(),
            [encoder, decoder, joiner, tokens]
        );
        let assets = scan_definitions(root.path(), &asr_asset_definitions()).unwrap();
        assert_eq!(assets[0].status, AssetStatus::Installed);
        assert_eq!(assets[0].local_path.as_deref(), model.to_str());
        assert_eq!(assets[1].status, AssetStatus::NotInstalled);
    }

    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    #[ignore = "requires the extracted official releases and upstream test WAV"]
    fn official_windows_release_smoke() {
        let source =
            std::path::PathBuf::from(std::env::var_os("NIHONCO_REAZON_SMOKE_ROOT").unwrap());
        let runtime_dir = source.join(SHERPA_RUNTIME_DIR).join("lib");
        let wav = fs::read(source.join("1.wav")).unwrap();
        let pcm = crate::wav::wav_to_16k_f32(&wav).unwrap();
        let options = AsrOptions::default();
        // Open both precisions and return to int8 to exercise DLL reload.
        for variant in [
            ReazonModelVariant::Int8,
            ReazonModelVariant::Fp32,
            ReazonModelVariant::Int8,
        ] {
            let engine = ReazonSpeechEngine::new(&source, &runtime_dir, variant).unwrap();
            assert!(engine.active_backend().device_name.contains(match variant {
                ReazonModelVariant::Int8 => "int8",
                ReazonModelVariant::Fp32 => "fp32",
            }));
            let result = engine.transcribe(&pcm, &options).unwrap();
            println!(
                "{} ms: {}\n{:?}",
                result.elapsed_ms, result.text, result.segments
            );
            assert!(result.text.contains("気象庁"), "{}", result.text);
            assert!(result.segments.len() > 1);
            assert!(result.segments[0].text.starts_with("気象庁"));
            assert_eq!(result.backend.kind, AsrBackendKind::Cpu);
            let silence = engine.transcribe(&[0.0; 16_000], &options).unwrap();
            assert!(silence.text.is_empty() && silence.segments.is_empty());
        }
    }
}

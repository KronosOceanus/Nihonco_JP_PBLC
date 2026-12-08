//! Japanese offline Zipformer inference using the sherpa-onnx v1.12.29 C API.

use std::ffi::{c_char, CStr, CString};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::ops::Range;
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
    AsrBackendInfo, AsrBackendKind, AsrIntonationHint, AsrOptions, AsrResult, AsrSegment,
    AsrStudyMode, AssetKind, ReazonModelVariant,
};
use nihonco_core::pause_comma::{SegmentPauses, TimedBoundary};
use nihonco_core::traits::{AsrEngine, AsrInputEvidence};
use nihonco_core::{CoreError, CoreResult};

#[path = "asr_reazon_pause.rs"]
mod pause;

const SAMPLE_RATE: i32 = 16_000;
const SAMPLES_PER_MS: usize = SAMPLE_RATE as usize / 1_000;
const ENERGY_WINDOW: usize = 320;
const MIN_SPEECH_RMS: f32 = 0.001;
const EDGE_PADDING: usize = 140 * SAMPLES_PER_MS;
const MIN_PAUSE_SAMPLES: usize = 360 * SAMPLES_PER_MS;
// Official reazonspeech.k2.asr (PAD_SECONDS = 0.9) pads both sides with 0.9s silence
// so Zipformer's receptive field never drops the opening syllables of a segment.
const MODEL_PAD_SAMPLES: usize = 900 * SAMPLES_PER_MS;
const VAD_WINDOW: usize = 512;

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

// Silero and Ten VAD have separate C types with the same layout in v1.12.29.
#[repr(C)]
struct VadDetectorModelConfig {
    model: *const c_char,
    threshold: f32,
    min_silence_duration: f32,
    min_speech_duration: f32,
    window_size: i32,
    max_speech_duration: f32,
}

#[repr(C)]
struct VadModelConfig {
    silero_vad: VadDetectorModelConfig,
    sample_rate: i32,
    num_threads: i32,
    provider: *const c_char,
    debug: i32,
    ten_vad: VadDetectorModelConfig,
}

#[repr(C)]
struct SpeechSegment {
    start: i32,
    samples: *mut f32,
    n: i32,
}

enum VoiceActivityDetector {}
enum OfflineRecognizer {}
enum OfflineStream {}

type Destroy<T> = unsafe extern "C" fn(*const T);

pub(crate) struct SherpaApi {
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
    pub(crate) library: Library,
    _providers: Option<Library>,
    _onnxruntime: Library,
}

impl SherpaApi {
    pub(crate) fn load(dir: &Path) -> CoreResult<Self> {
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
                library,
                _providers: providers,
                _onnxruntime: onnxruntime,
            })
        }
    }
}

pub(crate) unsafe fn load_symbol<T: Copy>(library: &Library, name: &[u8]) -> CoreResult<T> {
    Ok(*library.get(name).map_err(|error| {
        CoreError::Asr(format!(
            "sherpa-onnx 缺少入口 {}: {error}",
            String::from_utf8_lossy(&name[..name.len() - 1])
        ))
    })?)
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn load_dll(path: &Path) -> CoreResult<Library> {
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
pub(crate) fn load_dll(_path: &Path) -> CoreResult<Library> {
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

struct SileroVad {
    detector: Handle<VoiceActivityDetector>,
    accept: unsafe extern "C" fn(*const VoiceActivityDetector, *const f32, i32),
    empty: unsafe extern "C" fn(*const VoiceActivityDetector) -> i32,
    front: unsafe extern "C" fn(*const VoiceActivityDetector) -> *const SpeechSegment,
    pop: unsafe extern "C" fn(*const VoiceActivityDetector),
    destroy_segment: Destroy<SpeechSegment>,
    flush: unsafe extern "C" fn(*const VoiceActivityDetector),
    reset: unsafe extern "C" fn(*const VoiceActivityDetector),
}

// SAFETY: The detector has no thread affinity and is accessed only under the session mutex.
unsafe impl Send for SileroVad {}

impl SileroVad {
    fn new(library: &Library, path: &Path) -> CoreResult<Self> {
        Self::with_timing(library, path, 0.36, 0.10)
    }

    fn with_timing(library: &Library, path: &Path, silence: f32, speech: f32) -> CoreResult<Self> {
        let path = CString::new(
            path.to_str()
                .ok_or_else(|| CoreError::Asr("Silero VAD 模型路径须使用 UTF-8".into()))?,
        )
        .map_err(|_| CoreError::Asr("Silero VAD 模型路径包含 NUL".into()))?;
        // SAFETY: The loader checks the DLL version. The config strings stay alive
        // through creation and the native detector is destroyed before the DLL.
        unsafe {
            let create: unsafe extern "C" fn(
                *const VadModelConfig,
                f32,
            ) -> *const VoiceActivityDetector =
                load_symbol(library, b"SherpaOnnxCreateVoiceActivityDetector\0")?;
            let destroy = load_symbol(library, b"SherpaOnnxDestroyVoiceActivityDetector\0")?;
            let mut config: VadModelConfig = std::mem::zeroed();
            config.silero_vad = VadDetectorModelConfig {
                model: path.as_ptr(),
                threshold: 0.30,
                min_silence_duration: silence,
                min_speech_duration: speech,
                window_size: VAD_WINDOW as i32,
                max_speech_duration: 15.0,
            };
            config.sample_rate = SAMPLE_RATE;
            config.num_threads = 1;
            config.provider = c"cpu".as_ptr();
            Ok(Self {
                detector: Handle::new(create(&config, 60.0), destroy, "无法初始化 Silero VAD。")?,
                accept: load_symbol(library, b"SherpaOnnxVoiceActivityDetectorAcceptWaveform\0")?,
                empty: load_symbol(library, b"SherpaOnnxVoiceActivityDetectorEmpty\0")?,
                front: load_symbol(library, b"SherpaOnnxVoiceActivityDetectorFront\0")?,
                pop: load_symbol(library, b"SherpaOnnxVoiceActivityDetectorPop\0")?,
                destroy_segment: load_symbol(library, b"SherpaOnnxDestroySpeechSegment\0")?,
                flush: load_symbol(library, b"SherpaOnnxVoiceActivityDetectorFlush\0")?,
                reset: load_symbol(library, b"SherpaOnnxVoiceActivityDetectorReset\0")?,
            })
        }
    }

    fn speech_ranges(&self, samples: &[f32]) -> Vec<Range<usize>> {
        let mut ranges = self.ranges(samples, 1.0);
        let Some(first) = ranges.first_mut() else {
            return ranges;
        };
        // The decoder already hears EDGE_PADDING before the first detection. Measure
        // only the uncovered prefix so a loud onset cannot hide an earlier quiet phrase.
        let uncovered = &samples[..first.start.saturating_sub(EDGE_PADDING)];
        if uncovered.len() < EDGE_PADDING {
            return ranges;
        }
        let peak = sustained_prefix_peak(uncovered);
        if !(0.0001..0.2).contains(&peak) {
            return ranges;
        }
        // Boost only the detector input. Keep original audio and acoustic timestamps
        // for decoding, and keep all established boundaries after the first onset.
        let gain = (0.4 / peak).min(64.0);
        let mut prefix = self.ranges(&samples[..first.start], gain);
        prefix.retain(|range| has_changing_spectrum(&samples[range.clone()]));
        if let Some(last) = prefix.last() {
            if first.start - last.end < MIN_PAUSE_SAMPLES
                && first.end - last.start <= 15 * SAMPLE_RATE as usize
            {
                first.start = last.start;
                prefix.pop();
            }
        }
        prefix.extend(ranges);
        prefix
    }

    fn ranges(&self, samples: &[f32], gain: f32) -> Vec<Range<usize>> {
        let detector = self.detector.ptr.as_ptr();
        let mut ranges = Vec::new();
        let (windows, remainder) = samples.as_chunks::<VAD_WINDOW>();
        let mut last = [0.0; VAD_WINDOW];
        last[..remainder.len()].copy_from_slice(remainder);
        let silence = [0.0; VAD_WINDOW];
        // SAFETY: The session mutex guards the detector, and each accepted window lives
        // through the C call. Drain as we go, then flush the last pending segment.
        unsafe {
            (self.reset)(detector);
            for window in windows.iter().chain([&last]).chain(std::iter::repeat_n(
                &silence,
                MIN_PAUSE_SAMPLES.div_ceil(VAD_WINDOW) + 1,
            )) {
                let boosted;
                let input = if gain == 1.0 {
                    window
                } else {
                    boosted = window.map(|sample| (sample * gain).clamp(-1.0, 1.0));
                    &boosted
                };
                (self.accept)(detector, input.as_ptr(), VAD_WINDOW as i32);
                self.drain_ranges(samples.len(), &mut ranges);
            }
            (self.flush)(detector);
            self.drain_ranges(samples.len(), &mut ranges);
        }
        ranges
    }

    unsafe fn drain_ranges(&self, len: usize, ranges: &mut Vec<Range<usize>>) {
        let detector = self.detector.ptr.as_ptr();
        while (self.empty)(detector) == 0 {
            let ptr = (self.front)(detector);
            if let Some(segment) = ptr.as_ref() {
                let start = segment.start.max(0) as usize;
                let end = (start + segment.n.max(0) as usize).min(len);
                if start < end {
                    ranges.push(start..end);
                }
                (self.destroy_segment)(ptr);
            }
            (self.pop)(detector);
        }
    }
}

struct LiveDetector {
    vad: SileroVad,
    detected: unsafe extern "C" fn(*const VoiceActivityDetector) -> i32,
    _api: SherpaApi,
}

/// Streaming detector used independently of the selected ASR engine.
pub struct StreamingSileroVad {
    native: Option<LiveDetector>,
    previous: Option<f32>,
}
impl StreamingSileroVad {
    pub fn new(runtime: &Path, model: &Path) -> Self {
        let load = || -> CoreResult<LiveDetector> {
            if !model.is_file() {
                return Err(CoreError::NotFound("Silero VAD".into()));
            }
            let api = SherpaApi::load(runtime)?;
            let vad = SileroVad::with_timing(&api.library, model, 0.032, 0.032)?;
            // SAFETY: the version-checked C API stays loaded until after vad drops.
            let detected = unsafe {
                load_symbol(
                    &api.library,
                    b"SherpaOnnxVoiceActivityDetectorIsSpeechDetected\0",
                )
                .or_else(|_| {
                    load_symbol(&api.library, b"SherpaOnnxVoiceActivityDetectorDetected\0")
                })?
            };
            Ok(LiveDetector {
                vad,
                detected,
                _api: api,
            })
        };
        Self {
            native: load().ok(),
            previous: None,
        }
    }

    pub fn reset(&mut self) {
        if let Some(native) = &self.native {
            unsafe {
                (native.vad.reset)(native.vad.detector.ptr.as_ptr());
            }
        }
        self.previous = None;
    }

    pub fn is_speech(&mut self, frame: &[f32; 512]) -> bool {
        if let Some(native) = &self.native {
            let ptr = native.vad.detector.ptr.as_ptr();
            unsafe {
                (native.vad.accept)(ptr, frame.as_ptr(), 512);
                while (native.vad.empty)(ptr) == 0 {
                    (native.vad.pop)(ptr);
                }
                return (native.detected)(ptr) != 0;
            }
        }
        // Lag-eight correlation distinguishes voiced tones from broadband noise.
        let power = frame.iter().map(|x| x * x).sum::<f32>();
        let corr = frame
            .iter()
            .zip(&frame[8..])
            .map(|(a, b)| a * b)
            .sum::<f32>()
            / power.max(1e-12);
        let change = self
            .previous
            .replace(corr)
            .is_some_and(|last| (last - corr).abs() > 0.16);
        power / 512.0 > 0.003f32.powi(2) && (corr.abs() > 0.30 || change)
    }
}

struct ReazonSession {
    recognizer: Handle<OfflineRecognizer>,
    vad: Option<SileroVad>,
}

pub struct ReazonSpeechEngine {
    // Native handles are destroyed before their DLLs are unloaded.
    session: Mutex<ReazonSession>,
    api: SherpaApi,
    variant: ReazonModelVariant,
    punctuation: Option<crate::reazon_punct::PunctuationModel>,
}

impl ReazonSpeechEngine {
    pub fn new(
        model_dir: &Path,
        runtime_dir: &Path,
        variant: ReazonModelVariant,
        vad_model_path: Option<&Path>,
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
        let vad =
            vad_model_path
                .filter(|path| path.is_file())
                .and_then(|path| match SileroVad::new(&api.library, path) {
                    Ok(vad) => Some(vad),
                    Err(error) => {
                        tracing::warn!(%error, "无法启动 Silero VAD，使用基础音量分段");
                        None
                    }
                });
        Ok(Self {
            session: Mutex::new(ReazonSession { recognizer, vad }),
            api,
            variant,
            punctuation: None,
        })
    }

    pub fn with_punctuation(mut self, model_dir: &Path, runtime_dir: &Path) -> Self {
        self.punctuation = Some(crate::reazon_punct::PunctuationModel::new(model_dir, runtime_dir));
        self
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
        self.recognize(pcm_16k, opts, false, false).map(|(result, _)| result)
    }

    fn transcribe_segment(
        &self,
        pcm_16k: &[f32],
        opts: &AsrOptions,
        evidence: AsrInputEvidence,
    ) -> CoreResult<AsrResult> {
        match evidence {
            AsrInputEvidence::RawPtt => self.transcribe(pcm_16k, opts),
            AsrInputEvidence::Endpointed { .. } => self.recognize(pcm_16k, opts, true, false).map(|(result, _)| result),
        }
    }

    fn pause_comma_proposals(&self, text: &str) -> Vec<usize> {
        self.punctuation.as_ref().map_or_else(Vec::new, |model| model.proposals(text))
    }

    fn transcribe_with_pauses(
        &self,
        pcm_16k: &[f32],
        opts: &AsrOptions,
        evidence: AsrInputEvidence,
    ) -> CoreResult<(AsrResult, Vec<SegmentPauses>)> {
        self.recognize(pcm_16k, opts, matches!(evidence, AsrInputEvidence::Endpointed { .. }), true)
    }
}

impl ReazonSpeechEngine {
    fn recognize(
        &self,
        pcm_16k: &[f32],
        opts: &AsrOptions,
        endpointed: bool,
        collect_pauses: bool,
    ) -> CoreResult<(AsrResult, Vec<SegmentPauses>)> {
        self.recognize_with(pcm_16k, opts, endpointed, collect_pauses, |recognizer, input, origin| {
            self.decode(recognizer, input, origin)
        })
    }

    fn recognize_with(
        &self,
        pcm_16k: &[f32],
        opts: &AsrOptions,
        endpointed: bool,
        collect_pauses: bool,
        mut decode: impl FnMut(&Handle<OfflineRecognizer>, &[f32], DecodeOrigin<'_>) -> CoreResult<Decoded>,
    ) -> CoreResult<(AsrResult, Vec<SegmentPauses>)> {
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
        let started = Instant::now();
        // Native VAD and padded recognizer indices are signed 32-bit sample offsets.
        i32::try_from(
            pcm_16k
                .len()
                .saturating_add(MIN_PAUSE_SAMPLES + 3 * VAD_WINDOW + 2 * MODEL_PAD_SAMPLES),
        )
        .map_err(|_| CoreError::InvalidInput("ReazonSpeech 音频过长。".into()))?;
        let session = self
            .session
            .lock()
            .map_err(|e| CoreError::Asr(e.to_string()))?;
        let mut ranges = if endpointed {
            std::iter::once(0..pcm_16k.len()).collect()
        } else {
            match &session.vad {
                Some(vad) => vad.speech_ranges(pcm_16k),
                None => energy_ranges(pcm_16k),
            }
        };
        if ranges.is_empty() {
            if let Some(range) = trim_silence(pcm_16k) {
                if session.vad.is_none() || !stationary_broadband_noise(&pcm_16k[range.clone()]) {
                    ranges.push(range);
                }
            }
        }

        let mut evidence = Vec::new();
        for (index, range) in ranges.iter().enumerate() {
            let padded = padded_range(&ranges, index, pcm_16k.len());
            let input = model_input(&pcm_16k[padded.clone()]);
            let origin = DecodeOrigin {
                start: padded.start,
                physical: range,
                collect_pauses,
            };
            let Decoded { text, anchors } = decode(&session.recognizer, &input, origin)?;
            if text.is_empty() {
                continue;
            }
            let intonation =
                if opts.study_mode == AsrStudyMode::None && language.eq_ignore_ascii_case("ja") {
                    intonation_hint(&pcm_16k[range.clone()])
                } else {
                    None
                };
            if collect_pauses {
                evidence.push((result.segments.len(), range.clone(), anchors));
            }
            result.text.push_str(&text);
            // Keep acoustic boundaries for pause punctuation. Padding is only for decoding.
            result.segments.push(AsrSegment {
                start_ms: (range.start / SAMPLES_PER_MS) as u32,
                end_ms: (range.end / SAMPLES_PER_MS) as u32,
                text,
                intonation,
            });
        }
        drop(session);
        let mut qualified_valleys = 0;
        let anchored_segments = evidence.iter().filter(|(_, _, anchors)| !anchors.is_empty()).count();
        let pauses = evidence
            .into_iter()
            .filter_map(|(segment, range, anchors)| {
                let valleys = pause::valleys(pcm_16k, range);
                qualified_valleys += valleys.len();
                (!valleys.is_empty() && !anchors.is_empty()).then_some(SegmentPauses { segment, anchors, valleys })
            })
            .collect();
        if collect_pauses {
            tracing::debug!(
                physical_segments = result.segments.len(), anchored_segments, qualified_valleys,
                "ReazonSpeech acoustic pause evidence"
            );
        }
        result.elapsed_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
        Ok((result, pauses))
    }
}

struct DecodeOrigin<'a> {
    start: usize,
    physical: &'a Range<usize>,
    collect_pauses: bool,
}

struct Decoded {
    text: String,
    anchors: Vec<TimedBoundary>,
}

fn model_input(samples: &[f32]) -> Vec<f32> {
    let mut padded = Vec::with_capacity(MODEL_PAD_SAMPLES + samples.len() + MODEL_PAD_SAMPLES);
    padded.resize(MODEL_PAD_SAMPLES, 0.0);
    padded.extend_from_slice(samples);
    padded.resize(padded.len() + MODEL_PAD_SAMPLES, 0.0);
    padded
}

impl ReazonSpeechEngine {
    fn decode(
        &self,
        recognizer: &Handle<OfflineRecognizer>,
        padded: &[f32],
        origin: DecodeOrigin<'_>,
    ) -> CoreResult<Decoded> {
        // SAFETY: The caller holds the session mutex, and every stream and result is
        // released before the mutex is unlocked. Native calls use live sample slices.
        unsafe {
            let recognizer = recognizer.ptr.as_ptr();
            let stream = Handle::new(
                (self.api.create_stream)(recognizer),
                self.api.destroy_stream,
                "无法创建 ReazonSpeech 音频流。",
            )?;
            let stream_ptr = stream.ptr.as_ptr();
            (self.api.accept_waveform)(
                stream_ptr,
                SAMPLE_RATE,
                padded.as_ptr(),
                padded.len() as i32,
            );
            (self.api.decode_stream)(recognizer, stream_ptr);
            let result = Handle::new(
                (self.api.get_result)(stream_ptr),
                self.api.destroy_result,
                "无法读取 ReazonSpeech 识别结果。",
            )?;
            let native = result.ptr.as_ref();
            let raw = (!native.text.is_null()).then(|| CStr::from_ptr(native.text));
            let text = raw.map_or_else(String::new, |raw| raw.to_string_lossy().trim().to_owned());
            let anchors = raw
                .filter(|_| origin.collect_pauses)
                .and_then(|raw| pause::anchors(native, raw, padded.len(), origin))
                .unwrap_or_default();
            Ok(Decoded { text, anchors })
        }
    }
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
}

// Estimate the prefix level from peaks present in three consecutive 5 ms windows.
// A 1 ms click can dominate at most two windows, even across a window boundary.
fn sustained_prefix_peak(samples: &[f32]) -> f32 {
    let mut previous = [0.0_f32; 2];
    let mut sustained = 0.0_f32;
    for window in samples.chunks(5 * SAMPLES_PER_MS) {
        let peak = window
            .iter()
            .fold(0.0_f32, |max, sample| max.max(sample.abs()));
        sustained = sustained.max(previous[0].min(previous[1]).min(peak));
        previous = [previous[1], peak];
    }
    sustained
}

// A fan can get louder and quieter while retaining the same spectral shape. The
// normalized autocorrelation at 0.5 ms describes that shape independently of gain.
// Apply this extra evidence requirement only to candidates found by the boosted pass.
fn has_changing_spectrum(samples: &[f32]) -> bool {
    const LAG: usize = 8; // 16 kHz
    let mut correlations = Vec::new();
    for frame in samples.as_chunks::<ENERGY_WINDOW>().0 {
        let (mut xy, mut xx, mut yy) = (0.0, 0.0, 0.0);
        for (&x, &y) in frame.iter().zip(&frame[LAG..]) {
            xy += x * y;
            xx += x * x;
            yy += y * y;
        }
        let norm = (xx * yy).sqrt();
        if norm > (ENERGY_WINDOW - LAG) as f32 * 1e-10 {
            correlations.push(xy / norm);
        }
    }
    if correlations.len() < 4 {
        return false;
    }
    correlations.sort_unstable_by(f32::total_cmp);
    let tail = correlations.len() * 15 / 100;
    correlations[correlations.len() - 1 - tail] - correlations[tail] >= 0.16
}

// After Silero found no speech, suppress the fallback only if every active run
// looks like sustained broadband noise. Silence between two runs carries no
// information about the acoustic character of either run.
fn stationary_broadband_noise(samples: &[f32]) -> bool {
    let frames = samples.as_chunks::<ENERGY_WINDOW>().0;
    let mut active_samples = 0;
    for run in frames.split(|frame| rms(frame) < MIN_SPEECH_RMS * 0.1) {
        if run.is_empty() {
            continue;
        }
        // Boundary windows may contain only part of a burst. Keep short runs
        // eligible for decoding so a brief spoken word is not swallowed.
        if run.len() < 5 {
            return false;
        }
        let interior = &run[1..run.len() - 1];
        let mut levels = interior.iter().map(|frame| rms(frame));
        let first = levels.next().unwrap();
        let (low, high) = levels.fold((first, first), |(lo, hi), v| (lo.min(v), hi.max(v)));
        let pcm = interior.as_flattened();
        let crossings = pcm
            .windows(2)
            .filter(|pair| pair[0].is_sign_positive() != pair[1].is_sign_positive())
            .count();
        if high > low * 1.4 || crossings <= pcm.len() / 3 {
            return false;
        }
        active_samples += run.len() * ENERGY_WINDOW;
    }
    active_samples >= SAMPLE_RATE as usize / 2
}

fn trim_silence(samples: &[f32]) -> Option<Range<usize>> {
    let mut speech = samples
        .chunks(ENERGY_WINDOW)
        .enumerate()
        .filter(|(_, window)| rms(window) >= MIN_SPEECH_RMS);
    let first = speech.next()?.0;
    let last = speech.next_back().map_or(first, |(index, _)| index);
    Some(first * ENERGY_WINDOW..((last + 1) * ENERGY_WINDOW).min(samples.len()))
}

fn energy_ranges(samples: &[f32]) -> Vec<Range<usize>> {
    let levels: Vec<_> = samples.chunks(ENERGY_WINDOW).map(rms).collect();
    let mut ordered = levels.clone();
    ordered.sort_unstable_by(f32::total_cmp);
    let Some(&peak) = ordered.last() else {
        return Vec::new();
    };
    let noise = ordered[ordered.len() / 10];
    let onset = (noise * 3.0).min(peak * 0.65).max(MIN_SPEECH_RMS);
    let sustain = (noise * 1.75).min(onset * 0.75).max(MIN_SPEECH_RMS * 0.75);
    let mut ranges = Vec::new();
    let mut start = None;
    let mut last_voice = 0;
    for (index, level) in levels.into_iter().enumerate() {
        let frame_start = index * ENERGY_WINDOW;
        if let Some(begin) = start {
            if level >= sustain {
                last_voice = ((index + 1) * ENERGY_WINDOW).min(samples.len());
            } else if frame_start + ENERGY_WINDOW - last_voice >= MIN_PAUSE_SAMPLES {
                ranges.push(begin..last_voice);
                start = None;
            }
        } else if level >= onset {
            start = Some(frame_start);
            last_voice = ((index + 1) * ENERGY_WINDOW).min(samples.len());
        }
    }
    if let Some(begin) = start {
        ranges.push(begin..last_voice);
    }
    ranges
}

fn padded_range(ranges: &[Range<usize>], index: usize, len: usize) -> Range<usize> {
    let range = &ranges[index];
    let start = range.start.saturating_sub(EDGE_PADDING);
    let end = (range.end + EDGE_PADDING).min(len);
    let start = index.checked_sub(1).map_or(start, |previous| {
        start.max(ranges[previous].end.midpoint(range.start))
    });
    let end = ranges
        .get(index + 1)
        .map_or(end, |next| end.min(range.end.midpoint(next.start)));
    start..end
}

fn intonation_hint(samples: &[f32]) -> Option<AsrIntonationHint> {
    const FRAME: usize = 30 * SAMPLES_PER_MS;
    const STEP: usize = 10 * SAMPLES_PER_MS;
    const TAIL: usize = 220 * SAMPLES_PER_MS;

    let mut levels: Vec<_> = samples.chunks(ENERGY_WINDOW).map(rms).collect();
    let peak = levels.iter().copied().fold(0.0, f32::max);
    let voiced_threshold = (peak * 0.12).max(MIN_SPEECH_RMS);
    let tail_end = ((levels
        .iter()
        .rposition(|&level| level >= voiced_threshold)?
        + 1)
        * ENERGY_WINDOW)
        .min(samples.len());
    let tail = &samples[tail_end.saturating_sub(TAIL)..tail_end];
    if tail.len() >= TAIL {
        let mut early = Vec::new();
        let mut late = Vec::new();
        for (index, frame) in tail.windows(FRAME).step_by(STEP).enumerate() {
            if rms(frame) < voiced_threshold {
                continue;
            }
            if let Some(pitch) = fundamental(frame) {
                let pitches = if index * STEP + FRAME / 2 < TAIL / 2 {
                    &mut early
                } else {
                    &mut late
                };
                pitches.push(pitch);
            }
        }
        if early.len() >= 4 && late.len() >= 4 && median(&mut late) / median(&mut early) >= 1.18 {
            return Some(AsrIntonationHint::Rising);
        }
    }

    levels.retain(|&level| level >= voiced_threshold);
    let typical = median(&mut levels);
    let tail_loudness = rms(tail);
    if tail_loudness >= 0.17 && peak >= 0.29 && tail_loudness >= 1.55 * typical {
        Some(AsrIntonationHint::VeryEmphatic)
    } else if tail_loudness >= 0.085 && peak >= 0.14 && tail_loudness >= 1.35 * typical {
        Some(AsrIntonationHint::Emphatic)
    } else {
        None
    }
}

fn median(values: &mut [f32]) -> f32 {
    values.sort_unstable_by(f32::total_cmp);
    values[values.len() / 2]
}

fn fundamental(frame: &[f32]) -> Option<f32> {
    const MIN_LAG: usize = (SAMPLE_RATE as usize).div_ceil(450);
    const MAX_LAG: usize = SAMPLE_RATE as usize / 85;
    let mean = frame.iter().sum::<f32>() / frame.len() as f32;
    let mut scores = [0.0; MAX_LAG + 2];
    for (lag, score) in scores.iter_mut().enumerate().skip(MIN_LAG - 1) {
        let (mut cross, mut left, mut right) = (0.0, 0.0, 0.0);
        for (&a, &b) in frame.iter().zip(&frame[lag..]) {
            let (a, b) = (a - mean, b - mean);
            cross += a * b;
            left += a * a;
            right += b * b;
        }
        *score = cross / (left * right).sqrt().max(f32::MIN_POSITIVE);
    }
    let best = scores[MIN_LAG..=MAX_LAG]
        .iter()
        .copied()
        .fold(0.0, f32::max);
    // Prefer the first strong local peak to avoid selecting a multiple of the period.
    let lag = (MIN_LAG..=MAX_LAG).find(|&lag| {
        scores[lag] >= 0.65_f32.max(best * 0.92)
            && scores[lag] >= scores[lag - 1]
            && scores[lag] > scores[lag + 1]
    })?;
    Some(SAMPLE_RATE as f32 / lag as f32)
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
    if kind == AssetKind::KwsModel {
        fs::write(files.join("LICENSE"), include_bytes!("kws-apache-2.0.txt"))?;
        fs::write(files.join("NOTICE"),"WenetSpeech KWS 3.3M (pkufool), distributed by k2-fsa/sherpa-onnx. See README.md for model provenance.")?;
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
        AssetKind::KwsModel => {
            let (root, name) = path.split_once('/')?;
            (root == nihonco_core::assets::KWS_ZH_DIR
                && nihonco_core::assets::ZH_FILES.contains(&name))
            .then_some(name)
        }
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
mod prefix_tests;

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
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn vad_abi_matches_windows_release_header() {
        use std::mem::{offset_of, size_of};

        assert_eq!(size_of::<VadDetectorModelConfig>(), 32);
        assert_eq!(offset_of!(VadDetectorModelConfig, model), 0);
        assert_eq!(offset_of!(VadDetectorModelConfig, threshold), 8);
        assert_eq!(offset_of!(VadDetectorModelConfig, min_silence_duration), 12);
        assert_eq!(offset_of!(VadDetectorModelConfig, min_speech_duration), 16);
        assert_eq!(offset_of!(VadDetectorModelConfig, window_size), 20);
        assert_eq!(offset_of!(VadDetectorModelConfig, max_speech_duration), 24);
        assert_eq!(size_of::<VadModelConfig>(), 88);
        assert_eq!(offset_of!(VadModelConfig, silero_vad), 0);
        assert_eq!(offset_of!(VadModelConfig, sample_rate), 32);
        assert_eq!(offset_of!(VadModelConfig, num_threads), 36);
        assert_eq!(offset_of!(VadModelConfig, provider), 40);
        assert_eq!(offset_of!(VadModelConfig, debug), 48);
        assert_eq!(offset_of!(VadModelConfig, ten_vad), 56);
        assert_eq!(size_of::<SpeechSegment>(), 24);
        assert_eq!(offset_of!(SpeechSegment, start), 0);
        assert_eq!(offset_of!(SpeechSegment, samples), 8);
        assert_eq!(offset_of!(SpeechSegment, n), 16);
    }

    #[test]
    fn brief_click_cannot_mask_the_quiet_prefix_level() {
        let mut audio = [0.0; 640];
        audio[320..].fill(0.004);
        for offset in [32, 72, 80] {
            let mut clicked = audio;
            clicked[offset..offset + 16].fill(-0.9);
            assert_eq!(sustained_prefix_peak(&clicked), 0.004);
        }
        audio[80..320].fill(0.25);
        assert_eq!(sustained_prefix_peak(&audio), 0.25);
    }

    #[test]
    fn noise_guard_preserves_short_and_voiced_fallbacks() {
        let tone: Vec<_> = (0..16_000)
            .map(|i| (i as f32 * std::f32::consts::TAU / 80.0).sin() * 0.01)
            .collect();
        assert!(!stationary_broadband_noise(&tone));
        let mut hiss: Vec<_> = [0.008, -0.008].into_iter().cycle().take(16_000).collect();
        assert!(stationary_broadband_noise(&hiss));
        assert!(!stationary_broadband_noise(&hiss[..3_200]));
        hiss[3_200..6_400].fill(0.0);
        assert!(stationary_broadband_noise(&hiss));
        hiss[4_160..5_440].copy_from_slice(&tone[..1_280]);
        assert!(!stationary_broadband_noise(&hiss));
    }

    #[test]
    fn energy_segmentation_splits_only_at_long_acoustic_valleys() {
        for (pause_ms, count) in [(100, 1), (340, 1), (360, 2), (400, 2), (1_000, 2)] {
            let mut pcm = vec![0.004; 200 * SAMPLES_PER_MS];
            pcm.extend(std::iter::repeat_n(0.05, 420 * SAMPLES_PER_MS));
            pcm.extend(std::iter::repeat_n(0.004, pause_ms * SAMPLES_PER_MS));
            pcm.extend(std::iter::repeat_n(0.028, 300 * SAMPLES_PER_MS));
            let ranges = energy_ranges(&pcm);
            assert_eq!(ranges.len(), count, "pause {pause_ms} ms");
            if count == 2 {
                assert_eq!(ranges[1].start - ranges[0].end, pause_ms * SAMPLES_PER_MS);
                assert_eq!(
                    padded_range(&ranges, 0, pcm.len()).start,
                    (200 * SAMPLES_PER_MS) - EDGE_PADDING
                );
                assert!(
                    padded_range(&ranges, 0, pcm.len()).end
                        < padded_range(&ranges, 1, pcm.len()).start
                );
            }
        }
    }

    #[test]
    fn trim_protects_very_short_words_and_ignores_quiet_noise() {
        assert!(trim_silence(&[0.0001; 320]).is_none());
        assert_eq!(trim_silence(&[0.08; 320]), Some(0..320));
        assert_eq!(padded_range(&[0..320, 400..800], 0, 800).end, 360);
        assert_eq!(padded_range(&[0..320, 400..800], 1, 800).start, 360);
    }

    #[test]
    fn intonation_requires_sustained_voicing_or_loudness() {
        let mut phase: f32 = 0.0;
        let rise: Vec<_> = (0..3_520)
            .map(|index| {
                let hz = if index < 1_760 { 160.0 } else { 215.0 };
                phase += std::f32::consts::TAU * hz / SAMPLE_RATE as f32;
                0.07 * phase.sin()
            })
            .collect();
        assert!(matches!(
            intonation_hint(&rise),
            Some(AsrIntonationHint::Rising)
        ));
        assert!(intonation_hint(&rise[1_760..]).is_none());
        let mut emphasis = vec![0.035; 8_000];
        emphasis.extend([0.20; 3_520]);
        assert!(matches!(
            intonation_hint(&emphasis),
            Some(AsrIntonationHint::Emphatic)
        ));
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
    #[ignore = "requires an installed int8 model, sherpa runtime, Silero model and Japanese WAV"]
    fn silero_splits_repeated_speech_across_a_pause() {
        use std::path::PathBuf;

        let models = PathBuf::from(std::env::var_os("NIHONCO_REAZON_SMOKE_MODELS").unwrap());
        let vad_path = PathBuf::from(std::env::var_os("NIHONCO_REAZON_SMOKE_VAD").unwrap());
        let wav = fs::read(std::env::var_os("NIHONCO_REAZON_SMOKE_WAV").unwrap()).unwrap();
        let sample = crate::wav::wav_to_16k_f32(&wav).unwrap();
        let engine = ReazonSpeechEngine::new(
            &models.join("reazonspeech-ja-int8"),
            &models.join(SHERPA_RUNTIME_DIR),
            ReazonModelVariant::Int8,
            Some(&vad_path),
        )
        .unwrap();
        // The recorded fixture itself can contain pauses. Repeat its longest phrase
        // so the test controls the only pause inside the new recording.
        let phrase_range = engine
            .session
            .lock()
            .unwrap()
            .vad
            .as_ref()
            .unwrap()
            .ranges(&sample, 1.0)
            .into_iter()
            .max_by_key(Range::len)
            .unwrap();
        let phrase = &sample[phrase_range];
        for pause in [400, 1_000] {
            let mut joined = vec![0.0; EDGE_PADDING];
            joined.extend_from_slice(phrase);
            joined.extend(std::iter::repeat_n(0.0, pause * SAMPLES_PER_MS));
            joined.extend_from_slice(phrase);
            joined.extend([0.0; EDGE_PADDING]);

            let result = engine.transcribe(&joined, &AsrOptions::default()).unwrap();
            let pause_middle = ((EDGE_PADDING + phrase.len()) / SAMPLES_PER_MS + pause / 2) as u32;
            assert!(
                result
                    .segments
                    .windows(2)
                    .any(|pair| pair[0].end_ms < pause_middle && pair[1].start_ms > pause_middle),
                "no break at the inserted pause: {:?}",
                result.segments
            );
            assert_eq!(
                result.text,
                result
                    .segments
                    .iter()
                    .map(|seg| seg.text.as_str())
                    .collect::<String>()
            );
        }
        let silence = engine
            .transcribe(&[0.0; 16_000], &AsrOptions::default())
            .unwrap();
        assert!(silence.text.is_empty() && silence.segments.is_empty());
    }


    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    #[ignore = "requires the installed ReazonSpeech fixtures used by the architecture review"]
    fn pause_evidence_preserves_g1_g4_and_native_seams() {
        use std::hash::{DefaultHasher, Hash, Hasher};
        use std::path::PathBuf;

        use nihonco_core::traits::Tokenizer;

        use crate::sudachi_tokenizer::{SudachiSplitMode, SudachiTokenizer};
        use crate::tokenizer::LinderaTokenizer;

        let source = PathBuf::from(std::env::var_os("NIHONCO_REAZON_SMOKE_ROOT").unwrap());
        let runtime = source.join(SHERPA_RUNTIME_DIR).join("lib");
        let vad = PathBuf::from(std::env::var_os("NIHONCO_REAZON_SMOKE_VAD").unwrap());
        let wavs = PathBuf::from(std::env::var_os("NIHONCO_REAZON_SEAM_WAVS").unwrap());
        let dictionary = LinderaTokenizer::from_dir(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime/lindera-ipadic"),
        ).unwrap();
        let sudachi = SudachiTokenizer::from_dir(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime/sudachi/20261015"),
            SudachiSplitMode::A,
        ).unwrap();
        let dictionaries: [&dyn Tokenizer; 2] = [&dictionary, &sudachi];
        let read = |name: &str| crate::wav::wav_to_16k_f32(&fs::read(wavs.join(name)).unwrap()).unwrap();
        let clip = |name| {
            let pcm = read(name);
            let mut active = pcm.as_chunks::<160>().0.iter().enumerate()
                .filter(|(_, frame)| rms(frame.as_slice()) >= 0.01)
                .map(|(index, _)| index);
            let start = active.next().unwrap() * 160;
            let end = (active.next_back().unwrap() + 1) * 160;
            pcm[start..end].to_vec()
        };
        let (left, right) = (clip("3.wav"), clip("2.wav"));
        assert_eq!(left.len(), 5_080 * SAMPLES_PER_MS);
        let opening = read("1.wav");
        let short_quiet: Vec<_> = opening.iter().copied().take(3_200).map(|x| x * 0.15).collect();
        let split = opening.len() / 2;
        let quiet_prefix: Vec<_> = opening[..split].iter().map(|x| x * 0.05)
            .chain(opening[split..].iter().copied()).collect();
        let fan: Vec<_> = (0..16_000).map(|i| (i as f32 * 0.05).sin() * 0.0001).collect();
        let mut click = vec![0.0; 16_000];
        click[2_000] = 0.8;
        let options = AsrOptions::default();

        for variant in [ReazonModelVariant::Int8, ReazonModelVariant::Fp32] {
            for vad_path in [None, Some(vad.as_path())] {
                let engine = ReazonSpeechEngine::new(&source, &runtime, variant, vad_path).unwrap();
                assert_eq!(engine.session.lock().unwrap().vad.is_some(), vad_path.is_some());
                let compare = |pcm: &[f32], endpointed| {
                    let recognize = |collect| {
                        let mut calls = Vec::new();
                        let (result, pauses) = engine.recognize_with(
                            pcm, &options, endpointed, collect, |recognizer, input, origin| {
                                assert!(input[..14_400].iter().all(|x| *x == 0.0));
                                assert!(input[input.len() - 14_400..].iter().all(|x| *x == 0.0));
                                let mut hash = DefaultHasher::new();
                                for sample in input {
                                    sample.to_bits().to_le_bytes().hash(&mut hash);
                                }
                                calls.push((origin.start, origin.physical.clone(), input.len(), hash.finish()));
                                engine.decode(recognizer, input, origin)
                            }
                        ).unwrap();
                        (result, pauses, calls)
                    };
                    let (off, disabled, expected) = recognize(false);
                    let (on, pauses, observed) = recognize(true);
                    assert!(disabled.is_empty());
                    assert_eq!(observed, expected);
                    assert_eq!(off.text, on.text);
                    assert_eq!(serde_json::to_value(&off.segments).unwrap(), serde_json::to_value(&on.segments).unwrap());
                    if endpointed {
                        assert_eq!(observed.len(), 1);
                    }
                    (on, pauses)
                };
                for pcm in [&short_quiet, &quiet_prefix, &fan, &click] {
                    compare(pcm, false);
                }
                for pause_ms in [0_usize, 500, 800] {
                    let pcm = [&left[..], &vec![0.0; pause_ms * SAMPLES_PER_MS], &right].concat();
                    compare(&pcm, false);
                    let (asr, pauses) = compare(&pcm, true);
                    let text = &asr.segments[0].text;
                    let expected = text.find("早くおじいさん").unwrap();

                    let seam = pauses.iter().flat_map(|p| p.valleys.iter()).find(|valley| {
                        valley.start <= left.len() + 20 * SAMPLES_PER_MS
                            && valley.end >= left.len() + pause_ms.saturating_sub(20) * SAMPLES_PER_MS
                            && valley.start.abs_diff(left.len()) < 40 * SAMPLES_PER_MS
                    });
                    if pause_ms == 0 {
                        assert!(seam.is_none());
                    } else {
                        assert!(seam.is_some(), "{variant:?} {pause_ms} ms: {:?}", pauses.iter().map(|p| &p.valleys).collect::<Vec<_>>());
                        let anchor = pauses[0].anchors.iter().find(|a| a.byte == expected).unwrap();
                        let expected_ms: i64 = if pause_ms == 500 { 4500 } else { 4760 };
                        assert!((anchor.sample - expected_ms * 16).abs() <= 1, "{anchor:?}");
                        for dictionary in dictionaries {
                            let valley = seam.unwrap();
                            let center = (valley.start + valley.end) as i64 / 2;
                            let matching: Vec<_> = dictionary.pause_comma_boundaries(text)
                                .into_iter().filter(|cut| pauses[0].anchors.iter().any(|a| {
                                    a.byte == cut.byte && (a.sample - center).abs() <= 16_000
                                })).map(|cut| cut.byte).collect();
                            assert_eq!(matching, [expected], "{text}");
                        }
                    }
                }
                let pcm = [vec![0.0; 8_000], opening.clone()].concat();
                let (asr, pauses) = compare(&pcm, true);
                assert!(asr.text.contains("気象庁"));
                let start = asr.text.find("気象庁").unwrap();
                let syntax = dictionary.pause_comma_boundaries(&asr.segments[0].text);
                assert!(syntax.iter().all(|cut| !(start + 1..start + "気象庁".len()).contains(&cut.byte)));
                assert!(pauses.iter().flat_map(|p| &p.valleys).all(|valley| valley.start > 8_000));
            }
        }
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
            let engine = ReazonSpeechEngine::new(&source, &runtime_dir, variant, None).unwrap();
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
            assert!(result.segments[0].text.starts_with("気象庁"));
            assert_eq!(result.backend.kind, AsrBackendKind::Cpu);
            let silence = engine.transcribe(&[0.0; 16_000], &options).unwrap();
            assert!(silence.text.is_empty() && silence.segments.is_empty());
        }
    }
}

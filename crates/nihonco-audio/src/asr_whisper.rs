//! Thin safe Rust FFI over official `whisper.cpp` dynamic libraries (`libloading`).
//!
//! Architectural red lines:
//! - NO default MSVC static linking (`whisper-rs`).
//! - Dynamically loads `whisper.dll` + `ggml*.dll` + `ggml-base*.dll` and backend plugins
//!   (`ggml-vulkan*.dll`, `ggml-cuda*.dll`, `ggml-cpu*.dll`) from a runtime directory.
//! - Explicitly enumerates all GGML devices, prioritizes discrete GPUs (never blindly picking
//!   GPU 0 which may be Intel UHD iGPU on dual-GPU laptops), and reports exact active device name
//!   and explicit `fallback_reason` whenever falling back to CPU or iGPU.

use std::ffi::{c_char, c_float, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use libloading::Library;
use nihonco_core::dto::{
    AsrBackendInfo, AsrBackendKind, AsrBackendPreference, AsrOptions, AsrResult, AsrSegment,
    AsrStudyMode,
};
use nihonco_core::traits::{AsrEngine, AsrInputEvidence};
use nihonco_core::{CoreError, CoreResult};

const WHISPER_SAMPLING_GREEDY: c_int = 0;

/// Minimum RMS energy for 16kHz float32 PCM to be treated as speech rather than silence.
/// Prevents Whisper from hallucinating stock phrases ("ご視聴ありがとうございました") on silent mic clips.
const MIN_SPEECH_RMS: f32 = 1.0e-3;
/// Minimum speech buffer length (100ms at 16kHz).
const MIN_SPEECH_SAMPLES: usize = 1_600;

const GGML_BACKEND_DEVICE_TYPE_CPU: c_int = 0;
const GGML_BACKEND_DEVICE_TYPE_GPU: c_int = 1;
const GGML_BACKEND_DEVICE_TYPE_IGPU: c_int = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct WhisperAheads {
    n_heads: usize,
    heads: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WhisperContextParams {
    use_gpu: bool,
    flash_attn: bool,
    gpu_device: c_int,
    dtw_token_timestamps: bool,
    dtw_aheads_preset: c_int,
    dtw_n_top: c_int,
    dtw_aheads: WhisperAheads,
    dtw_mem_size: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WhisperGreedyParams {
    best_of: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WhisperBeamSearchParams {
    beam_size: c_int,
    patience: c_float,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WhisperVadParams {
    threshold: c_float,
    min_speech_duration_ms: c_int,
    min_silence_duration_ms: c_int,
    max_speech_duration_s: c_float,
    speech_pad_ms: c_int,
    samples_overlap: c_float,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WhisperFullParams {
    strategy: c_int,

    n_threads: c_int,
    n_max_text_ctx: c_int,
    offset_ms: c_int,
    duration_ms: c_int,

    translate: bool,
    no_context: bool,
    no_timestamps: bool,
    single_segment: bool,
    print_special: bool,
    print_progress: bool,
    print_realtime: bool,
    print_timestamps: bool,

    token_timestamps: bool,
    thold_pt: c_float,
    thold_ptsum: c_float,
    max_len: c_int,
    split_on_word: bool,
    max_tokens: c_int,

    debug_mode: bool,
    audio_ctx: c_int,

    tdrz_enable: bool,

    suppress_regex: *const c_char,

    initial_prompt: *const c_char,
    carry_initial_prompt: bool,
    prompt_tokens: *const i32,
    prompt_n_tokens: c_int,

    language: *const c_char,
    detect_language: bool,

    suppress_blank: bool,
    suppress_nst: bool,

    temperature: c_float,
    max_initial_ts: c_float,
    length_penalty: c_float,

    temperature_inc: c_float,
    entropy_thold: c_float,
    logprob_thold: c_float,
    no_speech_thold: c_float,

    greedy: WhisperGreedyParams,
    beam_search: WhisperBeamSearchParams,

    new_segment_callback: *const c_void,
    new_segment_callback_user_data: *mut c_void,

    progress_callback: *const c_void,
    progress_callback_user_data: *mut c_void,

    encoder_begin_callback: *const c_void,
    encoder_begin_callback_user_data: *mut c_void,

    abort_callback: *const c_void,
    abort_callback_user_data: *mut c_void,

    logits_filter_callback: *const c_void,
    logits_filter_callback_user_data: *mut c_void,

    grammar_rules: *const *const c_void,
    n_grammar_rules: usize,
    i_start_rule: usize,
    grammar_penalty: c_float,

    vad: bool,
    vad_model_path: *const c_char,
    vad_params: WhisperVadParams,
}

type FnWhisperVersion = unsafe extern "C" fn() -> *const c_char;
type FnContextDefaultParamsByRef = unsafe extern "C" fn() -> *mut WhisperContextParams;
type FnFreeContextParams = unsafe extern "C" fn(*mut WhisperContextParams);
type FnInitFromFileWithParams =
    unsafe extern "C" fn(*const c_char, WhisperContextParams) -> *mut c_void;
type FnWhisperFree = unsafe extern "C" fn(*mut c_void);
type FnFullDefaultParamsByRef = unsafe extern "C" fn(c_int) -> *mut WhisperFullParams;
type FnFreeFullParams = unsafe extern "C" fn(*mut WhisperFullParams);
type FnWhisperFull =
    unsafe extern "C" fn(*mut c_void, WhisperFullParams, *const c_float, c_int) -> c_int;
type FnFullNSegments = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnFullGetSegmentText = unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char;
type FnFullGetSegmentT0 = unsafe extern "C" fn(*mut c_void, c_int) -> i64;
type FnFullGetSegmentT1 = unsafe extern "C" fn(*mut c_void, c_int) -> i64;

type FnGgmlLoadAllFromPath = unsafe extern "C" fn(*const c_char);
type FnGgmlLoad = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type FnGgmlDevCount = unsafe extern "C" fn() -> usize;
type FnGgmlDevGet = unsafe extern "C" fn(usize) -> *mut c_void;

type FnGgmlDevName = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type FnGgmlDevDesc = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type FnGgmlDevType = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnGgmlDevMemory = unsafe extern "C" fn(*mut c_void, *mut usize, *mut usize);

struct WhisperSymbols {
    version: FnWhisperVersion,
    ctx_default_params_by_ref: FnContextDefaultParamsByRef,
    free_ctx_params: FnFreeContextParams,
    init_from_file_with_params: FnInitFromFileWithParams,
    whisper_free: FnWhisperFree,
    full_default_params_by_ref: FnFullDefaultParamsByRef,
    free_full_params: FnFreeFullParams,
    whisper_full: FnWhisperFull,
    full_n_segments: FnFullNSegments,
    full_get_segment_text: FnFullGetSegmentText,
    full_get_segment_t0: FnFullGetSegmentT0,
    full_get_segment_t1: FnFullGetSegmentT1,
}

impl WhisperSymbols {
    unsafe fn load(lib: &Library) -> CoreResult<Self> {
        macro_rules! sym {
            ($name:literal, $ty:ty) => {
                *lib.get::<$ty>($name).map_err(|e| {
                    CoreError::Asr(format!(
                        "missing symbol '{}' in whisper library: {e}",
                        String::from_utf8_lossy($name)
                    ))
                })?
            };
        }

        Ok(Self {
            version: sym!(b"whisper_version\0", FnWhisperVersion),
            ctx_default_params_by_ref: sym!(
                b"whisper_context_default_params_by_ref\0",
                FnContextDefaultParamsByRef
            ),
            free_ctx_params: sym!(b"whisper_free_context_params\0", FnFreeContextParams),
            init_from_file_with_params: sym!(
                b"whisper_init_from_file_with_params\0",
                FnInitFromFileWithParams
            ),
            whisper_free: sym!(b"whisper_free\0", FnWhisperFree),
            full_default_params_by_ref: sym!(
                b"whisper_full_default_params_by_ref\0",
                FnFullDefaultParamsByRef
            ),
            free_full_params: sym!(b"whisper_free_params\0", FnFreeFullParams),
            whisper_full: sym!(b"whisper_full\0", FnWhisperFull),
            full_n_segments: sym!(b"whisper_full_n_segments\0", FnFullNSegments),
            full_get_segment_text: sym!(b"whisper_full_get_segment_text\0", FnFullGetSegmentText),
            full_get_segment_t0: sym!(b"whisper_full_get_segment_t0\0", FnFullGetSegmentT0),
            full_get_segment_t1: sym!(b"whisper_full_get_segment_t1\0", FnFullGetSegmentT1),
        })
    }
}

/// Discovered GGML backend device entry.
#[derive(Debug, Clone)]
pub struct DiscoveredDevice {
    pub name: String,
    pub description: String,
    pub kind: AsrBackendKind,
    pub is_discrete_gpu: bool,
    /// Sequential GPU index matching `whisper.cpp`'s `params.gpu_device` counter
    /// (counts only `GPU` and `IGPU` devices in GGML registry order).
    pub whisper_gpu_index: Option<i32>,
    pub total_vram_bytes: usize,
}

/// Configuration for initializing `WhisperDynamicEngine`.
#[derive(Debug, Clone)]
pub struct WhisperConfig {
    /// Directory containing `whisper.dll`, `ggml*.dll`, `ggml-base*.dll`, and backend DLLs
    /// (e.g., `.dev-runtime/whisper/vulkan` or a hot-plugged CUDA runtime directory).
    pub runtime_dir: PathBuf,
    /// Path to GGML Whisper model file (e.g., `ggml-small-q5_1.bin`).
    pub model_path: PathBuf,
    /// Requested backend preference (`Auto`, `Vulkan`, `Cuda`, `Cpu`).
    pub backend_preference: AsrBackendPreference,
    /// Number of CPU threads used during pre/post-processing or CPU fallback (0 = auto).
    pub n_threads: i32,
    /// Enable flash attention on GPU backends (enabled by default).
    pub flash_attn: bool,
}

struct WhisperCtxHolder {
    ctx: *mut c_void,
}

unsafe impl Send for WhisperCtxHolder {}

/// In-process `whisper.cpp` ASR engine over official dynamic libraries.
pub struct WhisperDynamicEngine {
    version: String,
    backend_info: AsrBackendInfo,
    discovered_devices: Vec<DiscoveredDevice>,
    n_threads: i32,
    // Drop order: free whisper_context first to reclaim 100% of model RAM & GPU VRAM.
    // DLL handles are intentionally kept mapped for process lifetime in Drop to avoid
    // Windows FreeLibrary teardown races with Vulkan/CUDA static destructors (0xC0000005).
    ctx: Mutex<WhisperCtxHolder>,
    syms: WhisperSymbols,
    loaded_libs: Mutex<Vec<Library>>,
}

unsafe impl Send for WhisperDynamicEngine {}
unsafe impl Sync for WhisperDynamicEngine {}

impl Drop for WhisperDynamicEngine {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.ctx.lock() {
            if !guard.ctx.is_null() {
                unsafe {
                    (self.syms.whisper_free)(guard.ctx);
                }
                guard.ctx = std::ptr::null_mut();
            }
        }
        if let Ok(mut libs) = self.loaded_libs.lock() {
            for lib in libs.drain(..) {
                std::mem::forget(lib);
            }
        }
    }
}

impl WhisperDynamicEngine {
    /// Loads `whisper.cpp` dynamic libraries from `config.runtime_dir`, explicitly enumerates
    /// GPU/CPU backends, selects the best discrete GPU when available, and loads `config.model_path`.
    pub fn new(config: WhisperConfig) -> CoreResult<Self> {
        if !config.runtime_dir.is_dir() {
            return Err(CoreError::Asr(format!(
                "whisper runtime directory not found: '{}'",
                config.runtime_dir.display()
            )));
        }
        if !config.model_path.is_file() {
            return Err(CoreError::Asr(format!(
                "whisper model file not found: '{}'",
                config.model_path.display()
            )));
        }

        let ggml_base_path = find_first_existing(
            &config.runtime_dir,
            &["ggml-base-whisper.dll", "ggml-base.dll"],
        )
        .ok_or_else(|| {
            CoreError::Asr(format!(
                "missing ggml-base DLL in '{}'",
                config.runtime_dir.display()
            ))
        })?;

        let ggml_path = find_first_existing(&config.runtime_dir, &["ggml-whisper.dll", "ggml.dll"])
            .ok_or_else(|| {
                CoreError::Asr(format!(
                    "missing ggml DLL in '{}'",
                    config.runtime_dir.display()
                ))
            })?;

        let whisper_path = config.runtime_dir.join("whisper.dll");
        if !whisper_path.is_file() {
            return Err(CoreError::Asr(format!(
                "missing whisper.dll in '{}'",
                config.runtime_dir.display()
            )));
        }

        // Pre-load optional sibling GPU runtime DLLs (e.g. cudart64_12.dll, cublasLt64_12.dll,
        // cublas64_12.dll) in dependency order so `ggml_backend_load_all_from_path` resolves
        // `ggml-cuda.dll` reliably without mutating the process-wide PATH or DLL directory.
        let mut loaded_libs = preload_cuda_runtime_deps(&config.runtime_dir);

        // Load sibling DLLs with altered search path on Windows so nested runtime DLLs
        // resolve strictly from `config.runtime_dir`.
        let ggml_base_lib = load_library_isolated(&ggml_base_path)?;
        let ggml_lib = load_library_isolated(&ggml_path)?;
        let whisper_lib = load_library_isolated(&whisper_path)?;

        // Register all GGML dynamic backends in `config.runtime_dir`.
        load_ggml_backends(&ggml_lib, &config.runtime_dir)?;

        // Enumerate every registered device so we pick discrete GPU explicitly.
        let discovered = enumerate_ggml_devices(&ggml_lib, &ggml_base_lib)?;
        let (use_gpu, gpu_device, backend_info) =
            select_backend(&discovered, config.backend_preference);

        let syms = unsafe { WhisperSymbols::load(&whisper_lib)? };
        let version = unsafe {
            let ptr = (syms.version)();
            if ptr.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        };

        // Initialize Whisper context with selected device.
        let cparams_ptr = unsafe { (syms.ctx_default_params_by_ref)() };
        if cparams_ptr.is_null() {
            return Err(CoreError::Asr(
                "whisper_context_default_params_by_ref returned NULL".into(),
            ));
        }
        let mut cparams = unsafe { *cparams_ptr };
        unsafe {
            (syms.free_ctx_params)(cparams_ptr);
        }

        cparams.use_gpu = use_gpu;
        cparams.flash_attn = use_gpu && config.flash_attn;
        cparams.gpu_device = gpu_device;

        let model_c = path_to_cstring(&config.model_path)?;
        let ctx_ptr = unsafe { (syms.init_from_file_with_params)(model_c.as_ptr(), cparams) };
        if ctx_ptr.is_null() {
            return Err(CoreError::Asr(format!(
                "whisper_init_from_file_with_params failed for '{}' (backend={:?}, gpu_device={})",
                config.model_path.display(),
                backend_info.kind,
                gpu_device
            )));
        }

        let n_threads = if config.n_threads > 0 {
            config.n_threads
        } else {
            std::thread::available_parallelism()
                .map(|n| (n.get().min(8)) as i32)
                .unwrap_or(4)
        };

        loaded_libs.push(ggml_base_lib);
        loaded_libs.push(ggml_lib);
        loaded_libs.push(whisper_lib);

        Ok(Self {
            version,
            backend_info,
            discovered_devices: discovered,
            n_threads,
            ctx: Mutex::new(WhisperCtxHolder { ctx: ctx_ptr }),
            syms,
            loaded_libs: Mutex::new(loaded_libs),
        })
    }

    pub fn whisper_version(&self) -> &str {
        &self.version
    }

    pub fn discovered_devices(&self) -> &[DiscoveredDevice] {
        &self.discovered_devices
    }
}

impl AsrEngine for WhisperDynamicEngine {
    fn active_backend(&self) -> AsrBackendInfo {
        self.backend_info.clone()
    }

    fn transcribe(&self, pcm_16k: &[f32], opts: &AsrOptions) -> CoreResult<AsrResult> {
        self.recognize(pcm_16k, opts, None)
    }

    fn transcribe_segment(
        &self,
        pcm_16k: &[f32],
        opts: &AsrOptions,
        evidence: AsrInputEvidence,
    ) -> CoreResult<AsrResult> {
        match evidence {
            AsrInputEvidence::RawPtt => self.transcribe(pcm_16k, opts),
            AsrInputEvidence::Endpointed { speech_ms } => {
                self.recognize(pcm_16k, opts, Some(speech_ms))
            }
        }
    }
}
impl WhisperDynamicEngine {
    pub fn warmup(&self) -> CoreResult<u32> {
        let tone: Vec<_> = (0..4000)
            .map(|i| (i as f32 * std::f32::consts::TAU * 220.0 / 16000.0).sin() * 0.00001)
            .collect();
        Ok(self
            .recognize(&tone, &AsrOptions::default(), Some(250))?
            .elapsed_ms)
    }

    fn recognize(
        &self,
        pcm_16k: &[f32],
        opts: &AsrOptions,
        speech_ms: Option<u32>,
    ) -> CoreResult<AsrResult> {
        if pcm_16k.is_empty() {
            return Err(CoreError::InvalidInput(
                "ASR PCM buffer cannot be empty".into(),
            ));
        }

        let study_word = opts.study_mode == AsrStudyMode::JpKana;
        let pcm_16k = if study_word && speech_ms.is_none() {
            trim_study_silence(pcm_16k)
        } else {
            pcm_16k
        };

        // Fast silence / ultra-short guard to avoid Whisper hallucinations on silent clips.
        if speech_ms.map_or_else(
            || is_silence_or_too_short(pcm_16k),
            |ms| ms < 100 || pcm_16k.len() < 1600,
        ) {
            return Ok(AsrResult {
                text: String::new(),
                segments: Vec::new(),
                backend: self.backend_info.clone(),
                elapsed_ms: 0,
            });
        }

        let started = Instant::now();

        let guard = self
            .ctx
            .lock()
            .map_err(|e| CoreError::Asr(format!("whisper mutex poisoned: {e}")))?;

        let params_ptr = unsafe { (self.syms.full_default_params_by_ref)(WHISPER_SAMPLING_GREEDY) };
        if params_ptr.is_null() {
            return Err(CoreError::Asr(
                "whisper_full_default_params_by_ref returned NULL".into(),
            ));
        }
        let mut params = unsafe { *params_ptr };
        unsafe {
            (self.syms.free_full_params)(params_ptr);
        }

        let decode = resolve_whisper_decode_options(
            &opts.language,
            opts.initial_prompt.as_deref(),
            study_word,
        )?;

        params.n_threads = self.n_threads;
        params.translate = opts.translate;
        params.no_context = true;
        params.single_segment = study_word;
        params.print_special = false;
        params.print_progress = false;
        params.print_realtime = false;
        params.print_timestamps = false;
        params.suppress_blank = true;
        params.suppress_nst = true;
        params.language = decode.language.as_ptr();
        params.detect_language = decode.detect_language;
        params.initial_prompt = decode
            .initial_prompt
            .as_ref()
            .map_or(std::ptr::null(), |prompt| prompt.as_ptr());

        let n_samples = i32::try_from(pcm_16k.len()).map_err(|_| {
            CoreError::InvalidInput("audio buffer too large for whisper_full".into())
        })?;

        let rc =
            unsafe { (self.syms.whisper_full)(guard.ctx, params, pcm_16k.as_ptr(), n_samples) };
        // The decode options own the C strings used by whisper_full.
        drop(decode);

        if rc != 0 {
            return Err(CoreError::Asr(format!(
                "whisper_full failed with code {rc}"
            )));
        }

        let n_segments = unsafe { (self.syms.full_n_segments)(guard.ctx) }.max(0);
        let mut segments = Vec::with_capacity(n_segments as usize);
        let mut full_text = String::new();

        for i in 0..n_segments {
            let text_ptr = unsafe { (self.syms.full_get_segment_text)(guard.ctx, i) };
            let seg_text = if text_ptr.is_null() {
                String::new()
            } else {
                unsafe {
                    CStr::from_ptr(text_ptr)
                        .to_string_lossy()
                        .trim()
                        .to_string()
                }
            };
            // whisper_full_get_segment_t0/t1 return centiseconds (10ms units).
            let t0_ms =
                (unsafe { (self.syms.full_get_segment_t0)(guard.ctx, i) }.max(0) * 10) as u32;
            let t1_ms =
                (unsafe { (self.syms.full_get_segment_t1)(guard.ctx, i) }.max(0) * 10) as u32;
            if !seg_text.is_empty() {
                full_text.push_str(&seg_text);
                segments.push(AsrSegment {
                    start_ms: t0_ms,
                    end_ms: t1_ms,
                    text: seg_text,
                    intonation: None,
                });
            }
        }

        let elapsed_ms = started.elapsed().as_millis() as u32;
        Ok(AsrResult {
            text: full_text,
            segments,
            backend: self.backend_info.clone(),
            elapsed_ms,
        })
    }
}

fn preload_cuda_runtime_deps(runtime_dir: &Path) -> Vec<Library> {
    let mut libs = Vec::new();
    let Ok(entries) = std::fs::read_dir(runtime_dir) else {
        return libs;
    };
    let mut dlls: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                let lower = n.to_ascii_lowercase();
                lower.ends_with(".dll")
                    && (lower.starts_with("cudart")
                        || lower.starts_with("cublaslt")
                        || lower.starts_with("cublas"))
            })
        })
        .collect();
    // Load in dependency order: cudart -> cublasLt -> cublas
    dlls.sort_by_key(|p| {
        let lower = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if lower.starts_with("cudart") {
            0
        } else if lower.starts_with("cublaslt") {
            1
        } else {
            2
        }
    });
    for dll in dlls {
        if let Ok(lib) = load_library_isolated(&dll) {
            libs.push(lib);
        }
    }
    libs
}

fn load_library_isolated(path: &Path) -> CoreResult<Library> {
    #[cfg(windows)]
    {
        // LOAD_WITH_ALTERED_SEARCH_PATH (0x0000_0008): resolves sibling DLL dependencies
        // from the DLL's own directory before system paths.
        const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;
        let win_lib = unsafe {
            libloading::os::windows::Library::load_with_flags(path, LOAD_WITH_ALTERED_SEARCH_PATH)
        }
        .map_err(|e| CoreError::Asr(format!("failed to load '{}': {e}", path.display())))?;
        Ok(win_lib.into())
    }
    #[cfg(not(windows))]
    {
        unsafe { Library::new(path) }
            .map_err(|e| CoreError::Asr(format!("failed to load '{}': {e}", path.display())))
    }
}

fn load_ggml_backends(ggml_lib: &Library, runtime_dir: &Path) -> CoreResult<()> {
    let dir_c = path_to_cstring(runtime_dir)?;
    let dev_count_fn = unsafe {
        *ggml_lib
            .get::<FnGgmlDevCount>(b"ggml_backend_dev_count\0")
            .map_err(|e| CoreError::Asr(format!("missing ggml_backend_dev_count: {e}")))?
    };

    // 1. Standard ggml auto-discovery in `runtime_dir`.
    if let Ok(load_all_from_path) =
        unsafe { ggml_lib.get::<FnGgmlLoadAllFromPath>(b"ggml_backend_load_all_from_path\0") }
    {
        unsafe {
            load_all_from_path(dir_c.as_ptr());
        }
    }

    // 2. Explicitly load custom-named backend DLLs (e.g. `ggml-vulkan-whisper.dll` from
    //    Whisper.net.Runtime.Vulkan or hot-plugged `ggml-cuda.dll`) if not already registered.
    if let Ok(load_one) = unsafe { ggml_lib.get::<FnGgmlLoad>(b"ggml_backend_load\0") } {
        if let Ok(entries) = std::fs::read_dir(runtime_dir) {
            let mut backend_dlls: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                        return false;
                    };
                    let lower = name.to_ascii_lowercase();
                    lower.ends_with(".dll")
                        && (lower.starts_with("ggml-vulkan")
                            || lower.starts_with("ggml-cuda")
                            || lower.starts_with("ggml-cpu"))
                })
                .collect();
            backend_dlls.sort();

            let before = unsafe { dev_count_fn() };
            // If standard scan registered 0 devices (common with `-whisper.dll` suffix) or
            // skipped a Vulkan/CUDA DLL, explicitly register each backend DLL.
            if before == 0 {
                for dll in &backend_dlls {
                    if let Ok(c) = path_to_cstring(dll) {
                        unsafe {
                            load_one(c.as_ptr());
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

fn enumerate_ggml_devices(
    ggml_lib: &Library,
    ggml_base_lib: &Library,
) -> CoreResult<Vec<DiscoveredDevice>> {
    let dev_count_fn = unsafe {
        *ggml_lib
            .get::<FnGgmlDevCount>(b"ggml_backend_dev_count\0")
            .map_err(|e| CoreError::Asr(format!("missing ggml_backend_dev_count: {e}")))?
    };
    let dev_get_fn = unsafe {
        *ggml_lib
            .get::<FnGgmlDevGet>(b"ggml_backend_dev_get\0")
            .map_err(|e| CoreError::Asr(format!("missing ggml_backend_dev_get: {e}")))?
    };
    let dev_name_fn = unsafe {
        *ggml_base_lib
            .get::<FnGgmlDevName>(b"ggml_backend_dev_name\0")
            .map_err(|e| CoreError::Asr(format!("missing ggml_backend_dev_name: {e}")))?
    };
    let dev_desc_fn = unsafe {
        *ggml_base_lib
            .get::<FnGgmlDevDesc>(b"ggml_backend_dev_description\0")
            .map_err(|e| CoreError::Asr(format!("missing ggml_backend_dev_description: {e}")))?
    };
    let dev_type_fn = unsafe {
        *ggml_base_lib
            .get::<FnGgmlDevType>(b"ggml_backend_dev_type\0")
            .map_err(|e| CoreError::Asr(format!("missing ggml_backend_dev_type: {e}")))?
    };
    let dev_mem_fn = unsafe {
        ggml_base_lib
            .get::<FnGgmlDevMemory>(b"ggml_backend_dev_memory\0")
            .ok()
            .map(|s| *s)
    };

    let count = unsafe { dev_count_fn() };
    let mut devices = Vec::with_capacity(count);
    let mut gpu_counter: i32 = 0;

    for i in 0..count {
        let dev = unsafe { dev_get_fn(i) };
        if dev.is_null() {
            continue;
        }
        let name = unsafe {
            let p = dev_name_fn(dev);
            if p.is_null() {
                format!("dev{i}")
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };
        let description = unsafe {
            let p = dev_desc_fn(dev);
            if p.is_null() {
                name.clone()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };
        let dtype = unsafe { dev_type_fn(dev) };

        let mut total_vram = 0usize;
        if let Some(mem_fn) = dev_mem_fn {
            let mut free_mem = 0usize;
            unsafe {
                mem_fn(dev, &mut free_mem, &mut total_vram);
            }
        }

        let is_gpu_slot =
            dtype == GGML_BACKEND_DEVICE_TYPE_GPU || dtype == GGML_BACKEND_DEVICE_TYPE_IGPU;
        let whisper_gpu_index = if is_gpu_slot {
            let idx = gpu_counter;
            gpu_counter += 1;
            Some(idx)
        } else {
            None
        };

        let upper_name = name.to_ascii_uppercase();
        let kind = if upper_name.starts_with("CUDA") {
            AsrBackendKind::Cuda
        } else if upper_name.starts_with("VULKAN") {
            AsrBackendKind::Vulkan
        } else if dtype == GGML_BACKEND_DEVICE_TYPE_CPU {
            AsrBackendKind::Cpu
        } else {
            AsrBackendKind::Vulkan
        };

        let lower_desc = description.to_ascii_lowercase();
        let looks_software_or_igpu = lower_desc.contains("basic render")
            || lower_desc.contains("llvmpipe")
            || lower_desc.contains("swiftshader")
            || lower_desc.contains("uhd graphics")
            || lower_desc.contains("iris");
        let is_discrete_gpu = dtype == GGML_BACKEND_DEVICE_TYPE_GPU && !looks_software_or_igpu;

        devices.push(DiscoveredDevice {
            name,
            description,
            kind,
            is_discrete_gpu,
            whisper_gpu_index,
            total_vram_bytes: total_vram,
        });
    }

    Ok(devices)
}

fn select_backend(
    devices: &[DiscoveredDevice],
    pref: AsrBackendPreference,
) -> (bool, i32, AsrBackendInfo) {
    let cpu_desc = devices
        .iter()
        .find(|d| d.kind == AsrBackendKind::Cpu)
        .map(|d| d.description.clone())
        .unwrap_or_else(|| "CPU".to_string());

    if pref == AsrBackendPreference::Cpu {
        return (
            false,
            0,
            AsrBackendInfo {
                kind: AsrBackendKind::Cpu,
                device_name: cpu_desc,
                is_discrete_gpu: false,
                fallback_reason: Some("configured to CPU mode".into()),
            },
        );
    }

    let gpu_candidates: Vec<&DiscoveredDevice> = devices
        .iter()
        .filter(|d| d.whisper_gpu_index.is_some())
        .collect();

    let pick_best = |filter_kind: Option<AsrBackendKind>| -> Option<&DiscoveredDevice> {
        gpu_candidates
            .iter()
            .copied()
            .filter(|d| filter_kind.is_none_or(|k| d.kind == k))
            .max_by_key(|d| {
                (
                    // 1st priority: discrete GPU over integrated GPU
                    u8::from(d.is_discrete_gpu),
                    // 2nd priority in Auto mode: CUDA (if explicitly installed) over Vulkan
                    u8::from(d.kind == AsrBackendKind::Cuda),
                    // 3rd priority: largest VRAM
                    d.total_vram_bytes,
                )
            })
    };

    let selected = match pref {
        AsrBackendPreference::Cuda => pick_best(Some(AsrBackendKind::Cuda)),
        AsrBackendPreference::Vulkan => pick_best(Some(AsrBackendKind::Vulkan)),
        AsrBackendPreference::Auto => pick_best(None),
        AsrBackendPreference::Cpu => None,
    };

    if let Some(dev) = selected {
        let gpu_idx = dev.whisper_gpu_index.unwrap_or(0);
        let fallback_reason = if !dev.is_discrete_gpu {
            Some("no discrete GPU found; using integrated GPU".into())
        } else {
            None
        };
        return (
            true,
            gpu_idx,
            AsrBackendInfo {
                kind: dev.kind,
                device_name: format!("{} ({})", dev.description, dev.name),
                is_discrete_gpu: dev.is_discrete_gpu,
                fallback_reason,
            },
        );
    }

    // Never silently fall back to CPU — always report explicit fallback_reason.
    (
        false,
        0,
        AsrBackendInfo {
            kind: AsrBackendKind::Cpu,
            device_name: cpu_desc,
            is_discrete_gpu: false,
            fallback_reason: Some(format!(
                "requested backend {pref:?} unavailable in runtime directory; fell back to CPU"
            )),
        },
    )
}

/// Returns `true` when 16kHz PCM audio is too short (<100ms) or below the RMS silence floor.
pub fn is_silence_or_too_short(pcm_16k: &[f32]) -> bool {
    if pcm_16k.len() < MIN_SPEECH_SAMPLES {
        return true;
    }
    let sum_sq: f64 = pcm_16k
        .iter()
        .map(|&s| {
            let v = f64::from(s);
            v * v
        })
        .sum();
    let rms = (sum_sq / pcm_16k.len() as f64).sqrt() as f32;
    rms < MIN_SPEECH_RMS
}

/// Keeps an 80 ms margin around speech, using frame RMS so single clicks do not anchor it.
fn trim_study_silence(samples: &[f32]) -> &[f32] {
    const FRAME: usize = 160;
    const MARGIN: usize = 8 * FRAME;
    let voiced = |frame: &[f32]| {
        frame.iter().map(|s| s * s).sum::<f32>() >= MIN_SPEECH_RMS.powi(2) * frame.len() as f32
    };
    let mut frames = samples.chunks(FRAME).enumerate();
    let Some((first, frame)) = frames.find(|(_, frame)| voiced(frame)) else {
        return &[];
    };
    let end = frames
        .rfind(|(_, frame)| voiced(frame))
        .map_or(first * FRAME + frame.len(), |(index, frame)| {
            index * FRAME + frame.len()
        });
    &samples[(first * FRAME).saturating_sub(MARGIN)..(end + MARGIN).min(samples.len())]
}

struct WhisperDecodeOptions {
    language: CString,
    detect_language: bool,
    initial_prompt: Option<CString>,
}

fn resolve_whisper_decode_options(
    language: &str,
    prompt: Option<&str>,
    study_word: bool,
) -> CoreResult<WhisperDecodeOptions> {
    let language = language.trim();
    let is_auto_language = language.eq_ignore_ascii_case("auto");
    let language = match language {
        "" => "ja",
        _ if is_auto_language => "auto",
        _ => language,
    };
    let language = CString::new(language)
        .map_err(|_| CoreError::InvalidInput("language contains interior NUL".into()))?;
    let initial_prompt = if study_word || is_auto_language {
        None
    } else {
        prompt
            .map(str::trim)
            .filter(|prompt| !prompt.is_empty())
            .map(|prompt| {
                CString::new(prompt)
                    .map_err(|_| CoreError::InvalidInput("initial_prompt contains NUL".into()))
            })
            .transpose()?
    };
    Ok(WhisperDecodeOptions {
        language,
        // The flag returns after detection. The "auto" language detects and then decodes.
        detect_language: false,
        initial_prompt,
    })
}

fn find_first_existing(dir: &Path, candidates: &[&str]) -> Option<PathBuf> {
    candidates
        .iter()
        .map(|name| dir.join(name))
        .find(|p| p.is_file())
}

fn path_to_cstring(path: &Path) -> CoreResult<CString> {
    let s = path
        .to_str()
        .ok_or_else(|| CoreError::Asr(format!("path is not valid UTF-8: {}", path.display())))?;
    CString::new(s)
        .map_err(|_| CoreError::Asr(format!("path contains interior NUL: {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_backend_prioritizes_discrete_rtx_over_intel_igpu() {
        let devices = vec![
            DiscoveredDevice {
                name: "Vulkan0".into(),
                description: "Intel(R) UHD Graphics".into(),
                kind: AsrBackendKind::Vulkan,
                is_discrete_gpu: false,
                whisper_gpu_index: Some(0),
                total_vram_bytes: 128 * 1024 * 1024,
            },
            DiscoveredDevice {
                name: "Vulkan1".into(),
                description: "NVIDIA GeForce RTX 4060 Laptop GPU".into(),
                kind: AsrBackendKind::Vulkan,
                is_discrete_gpu: true,
                whisper_gpu_index: Some(1),
                total_vram_bytes: 8 * 1024 * 1024 * 1024,
            },
            DiscoveredDevice {
                name: "CPU".into(),
                description: "CPU".into(),
                kind: AsrBackendKind::Cpu,
                is_discrete_gpu: false,
                whisper_gpu_index: None,
                total_vram_bytes: 0,
            },
        ];

        let (use_gpu, idx, info) = select_backend(&devices, AsrBackendPreference::Vulkan);
        assert!(use_gpu);
        assert_eq!(
            idx, 1,
            "must pick RTX 4060 at gpu_device=1, NOT Intel UHD at 0"
        );
        assert!(info.is_discrete_gpu);
        assert!(info.device_name.contains("RTX 4060"));
        assert!(info.fallback_reason.is_none());

        // Missing CUDA must explicitly report fallback_reason (never silent CPU fallback)
        let (use_gpu2, _, info2) = select_backend(&devices, AsrBackendPreference::Cuda);
        assert!(!use_gpu2);
        assert_eq!(info2.kind, AsrBackendKind::Cpu);
        assert!(info2.fallback_reason.is_some());
    }

    #[test]
    fn silence_guard() {
        // Too short (<100ms)
        assert!(is_silence_or_too_short(&vec![0.5; 400]));
        // Pure silence (1 second of zeros)
        assert!(is_silence_or_too_short(&vec![0.0; 16_000]));
        // Tiny DC/noise floor
        assert!(is_silence_or_too_short(&vec![1e-4; 16_000]));
        // Real signal passes
        let tone: Vec<f32> = (0..16_000)
            .map(|i| (2.0 * std::f32::consts::PI * 300.0 * i as f32 / 16_000.0).sin() * 0.1)
            .collect();
        assert!(!is_silence_or_too_short(&tone));
    }

    #[test]
    fn whisper_decode_defaults_and_normalizes_language() {
        for (language, expected) in [("", "ja"), ("  ", "ja"), ("  zh-TW  ", "zh-TW")] {
            let decoded = resolve_whisper_decode_options(language, Some("  "), false).unwrap();
            assert_eq!(decoded.language.to_str().unwrap(), expected);
            assert!(!decoded.detect_language);
            assert!(decoded.initial_prompt.is_none());
        }
        for language in ["auto", "AUTO", "  AuTo  "] {
            let decoded =
                resolve_whisper_decode_options(language, Some("日本語会話"), false).unwrap();
            assert_eq!(decoded.language.to_str().unwrap(), "auto");
            assert!(!decoded.detect_language);
            assert!(decoded.initial_prompt.is_none());
        }
        assert!(matches!(
            resolve_whisper_decode_options("j\0a", None, false),
            Err(CoreError::InvalidInput(_))
        ));
    }

    #[test]
    fn whisper_decode_keeps_valid_prompts_only_for_explicit_language_without_study_mode() {
        for language in ["ja", "zh"] {
            let decoded =
                resolve_whisper_decode_options(language, Some("  日本語会話  "), false).unwrap();
            assert_eq!(decoded.language.to_str().unwrap(), language);
            assert!(!decoded.detect_language);
            assert_eq!(
                decoded.initial_prompt.unwrap().to_str().unwrap(),
                "日本語会話"
            );
            assert!(matches!(
                resolve_whisper_decode_options(language, Some("a\0b"), false),
                Err(CoreError::InvalidInput(_))
            ));
            let study =
                resolve_whisper_decode_options(language, Some("日本語会話"), true).unwrap();
            assert!(study.initial_prompt.is_none());
        }
    }
}

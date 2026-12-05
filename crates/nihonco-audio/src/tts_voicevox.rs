//! Built-in `voicevox_core` 0.16.x TTS engine loaded dynamically via `libloading`.
//!
//! Key V2 design guarantees:
//! - Zero compile-time `.lib` dependency (workspace compiles cleanly before `.dev-runtime` is fetched).
//! - Lazy on-demand `.vvm` loading: startup scans `.vvm` metadata without retaining ONNX weights in RAM.
//! - Real idle unloading via `voicevox_synthesizer_unload_voice_model` to reclaim memory when idle.
//! - Safe RAII memory management for every C-allocated JSON / WAV buffer and opaque handle.

use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use libloading::Library;
use nihonco_core::dto::{RubySpan, SpeakerInfo, SpeakerStyle, TtsRequest};
use nihonco_core::jp::reading_assist::ruby_for_excerpt;
use nihonco_core::traits::TtsEngine;
use nihonco_core::{CoreError, CoreResult};
use serde::Deserialize;

use crate::wav;

const VOICEVOX_RESULT_OK: i32 = 0;
const VOICEVOX_ACCELERATION_MODE_CPU: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct VoicevoxLoadOnnxruntimeOptions {
    filename: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VoicevoxInitializeOptions {
    acceleration_mode: i32,
    cpu_num_threads: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VoicevoxSynthesisOptions {
    enable_interrogative_upspeak: bool,
}

type FnGetVersion = unsafe extern "C" fn() -> *const c_char;
type FnErrorMessage = unsafe extern "C" fn(i32) -> *const c_char;
type FnOnnxLoadOnce =
    unsafe extern "C" fn(VoicevoxLoadOnnxruntimeOptions, *mut *const c_void) -> i32;
type FnOpenJtalkNew = unsafe extern "C" fn(*const c_char, *mut *mut c_void) -> i32;
type FnOpenJtalkDelete = unsafe extern "C" fn(*mut c_void);
type FnSynthNew = unsafe extern "C" fn(
    *const c_void,
    *const c_void,
    VoicevoxInitializeOptions,
    *mut *mut c_void,
) -> i32;
type FnSynthDelete = unsafe extern "C" fn(*mut c_void);
type FnModelOpen = unsafe extern "C" fn(*const c_char, *mut *mut c_void) -> i32;
type FnModelId = unsafe extern "C" fn(*const c_void, *mut [u8; 16]);
type FnModelMetasJson = unsafe extern "C" fn(*const c_void) -> *mut c_char;
type FnModelDelete = unsafe extern "C" fn(*mut c_void);
type FnLoadModel = unsafe extern "C" fn(*const c_void, *const c_void) -> i32;
type FnUnloadModel = unsafe extern "C" fn(*const c_void, *const [u8; 16]) -> i32;
type FnIsLoadedModel = unsafe extern "C" fn(*const c_void, *const [u8; 16]) -> bool;
type FnCreateAudioQuery =
    unsafe extern "C" fn(*const c_void, *const c_char, u32, *mut *mut c_char) -> i32;
type FnSynthesis = unsafe extern "C" fn(
    *const c_void,
    *const c_char,
    u32,
    VoicevoxSynthesisOptions,
    *mut usize,
    *mut *mut u8,
) -> i32;
type FnJsonFree = unsafe extern "C" fn(*mut c_char);
type FnWavFree = unsafe extern "C" fn(*mut u8);

struct VoicevoxSymbols {
    get_version: FnGetVersion,
    error_message: FnErrorMessage,
    onnx_load_once: FnOnnxLoadOnce,
    open_jtalk_new: FnOpenJtalkNew,
    open_jtalk_delete: FnOpenJtalkDelete,
    synth_new: FnSynthNew,
    synth_delete: FnSynthDelete,
    model_open: FnModelOpen,
    model_id: FnModelId,
    model_metas_json: FnModelMetasJson,
    model_delete: FnModelDelete,
    load_model: FnLoadModel,
    unload_model: FnUnloadModel,
    is_loaded_model: FnIsLoadedModel,
    create_audio_query: FnCreateAudioQuery,
    synthesis: FnSynthesis,
    json_free: FnJsonFree,
    wav_free: FnWavFree,
}

impl VoicevoxSymbols {
    unsafe fn load(lib: &Library) -> CoreResult<Self> {
        macro_rules! sym {
            ($name:literal, $ty:ty) => {
                *lib.get::<$ty>($name).map_err(|e| {
                    CoreError::Tts(format!(
                        "missing symbol '{}' in voicevox_core library: {e}",
                        String::from_utf8_lossy($name)
                    ))
                })?
            };
        }

        Ok(Self {
            get_version: sym!(b"voicevox_get_version\0", FnGetVersion),
            error_message: sym!(b"voicevox_error_result_to_message\0", FnErrorMessage),
            onnx_load_once: sym!(b"voicevox_onnxruntime_load_once\0", FnOnnxLoadOnce),
            open_jtalk_new: sym!(b"voicevox_open_jtalk_rc_new\0", FnOpenJtalkNew),
            open_jtalk_delete: sym!(b"voicevox_open_jtalk_rc_delete\0", FnOpenJtalkDelete),
            synth_new: sym!(b"voicevox_synthesizer_new\0", FnSynthNew),
            synth_delete: sym!(b"voicevox_synthesizer_delete\0", FnSynthDelete),
            model_open: sym!(b"voicevox_voice_model_file_open\0", FnModelOpen),
            model_id: sym!(b"voicevox_voice_model_file_id\0", FnModelId),
            model_metas_json: sym!(
                b"voicevox_voice_model_file_create_metas_json\0",
                FnModelMetasJson
            ),
            model_delete: sym!(b"voicevox_voice_model_file_delete\0", FnModelDelete),
            load_model: sym!(b"voicevox_synthesizer_load_voice_model\0", FnLoadModel),
            unload_model: sym!(b"voicevox_synthesizer_unload_voice_model\0", FnUnloadModel),
            is_loaded_model: sym!(
                b"voicevox_synthesizer_is_loaded_voice_model\0",
                FnIsLoadedModel
            ),
            create_audio_query: sym!(
                b"voicevox_synthesizer_create_audio_query\0",
                FnCreateAudioQuery
            ),
            synthesis: sym!(b"voicevox_synthesizer_synthesis\0", FnSynthesis),
            json_free: sym!(b"voicevox_json_free\0", FnJsonFree),
            wav_free: sym!(b"voicevox_wav_free\0", FnWavFree),
        })
    }

    fn check(&self, code: i32, context: &str) -> CoreResult<()> {
        if code == VOICEVOX_RESULT_OK {
            return Ok(());
        }
        let msg = unsafe {
            let ptr = (self.error_message)(code);
            if ptr.is_null() {
                format!("code={code}")
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        };
        Err(CoreError::Tts(format!(
            "voicevox_core {context} failed (code {code}): {msg}"
        )))
    }
}

/// Runtime paths required to initialize `VoicevoxCoreEngine`.
#[derive(Debug, Clone)]
pub struct VoicevoxConfig {
    pub core_dll_path: PathBuf,
    pub onnxruntime_dll_path: PathBuf,
    pub open_jtalk_dict_dir: PathBuf,
    pub vvm_dir: PathBuf,
    pub cpu_num_threads: u16,
    pub postprocess_wav: bool,
}

impl VoicevoxConfig {
    /// Resolves standard layout under a `voicevox/` runtime directory (e.g. `.dev-runtime/voicevox`).
    pub fn from_runtime_root(voicevox_root: impl AsRef<Path>) -> Self {
        let root = voicevox_root.as_ref();
        Self {
            core_dll_path: root.join("lib").join("voicevox_core.dll"),
            onnxruntime_dll_path: root.join("lib").join("voicevox_onnxruntime.dll"),
            open_jtalk_dict_dir: root.join("dict").join("open_jtalk_dic_utf_8-1.11"),
            vvm_dir: root.join("models").join("vvms"),
            cpu_num_threads: 0,
            postprocess_wav: true,
        }
    }
}

#[derive(Debug, Clone)]
struct VvmCatalogEntry {
    path: PathBuf,
    model_id: [u8; 16],
    speakers: Vec<SpeakerInfo>,
}

#[derive(Debug, Deserialize)]
struct RawSpeakerMeta {
    name: String,
    speaker_uuid: String,
    styles: Vec<RawStyleMeta>,
}

#[derive(Debug, Deserialize)]
struct RawStyleMeta {
    id: u32,
    name: String,
}

struct SynthState {
    synth: *mut c_void,
    catalog: Vec<VvmCatalogEntry>,
    style_to_catalog_idx: HashMap<u32, usize>,
    loaded_model_ids: HashSet<[u8; 16]>,
}

// SAFETY: `VoicevoxSynthesizer` is documented thread-safe in voicevox_core 0.16,
// and all mutations/calls here are further serialized behind a `Mutex`.
unsafe impl Send for SynthState {}

/// Built-in VOICEVOX Core 0.16 TTS engine implementing `nihonco_core::traits::TtsEngine`.
pub struct VoicevoxCoreEngine {
    version: String,
    postprocess_wav: bool,
    // Field order matters: `state` is dropped before `_lib` so `synth_delete` runs while DLL is loaded.
    state: Mutex<SynthState>,
    syms: VoicevoxSymbols,
    _lib: Library,
}

// SAFETY: `syms` holds function pointers valid for the lifetime of `_lib`,
// and `state` is protected by `Mutex`.
unsafe impl Send for VoicevoxCoreEngine {}
unsafe impl Sync for VoicevoxCoreEngine {}

impl Drop for VoicevoxCoreEngine {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.lock() {
            if !guard.synth.is_null() {
                unsafe {
                    (self.syms.synth_delete)(guard.synth);
                }
                guard.synth = std::ptr::null_mut();
            }
        }
    }
}

impl VoicevoxCoreEngine {
    /// Initializes `voicevox_core` 0.16 and indexes all `.vvm` files in `config.vvm_dir`
    /// without eagerly loading ONNX weights into memory.
    pub fn new(config: VoicevoxConfig) -> CoreResult<Self> {
        ensure_exists(&config.core_dll_path, "voicevox_core.dll")?;
        ensure_exists(&config.onnxruntime_dll_path, "voicevox_onnxruntime.dll")?;
        if !config.open_jtalk_dict_dir.is_dir() {
            return Err(CoreError::Tts(format!(
                "Open JTalk dictionary directory not found: {}",
                config.open_jtalk_dict_dir.display()
            )));
        }

        let lib = unsafe { Library::new(&config.core_dll_path) }.map_err(|e| {
            CoreError::Tts(format!(
                "failed to load '{}': {e}",
                config.core_dll_path.display()
            ))
        })?;
        let syms = unsafe { VoicevoxSymbols::load(&lib)? };

        let version = unsafe {
            let ptr = (syms.get_version)();
            if ptr.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        };

        // 1. Load ONNX Runtime singleton.
        let onnx_c = path_to_cstring(&config.onnxruntime_dll_path)?;
        let mut ort_ptr: *const c_void = std::ptr::null();
        let rc = unsafe {
            (syms.onnx_load_once)(
                VoicevoxLoadOnnxruntimeOptions {
                    filename: onnx_c.as_ptr(),
                },
                &mut ort_ptr,
            )
        };
        syms.check(rc, "onnxruntime_load_once")?;

        // 2. Construct OpenJtalkRc (refcounted; shared with synthesizer, then local handle released).
        let dict_c = path_to_cstring(&config.open_jtalk_dict_dir)?;
        let mut ojt_ptr: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { (syms.open_jtalk_new)(dict_c.as_ptr(), &mut ojt_ptr) };
        syms.check(rc, "open_jtalk_rc_new")?;

        // 3. Construct VoicevoxSynthesizer.
        let mut synth_ptr: *mut c_void = std::ptr::null_mut();
        let init_opts = VoicevoxInitializeOptions {
            acceleration_mode: VOICEVOX_ACCELERATION_MODE_CPU,
            cpu_num_threads: config.cpu_num_threads,
        };
        let synth_rc = unsafe { (syms.synth_new)(ort_ptr, ojt_ptr, init_opts, &mut synth_ptr) };
        unsafe {
            (syms.open_jtalk_delete)(ojt_ptr);
        }
        syms.check(synth_rc, "synthesizer_new")?;

        // 4. Scan available `.vvm` metadata lazily (immediately closing file handles).
        let (catalog, style_to_catalog_idx) = scan_vvm_dir(&syms, &config.vvm_dir)?;

        Ok(Self {
            version,
            postprocess_wav: config.postprocess_wav,
            state: Mutex::new(SynthState {
                synth: synth_ptr,
                catalog,
                style_to_catalog_idx,
                loaded_model_ids: HashSet::new(),
            }),
            syms,
            _lib: lib,
        })
    }

    pub fn core_version(&self) -> &str {
        &self.version
    }

    /// Number of `.vvm` voice models currently loaded in RAM.
    pub fn loaded_model_count(&self) -> usize {
        self.state
            .lock()
            .map(|g| g.loaded_model_ids.len())
            .unwrap_or(0)
    }

    /// Returns whether the `.vvm` owning `speaker_id` is currently loaded in the synthesizer.
    pub fn is_speaker_model_loaded(&self, speaker_id: u32) -> bool {
        let Ok(guard) = self.state.lock() else {
            return false;
        };
        let Some(&idx) = guard.style_to_catalog_idx.get(&speaker_id) else {
            return false;
        };
        let model_id = guard.catalog[idx].model_id;
        unsafe { (self.syms.is_loaded_model)(guard.synth, &model_id) }
    }

    fn ensure_model_loaded(&self, guard: &mut SynthState, speaker_id: u32) -> CoreResult<()> {
        let &catalog_idx = guard.style_to_catalog_idx.get(&speaker_id).ok_or_else(|| {
            CoreError::NotFound(format!(
                "speaker/style id {speaker_id} not found in any installed .vvm model"
            ))
        })?;

        let vvm_path = guard.catalog[catalog_idx].path.clone();
        let model_id = guard.catalog[catalog_idx].model_id;

        let already_loaded = unsafe { (self.syms.is_loaded_model)(guard.synth, &model_id) };
        if !already_loaded {
            // Keep at most one active .vvm in RAM when switching across multiple voice packs.
            let stale: Vec<[u8; 16]> = guard
                .loaded_model_ids
                .iter()
                .copied()
                .filter(|id| id != &model_id)
                .collect();
            for old_id in stale {
                let rc = unsafe { (self.syms.unload_model)(guard.synth, &old_id) };
                if rc == 0 {
                    guard.loaded_model_ids.remove(&old_id);
                }
            }

            let vvm_c = path_to_cstring(&vvm_path)?;
            let mut model_ptr: *mut c_void = std::ptr::null_mut();
            let open_rc = unsafe { (self.syms.model_open)(vvm_c.as_ptr(), &mut model_ptr) };
            self.syms.check(open_rc, "voice_model_file_open")?;

            let load_rc = unsafe { (self.syms.load_model)(guard.synth, model_ptr) };
            unsafe {
                (self.syms.model_delete)(model_ptr);
            }
            self.syms.check(load_rc, "synthesizer_load_voice_model")?;
            guard.loaded_model_ids.insert(model_id);
        }
        Ok(())
    }
    fn create_audio_query_raw(
        &self,
        synth: *mut c_void,
        text: &str,
        speaker_id: u32,
    ) -> CoreResult<String> {
        let text_c = CString::new(text)
            .map_err(|_| CoreError::InvalidInput("TTS text contains interior NUL byte".into()))?;
        let mut query_ptr: *mut c_char = std::ptr::null_mut();
        let q_rc = unsafe {
            (self.syms.create_audio_query)(synth, text_c.as_ptr(), speaker_id, &mut query_ptr)
        };
        self.syms.check(q_rc, "synthesizer_create_audio_query")?;

        let query_str = unsafe {
            let s = CStr::from_ptr(query_ptr).to_string_lossy().into_owned();
            (self.syms.json_free)(query_ptr);
            s
        };
        Ok(query_str)
    }

    fn align_audio_query_with_ruby(
        &self,
        synth: *mut c_void,
        req: &TtsRequest,
        initial_query: String,
    ) -> CoreResult<String> {
        let Some(spans) = req.expected_ruby.as_deref() else {
            return Ok(initial_query);
        };
        // Prove that the ruby covers this request before generating replacement text.
        let Some(spans) = ruby_for_excerpt(spans, &req.text) else {
            return Ok(initial_query);
        };
        let spans = spans.as_slice();
        if !spans.iter().any(|s| s.reading.is_some()) {
            return Ok(initial_query);
        }
        let Some(actual_kana_raw) = extract_query_kana(&initial_query) else {
            return Ok(initial_query);
        };
        let actual_norm = normalize_voicevox_kana(&actual_kana_raw);
        let expected_norm = expected_ruby_normalized_kana(spans);
        let actual_len = actual_norm.chars().count();
        let expected_len = expected_norm.chars().count();
        if actual_len == 0 || expected_len == 0 || actual_norm == expected_norm {
            return Ok(initial_query);
        }

        // 1st surgical retry: replace only the kanji spans whose reading diverged in OpenJTalk.
        if let Some(patched_text) = build_surgically_patched_text(spans, &actual_norm) {
            if let Ok(retried_query) =
                self.create_audio_query_raw(synth, &patched_text, req.speaker_id)
            {
                let retried_ok = extract_query_kana(&retried_query)
                    .map(|k| normalize_voicevox_kana(&k) == expected_norm)
                    .unwrap_or(false);
                if retried_ok {
                    return Ok(retried_query);
                }
                // 2nd fallback: if a boundary compound still diverged, use all expected kana readings.
                // If the readings diverge substantially, require the verified retry above.
                if expected_len > actual_len.saturating_mul(2) {
                    return Ok(initial_query);
                }
                let full_kana_text = ruby_to_kana_text(spans);
                if !full_kana_text.trim().is_empty() && full_kana_text != patched_text {
                    if let Ok(full_query) =
                        self.create_audio_query_raw(synth, &full_kana_text, req.speaker_id)
                    {
                        return Ok(full_query);
                    }
                }
                return Ok(retried_query);
            }
        }
        Ok(initial_query)
    }
}

impl TtsEngine for VoicevoxCoreEngine {
    fn engine_id(&self) -> &str {
        "voicevox-core-0.16"
    }

    fn list_speakers(&self) -> CoreResult<Vec<SpeakerInfo>> {
        let guard = self
            .state
            .lock()
            .map_err(|e| CoreError::Tts(format!("mutex poisoned: {e}")))?;
        let mut speakers = Vec::new();
        for entry in &guard.catalog {
            speakers.extend(entry.speakers.iter().cloned());
        }
        Ok(speakers)
    }

    fn preload(&self, speaker_id: u32) -> CoreResult<()> {
        let mut guard = self
            .state
            .lock()
            .map_err(|e| CoreError::Tts(format!("mutex poisoned: {e}")))?;
        self.ensure_model_loaded(&mut guard, speaker_id)
    }

    fn synthesize(&self, req: &TtsRequest) -> CoreResult<Vec<u8>> {
        let text = req.text.trim();
        if text.is_empty() {
            return Err(CoreError::InvalidInput("TTS text cannot be empty".into()));
        }

        let mut guard = self
            .state
            .lock()
            .map_err(|e| CoreError::Tts(format!("mutex poisoned: {e}")))?;

        // Ensure target `.vvm` is loaded on demand.
        self.ensure_model_loaded(&mut guard, req.speaker_id)?;

        // 1. Create AudioQuery JSON and verify/align against authoritative `expected_ruby` if provided.
        let initial_query = self.create_audio_query_raw(guard.synth, text, req.speaker_id)?;
        let query_str = self.align_audio_query_with_ruby(guard.synth, req, initial_query)?;

        // 2. Patch optional prosody parameters into AudioQuery JSON.
        let patched_query = patch_audio_query(&query_str, req)?;
        let patched_c = CString::new(patched_query)
            .map_err(|_| CoreError::Tts("patched AudioQuery contains NUL byte".into()))?;

        // 3. Synthesize WAV bytes.
        let mut wav_len: usize = 0;
        let mut wav_ptr: *mut u8 = std::ptr::null_mut();
        let synth_opts = VoicevoxSynthesisOptions {
            enable_interrogative_upspeak: true,
        };
        let s_rc = unsafe {
            (self.syms.synthesis)(
                guard.synth,
                patched_c.as_ptr(),
                req.speaker_id,
                synth_opts,
                &mut wav_len,
                &mut wav_ptr,
            )
        };
        if s_rc != VOICEVOX_RESULT_OK {
            if !wav_ptr.is_null() {
                unsafe {
                    (self.syms.wav_free)(wav_ptr);
                }
            }
            self.syms.check(s_rc, "synthesizer_synthesis")?;
        }

        let raw_wav = unsafe {
            let slice = std::slice::from_raw_parts(wav_ptr, wav_len);
            let vec = slice.to_vec();
            (self.syms.wav_free)(wav_ptr);
            vec
        };

        drop(guard);

        if self.postprocess_wav {
            wav::postprocess_tts_wav(&raw_wav)
        } else {
            Ok(raw_wav)
        }
    }

    fn unload_idle(&self) -> CoreResult<()> {
        let mut guard = self
            .state
            .lock()
            .map_err(|e| CoreError::Tts(format!("mutex poisoned: {e}")))?;

        let ids: Vec<[u8; 16]> = guard.loaded_model_ids.iter().copied().collect();
        for model_id in ids {
            let is_loaded = unsafe { (self.syms.is_loaded_model)(guard.synth, &model_id) };
            if is_loaded {
                let rc = unsafe { (self.syms.unload_model)(guard.synth, &model_id) };
                self.syms.check(rc, "synthesizer_unload_voice_model")?;
            }
            guard.loaded_model_ids.remove(&model_id);
        }
        Ok(())
    }
}

fn scan_vvm_dir(
    syms: &VoicevoxSymbols,
    vvm_dir: &Path,
) -> CoreResult<(Vec<VvmCatalogEntry>, HashMap<u32, usize>)> {
    let mut catalog = Vec::new();
    let mut style_map = HashMap::new();

    if !vvm_dir.is_dir() {
        return Ok((catalog, style_map));
    }

    let mut paths: Vec<PathBuf> = std::fs::read_dir(vvm_dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("vvm"))
        })
        .collect();
    paths.sort();

    for path in paths {
        let path_c = path_to_cstring(&path)?;
        let mut model_ptr: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { (syms.model_open)(path_c.as_ptr(), &mut model_ptr) };
        if rc != VOICEVOX_RESULT_OK {
            tracing::warn!("skipping unreadable VVM {}: code={rc}", path.display());
            continue;
        }

        let mut model_id = [0u8; 16];
        let metas_str = unsafe {
            (syms.model_id)(model_ptr, &mut model_id);
            let metas_ptr = (syms.model_metas_json)(model_ptr);
            let s = if metas_ptr.is_null() {
                "[]".to_string()
            } else {
                let text = CStr::from_ptr(metas_ptr).to_string_lossy().into_owned();
                (syms.json_free)(metas_ptr);
                text
            };
            (syms.model_delete)(model_ptr);
            s
        };

        let raw_speakers: Vec<RawSpeakerMeta> = serde_json::from_str(&metas_str).map_err(|e| {
            CoreError::Tts(format!(
                "failed to parse VVM metas JSON for '{}': {e}",
                path.display()
            ))
        })?;

        let speakers: Vec<SpeakerInfo> = raw_speakers
            .into_iter()
            .map(|sp| SpeakerInfo {
                name: sp.name,
                uuid: sp.speaker_uuid,
                styles: sp
                    .styles
                    .into_iter()
                    .map(|st| SpeakerStyle {
                        id: st.id,
                        name: st.name,
                    })
                    .collect(),
            })
            .collect();

        let idx = catalog.len();
        for sp in &speakers {
            for st in &sp.styles {
                style_map.insert(st.id, idx);
            }
        }
        catalog.push(VvmCatalogEntry {
            path,
            model_id,
            speakers,
        });
    }

    Ok((catalog, style_map))
}

const CLEAN_TAIL_POST_PHONEME_LENGTH: f64 = 0.04;

fn patch_audio_query(query_json: &str, req: &TtsRequest) -> CoreResult<String> {
    let mut val: serde_json::Value = serde_json::from_str(query_json)?;
    if let Some(obj) = val.as_object_mut() {
        // Shorten trailing breath silence (0.10s -> 0.04s) to eliminate end-of-utterance drop-off (sample 05).
        obj.insert(
            "postPhonemeLength".into(),
            serde_json::json!(CLEAN_TAIL_POST_PHONEME_LENGTH),
        );
        if let Some(v) = req.speed_scale {
            obj.insert("speedScale".into(), serde_json::json!(v));
        }
        if let Some(v) = req.pitch_scale {
            obj.insert("pitchScale".into(), serde_json::json!(v));
        }
        if let Some(v) = req.intonation_scale {
            obj.insert("intonationScale".into(), serde_json::json!(v));
        }
        if let Some(v) = req.volume_scale {
            obj.insert("volumeScale".into(), serde_json::json!(v));
        }
    }
    Ok(serde_json::to_string(&val)?)
}

fn extract_query_kana(query_json: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(query_json).ok()?;
    val.get("kana").and_then(|v| v.as_str()).map(str::to_owned)
}

fn normalize_voicevox_kana(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_vowel: Option<char> = None;
    for ch in raw.chars() {
        let cp = ch as u32;
        let hira = if (0x30A1..=0x30F6).contains(&cp) {
            char::from_u32(cp - 0x60).unwrap_or(ch)
        } else {
            ch
        };
        let mapped = match hira {
            'ぁ'..='ゖ' => match hira {
                'ぢ' => 'じ',
                'づ' => 'ず',
                'を' => 'お',
                'は' => 'わ',
                'へ' => 'え',
                other => other,
            },
            'ー' => match prev_vowel {
                Some(v) => v,
                None => continue,
            },
            _ => continue,
        };
        out.push(mapped);
        if let Some(v) = kana_vowel(mapped) {
            prev_vowel = Some(v);
        }
    }
    out
}

fn kana_vowel(ch: char) -> Option<char> {
    match ch {
        'あ' | 'か' | 'が' | 'さ' | 'ざ' | 'た' | 'だ' | 'な' | 'は' | 'ば' | 'ぱ' | 'ま'
        | 'や' | 'ら' | 'わ' | 'ぁ' | 'ゃ' => Some('あ'),
        'い' | 'き' | 'ぎ' | 'し' | 'じ' | 'ち' | 'に' | 'ひ' | 'び' | 'ぴ' | 'み' | 'り'
        | 'ぃ' => Some('い'),
        'う' | 'く' | 'ぐ' | 'す' | 'ず' | 'つ' | 'ぬ' | 'ふ' | 'ぶ' | 'ぷ' | 'む' | 'ゆ'
        | 'る' | 'ぅ' | 'ゅ' => Some('う'),
        'え' | 'け' | 'げ' | 'せ' | 'ぜ' | 'て' | 'で' | 'ね' | 'へ' | 'べ' | 'ぺ' | 'め'
        | 'れ' | 'ぇ' => Some('え'),
        'お' | 'こ' | 'ご' | 'そ' | 'ぞ' | 'と' | 'ど' | 'の' | 'ほ' | 'ぼ' | 'ぽ' | 'も'
        | 'よ' | 'ろ' | 'ぉ' | 'ょ' => Some('お'),
        _ => None,
    }
}

fn expected_ruby_normalized_kana(spans: &[RubySpan]) -> String {
    let mut joined = String::new();
    for span in spans {
        if let Some(reading) = span.reading.as_deref() {
            joined.push_str(reading);
        } else {
            joined.push_str(&span.text);
        }
    }
    normalize_voicevox_kana(&joined)
}

fn ruby_to_kana_text(spans: &[RubySpan]) -> String {
    let mut out = String::new();
    for span in spans {
        if let Some(reading) = span.reading.as_deref() {
            out.push_str(reading);
        } else {
            out.push_str(&span.text);
        }
    }
    out
}

/// Replaces ONLY the kanji spans whose reading is missing at their contextual position inside
/// OpenJTalk's normalized `actual_kana`, leaving all correctly-read kanji intact for native pitch accent.
fn build_surgically_patched_text(spans: &[RubySpan], actual_kana: &str) -> Option<String> {
    let span_norms: Vec<String> = spans
        .iter()
        .map(|s| normalize_voicevox_kana(s.reading.as_deref().unwrap_or(&s.text)))
        .collect();

    let mut out = String::new();
    let mut cursor = 0usize;
    let mut replaced_any = false;

    for (i, span) in spans.iter().enumerate() {
        let Some(reading) = span.reading.as_deref() else {
            out.push_str(&span.text);
            let norm = &span_norms[i];
            if !norm.is_empty() {
                if let Some(rel) = actual_kana[cursor..].find(norm) {
                    if rel <= 18 {
                        cursor += rel + norm.len();
                    }
                }
            }
            continue;
        };

        let norm = &span_norms[i];
        if norm.is_empty() {
            out.push_str(&span.text);
            continue;
        }
        // Check contextual window (span reading + up to 2 chars of next span's reading) near cursor.
        let next_ctx: String = span_norms
            .get(i + 1)
            .map(|s| s.chars().take(2).collect())
            .unwrap_or_default();
        let probe = format!("{norm}{next_ctx}");
        let search_slice = &actual_kana[cursor..];
        let matched_rel = search_slice
            .find(&probe)
            .filter(|&rel| rel <= 12)
            .or_else(|| {
                if next_ctx.is_empty() {
                    search_slice.find(norm).filter(|&rel| rel <= 12)
                } else {
                    None
                }
            });

        if let Some(rel) = matched_rel {
            // OpenJTalk read this kanji span accurately -> keep kanji for native pitch accent!
            out.push_str(&span.text);
            cursor += rel + norm.len();
        } else {
            // OpenJTalk diverged on this span -> surgically substitute authoritative hiragana reading.
            out.push_str(reading);
            replaced_any = true;
        }
    }

    if replaced_any {
        Some(out)
    } else {
        None
    }
}

fn ensure_exists(path: &Path, label: &str) -> CoreResult<()> {
    if !path.is_file() {
        return Err(CoreError::Tts(format!(
            "{label} not found at '{}' (run scripts/fetch-runtime.ps1)",
            path.display()
        )));
    }
    Ok(())
}

fn path_to_cstring(path: &Path) -> CoreResult<CString> {
    let s = path
        .to_str()
        .ok_or_else(|| CoreError::Tts(format!("path is not valid UTF-8: {}", path.display())))?;
    CString::new(s)
        .map_err(|_| CoreError::Tts(format!("path contains interior NUL: {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_query_shortens_tail_with_and_without_an_override() {
        let mut req: TtsRequest = serde_json::from_str(r#"{"text":"声","speakerId":1}"#).unwrap();
        let raw = r#"{"postPhonemeLength":0.10,"custom":[1,2]}"#;
        for pitch in [None, Some(0.25)] {
            req.pitch_scale = pitch;
            let query: serde_json::Value =
                serde_json::from_str(&patch_audio_query(raw, &req).unwrap()).unwrap();
            let mut expected = serde_json::json!({"custom":[1,2], "postPhonemeLength":0.04});
            if let Some(value) = pitch {
                expected["pitchScale"] = serde_json::json!(value);
            }
            assert_eq!(query, expected);
            assert!(patch_audio_query("{", &req).is_err());
        }
    }
    use std::time::Instant;

    fn dev_voicevox_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime/voicevox")
    }

    #[test]
    fn voicevox_core_15vvm_lazy_load_synthesize_and_unload() {
        let root = dev_voicevox_root();
        let vvm15 = root.join("models/vvms/15.vvm");
        if !vvm15.is_file() {
            eprintln!(
                "skipping real voicevox test: {} not present",
                vvm15.display()
            );
            return;
        }

        let engine = VoicevoxCoreEngine::new(VoicevoxConfig::from_runtime_root(&root))
            .expect("VoicevoxCoreEngine should initialize");
        println!("voicevox_core version = {}", engine.core_version());

        // Lazy invariant: speakers are cataloged, 0 models loaded in RAM initially.
        let speakers = engine
            .list_speakers()
            .expect("list_speakers should succeed");
        println!("indexed speakers: {speakers:?}");
        assert!(
            speakers
                .iter()
                .any(|s| s.styles.iter().any(|st| st.id == 46)),
            "expected 小夜/SAYO (style_id=46) in 15.vvm"
        );
        assert_eq!(engine.loaded_model_count(), 0);
        assert!(!engine.is_speaker_model_loaded(46));

        // Silent preload loads 15.vvm without synthesizing audio, and is idempotent.
        engine.preload(46).expect("preload should load 15.vvm");
        assert_eq!(engine.loaded_model_count(), 1);
        assert!(engine.is_speaker_model_loaded(46));
        engine
            .preload(46)
            .expect("repeat preload should be idempotent");
        assert_eq!(engine.loaded_model_count(), 1);

        // Unload before testing cold synthesis path too.
        engine.unload_idle().expect("unload after preload");
        assert_eq!(engine.loaded_model_count(), 0);

        // 1st synthesis (cold load 15.vvm + infer)
        let req = TtsRequest {
            text: "こんにちは、今日も一緒に日本語を勉強しましょう。".to_string(),
            speaker_id: 46,
            speed_scale: Some(1.05),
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
        let wav1 = engine
            .synthesize(&req)
            .expect("cold synthesize should succeed");
        let cold_ms = t0.elapsed().as_millis();
        assert_eq!(engine.loaded_model_count(), 1);
        assert!(engine.is_speaker_model_loaded(46));

        let decoded = wav::decode_wav(&wav1).expect("output should be valid WAV");
        assert_eq!(decoded.sample_rate, 24_000);
        assert!(decoded.samples.len() > 24_000, "expected >1s speech audio");

        // 2nd synthesis (warm, model already loaded)
        let t1 = Instant::now();
        let wav2 = engine
            .synthesize(&req)
            .expect("warm synthesize should succeed");
        let warm_ms = t1.elapsed().as_millis();
        assert!(!wav2.is_empty());

        println!(
            "VOICEVOX 15.vvm (小夜/SAYO) -> cold={}ms, warm={}ms, wav_bytes={}, audio_secs={:.2}s",
            cold_ms,
            warm_ms,
            wav1.len(),
            decoded.samples.len() as f64 / decoded.sample_rate as f64
        );

        // Idle unload must release model from synthesizer.
        engine.unload_idle().expect("unload_idle should succeed");
        assert_eq!(engine.loaded_model_count(), 0);
        assert!(!engine.is_speaker_model_loaded(46));
    }

    #[test]
    fn surgical_ruby_patch_fixes_openjtalk_misreads_and_keeps_valid_kanji() {
        let spans = vec![
            RubySpan {
                text: "「".into(),
                reading: None,
            },
            RubySpan {
                text: "人気".into(),
                reading: Some("にんき".into()),
            },
            RubySpan {
                text: "」はふつう「にんき」。でも「".into(),
                reading: None,
            },
            RubySpan {
                text: "人".into(),
                reading: Some("ひと".into()),
            },
            RubySpan {
                text: "がいない」って".into(),
                reading: None,
            },
            RubySpan {
                text: "意味".into(),
                reading: Some("いみ".into()),
            },
            RubySpan {
                text: "の「".into(),
                reading: None,
            },
            RubySpan {
                text: "人気".into(),
                reading: Some("ひとけ".into()),
            },
            RubySpan {
                text: "がない」は「ひとけがない」って".into(),
                reading: None,
            },
            RubySpan {
                text: "読".into(),
                reading: Some("よ".into()),
            },
            RubySpan {
                text: "むよ。".into(),
                reading: None,
            },
        ];
        // Actual OpenJTalk misread reproduced from user screenshot:
        // `人がいない` -> `ジンガイナイ`, second `人気がない` -> `ニンキガナイ`
        let openjtalk_kana =
            "ニンキ'、ワ'/_フツウ'、ニ'ンキ、デ'モ、ジンガイ'/ナ'イ、ッテ'/イ'ミノ、ニンキガ'/ナ'イ、ワ'、_ヒトケガ'/ナ'イ、ッテ'/ヨ'ムヨ";
        let actual_norm = normalize_voicevox_kana(openjtalk_kana);
        let patched = build_surgically_patched_text(&spans, &actual_norm)
            .expect("should detect misread spans");
        // 1st 人気 (にんき), 意味, 読 stay kanji for native pitch accent;
        // misread 人 (ひと) and 2nd 人気 (ひとけ) are surgically replaced with kana!
        assert!(patched.contains("「人気」はふつう"), "patched={patched}");
        assert!(patched.contains("「ひとがいない」"), "patched={patched}");
        assert!(patched.contains("意味の"), "patched={patched}");
        assert!(patched.contains("「ひとけがない」は"), "patched={patched}");
        assert!(patched.contains("読むよ"), "patched={patched}");
    }

    #[test]
    fn sentence_ruby_never_replaces_the_query_with_the_full_reply() {
        let spans = vec![
            RubySpan {
                text: "五月".into(),
                reading: Some("ごがつ".into()),
            },
            RubySpan {
                text: "です。".into(),
                reading: None,
            },
            RubySpan {
                text: "図書館".into(),
                reading: Some("としょかん".into()),
            },
            RubySpan {
                text: "へ行きます。".into(),
                reading: None,
            },
        ];
        let sentence = ruby_for_excerpt(&spans, "五月です。").unwrap();
        assert_eq!(ruby_to_kana_text(&sentence), "ごがつです。");
        assert!(ruby_for_excerpt(&spans, "月です。").is_none());
        assert!(ruby_for_excerpt(&spans, "違う文。").is_none());
    }
}

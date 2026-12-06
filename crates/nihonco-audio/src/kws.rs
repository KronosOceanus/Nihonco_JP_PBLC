//! Streaming keyword spotting against the pinned sherpa-onnx v1.12.29 C ABI.
use crate::asr_reazon::{load_symbol, SherpaApi};
use nihonco_core::{
    wake::{kana_to_ja_phonemes, normalized_kana, pinyin_to_zh_ppinyin, WakeKeywordEntry},
    CoreError, CoreResult,
};
use std::{
    ffi::{c_char, c_void, CStr, CString},
    path::Path,
};

type Str = *const c_char;
type Handle = *const c_void;
type Unary = unsafe extern "C" fn(Handle);
type Pair = unsafe extern "C" fn(Handle, Handle);
#[repr(C)]
struct OnlineModel {
    transducer: [Str; 3],
    paraformer: [Str; 2],
    zipformer2_ctc: Str,
    tokens: Str,
    num_threads: i32,
    provider: Str,
    debug: i32,
    model_type: Str,
    modeling_unit: Str,
    bpe_vocab: Str,
    tokens_buf: Str,
    tokens_buf_size: i32,
    nemo_ctc: Str,
    t_one_ctc: Str,
}
#[repr(C)]
struct Config {
    features: [i32; 2],
    model: OnlineModel,
    max_active_paths: i32,
    num_trailing_blanks: i32,
    keywords_score: f32,
    keywords_threshold: f32,
    keywords_file: Str,
    keywords_buf: Str,
    keywords_buf_size: i32,
}
#[repr(C)]
struct ResultData {
    keyword: Str,
    tokens: Str,
    tokens_arr: *const Str,
    count: i32,
    timestamps: *const f32,
    start_time: f32,
    json: Str,
}
struct Api {
    create: unsafe extern "C" fn(*const Config) -> Handle,
    stream: unsafe extern "C" fn(Handle) -> Handle,
    accept: unsafe extern "C" fn(Handle, i32, *const f32, i32),
    ready: unsafe extern "C" fn(Handle, Handle) -> i32,
    decode: Pair,
    result: unsafe extern "C" fn(Handle, Handle) -> *const ResultData,
    free_result: unsafe extern "C" fn(*const ResultData),
    reset: Pair,
    free_stream: Unary,
    free: Unary,
    _dll: SherpaApi,
}
impl Api {
    fn load(dir: &Path) -> CoreResult<Self> {
        let dll = SherpaApi::load(dir)?;
        // The version check in SherpaApi::load precedes binding the typed functions.
        unsafe {
            let lib = &dll.library;
            Ok(Self {
                create: load_symbol(lib, b"SherpaOnnxCreateKeywordSpotter\0")?,
                stream: load_symbol(lib, b"SherpaOnnxCreateKeywordStream\0")?,
                accept: load_symbol(lib, b"SherpaOnnxOnlineStreamAcceptWaveform\0")?,
                ready: load_symbol(lib, b"SherpaOnnxIsKeywordStreamReady\0")?,
                decode: load_symbol(lib, b"SherpaOnnxDecodeKeywordStream\0")?,
                result: load_symbol(lib, b"SherpaOnnxGetKeywordResult\0")?,
                free_result: load_symbol(lib, b"SherpaOnnxDestroyKeywordResult\0")?,
                reset: load_symbol(lib, b"SherpaOnnxResetKeywordStream\0")?,
                free_stream: load_symbol(lib, b"SherpaOnnxDestroyOnlineStream\0")?,
                free: load_symbol(lib, b"SherpaOnnxDestroyKeywordSpotter\0")?,
                _dll: dll,
            })
        }
    }
}
pub struct WakeDetection {
    pub lang: &'static str,
    pub entry_id: String,
    pub label: String,
    pub reading: String,
    pub wake_start_sample: u64,
    pub wake_end_sample: u64,
    pub detected_at_sample: u64,
    pub timestamps_reliable: bool,
}
/// sherpa-onnx v1.12.29 internally resets decoder `frame_offset` after >1.5s of trailing blanks
/// without advancing `start_frame_index_`, causing reported token timestamps to point seconds or
/// minutes into the past while `detected_at_sample` tracks the true capture clock.
pub fn timestamps_are_reliable(
    origin: u64,
    first: Option<u64>,
    last: Option<u64>,
    detected_at: u64,
) -> bool {
    let (Some(first), Some(last)) = (first, last) else {
        return false;
    };
    first >= origin
        && first <= last
        && last <= detected_at
        && detected_at.saturating_sub(last) <= 9_600
        && last.saturating_sub(first) <= 48_000
}
/// Validates freshness against the monotonic capture clock (`detected_at_sample`) rather than
/// sherpa's reset-prone token timestamps.
pub fn hit_is_fresh(detected_at: u64, history_start: u64, latest: u64) -> bool {
    detected_at >= history_start
        && detected_at <= latest
        && latest.saturating_sub(detected_at) <= 48_000
}
/// Bounds the audio slice fed to ReazonSpeech secondary verification (`にほん`-family keywords).
/// When sherpa token timestamps are stale, falls back to a bounded fresh window ending near `D`.
pub fn verifier_slice_bounds(hit: &WakeDetection, history_start: u64, latest: u64) -> (u64, u64) {
    let lo = history_start.min(latest);
    if hit.timestamps_reliable {
        let start = hit.wake_start_sample.saturating_sub(2560).clamp(lo, latest);
        let end = hit.wake_end_sample.saturating_add(2560).clamp(start, latest);
        (start, end)
    } else {
        let start = hit
            .detected_at_sample
            .saturating_sub(32_000)
            .clamp(lo, latest);
        let end = hit
            .detected_at_sample
            .saturating_add(2560)
            .clamp(start, latest);
        (start, end)
    }
}
pub fn replay_slice_bounds(start: u64, end: u64, latest: u64, history: u64) -> (u64, u64) {
    let lo = history.min(latest);
    (
        end.saturating_sub(3840).clamp(lo, latest),
        start.saturating_sub(2560).clamp(lo, latest),
    )
}
pub fn verified_kana(actual: &str, expected: &str) -> bool {
    let actual = normalized_kana(
        actual.trim_matches(|c: char| c.is_whitespace() || "。！？、.!?".contains(c)),
    );
    let expected = normalized_kana(expected).replace("にっぽん", "にほん");
    !expected.is_empty() && actual.replace("にっぽん", "にほん").starts_with(&expected)
}
fn keyword_lines(lang: &str, entries: &[WakeKeywordEntry]) -> CoreResult<String> {
    let mut lines = String::new();
    for (i, e) in entries.iter().enumerate() {
        let units = if lang == "ja" {
            kana_to_ja_phonemes(&e.reading)?
        } else {
            pinyin_to_zh_ppinyin(&e.reading)?
        };
        lines.push_str(&format!(
            "{} :{} #{} @kw{}\n",
            units.join(" "),
            e.score,
            e.threshold,
            i
        ));
    }
    Ok(lines)
}

pub struct KeywordSpotterEngine {
    api: Api,
    spotter: Handle,
    stream: Handle,
    lang: &'static str,
    entries: Vec<WakeKeywordEntry>,
    origin_sample: u64,
    fed_samples: u64,
}
impl KeywordSpotterEngine {
    pub fn new(
        runtime: &Path,
        model: &Path,
        lang: &'static str,
        entries: Vec<WakeKeywordEntry>,
    ) -> CoreResult<Self> {
        let api = Api::load(runtime)?;
        let suffix = if lang == "ja" {
            "epoch-60-avg-1-chunk-16-left-64.onnx"
        } else {
            "epoch-12-avg-2-chunk-16-left-64.int8.onnx"
        };
        let files = ["encoder", "decoder", "joiner", "tokens"].map(|n| {
            let filename = if n == "tokens" {
                "tokens.txt".into()
            } else {
                format!("{n}-{suffix}")
            };
            CString::new(model.join(filename).to_string_lossy().as_bytes())
                .map_err(|_| CoreError::Audio("模型路径包含 NUL".into()))
        });
        let [enc, dec, join, tokens] = files;
        let paths = [enc?, dec?, join?, tokens?];
        let lines = keyword_lines(lang, &entries)?;
        let keywords = CString::new(lines).map_err(|e| CoreError::Audio(e.to_string()))?;
        // All optional pointer and scalar fields default to zero in the C header.
        let mut cfg: Config = unsafe { std::mem::zeroed() };
        cfg.features = [16000, 80];
        cfg.model.transducer = [paths[0].as_ptr(), paths[1].as_ptr(), paths[2].as_ptr()];
        cfg.model.tokens = paths[3].as_ptr();
        cfg.model.num_threads = 1;
        cfg.model.provider = c"cpu".as_ptr();
        cfg.max_active_paths = 4;
        cfg.num_trailing_blanks = 1;
        cfg.keywords_score = 1.;
        cfg.keywords_threshold = 0.25;
        cfg.keywords_buf = keywords.as_ptr();
        cfg.keywords_buf_size = keywords.as_bytes().len() as i32;
        let spotter = unsafe { (api.create)(&cfg) };
        if spotter.is_null() {
            return Err(CoreError::Audio("无法初始化唤醒模型".into()));
        }
        let stream = unsafe { (api.stream)(spotter) };
        if stream.is_null() {
            unsafe { (api.free)(spotter) };
            return Err(CoreError::Audio("无法初始化唤醒流".into()));
        }
        Ok(Self {
            api,
            spotter,
            stream,
            entries,
            lang,
            origin_sample: 0,
            fed_samples: 0,
        })
    }
    fn reset(&mut self, next: u64) {
        unsafe {
            (self.api.reset)(self.spotter, self.stream);
            (self.api.free_stream)(self.stream);
            self.stream = (self.api.stream)(self.spotter);
        }
        self.origin_sample = next;
        self.fed_samples = 0;
    }
    pub fn accept_chunk(&mut self, start: u64, samples: &[f32]) -> Option<WakeDetection> {
        if self.stream.is_null() {
            return None;
        }
        if start != self.origin_sample + self.fed_samples {
            self.reset(start);
        }
        if self.stream.is_null() {
            return None;
        }
        self.fed_samples += samples.len() as u64;
        let end = self.origin_sample + self.fed_samples;
        unsafe {
            (self.api.accept)(self.stream, 16000, samples.as_ptr(), samples.len() as i32);
            while (self.api.ready)(self.spotter, self.stream) != 0 {
                (self.api.decode)(self.spotter, self.stream);
                let p = (self.api.result)(self.spotter, self.stream);
                if p.is_null() {
                    break;
                }
                let result = &*p;
                let entry = (!result.keyword.is_null())
                    .then(|| {
                        CStr::from_ptr(result.keyword)
                            .to_str()
                            .ok()?
                            .strip_prefix("kw")?
                            .parse::<usize>()
                            .ok()
                    })
                    .flatten()
                    .and_then(|i| self.entries.get(i));
                let hit = entry.map(|entry| {
                    let json: Option<serde_json::Value> = (!result.json.is_null())
                        .then(|| {
                            serde_json::from_slice(CStr::from_ptr(result.json).to_bytes()).ok()
                        })
                        .flatten();
                    let stamp = |last: bool| {
                        let j = json.as_ref()?;
                        let base = j.get("start_time")?.as_f64()?;
                        let a = j.get("timestamps")?.as_array()?;
                        let t = if last { a.last()? } else { a.first()? }.as_f64()?;
                        Some((self.origin_sample + ((base + t) * 16000.) as u64).min(end))
                    };
                    let first_raw = stamp(false);
                    let last_raw = stamp(true);
                    let timestamps_reliable =
                        timestamps_are_reliable(self.origin_sample, first_raw, last_raw, end);
                    let first = first_raw.unwrap_or(start);
                    WakeDetection {
                        lang: self.lang,
                        entry_id: entry.id.clone(),
                        label: entry.label.clone(),
                        reading: entry.reading.clone(),
                        wake_start_sample: first,
                        wake_end_sample: last_raw.unwrap_or(end).max(first),
                        detected_at_sample: end,
                        timestamps_reliable,
                    }
                });
                (self.api.free_result)(p);
                if hit.is_some() {
                    self.reset(end);
                    return hit;
                }
            }
        }
        None
    }
}
impl Drop for KeywordSpotterEngine {
    fn drop(&mut self) {
        unsafe {
            if !self.stream.is_null() {
                (self.api.free_stream)(self.stream)
            }
            (self.api.free)(self.spotter)
        }
    }
}
#[derive(Default)]
pub struct DualKwsSpotter {
    pub ja: Option<KeywordSpotterEngine>,
    pub zh: Option<KeywordSpotterEngine>,
}
impl DualKwsSpotter {
    pub fn accept_chunk(&mut self, start: u64, samples: &[f32]) -> Option<WakeDetection> {
        let ja = self
            .ja
            .as_mut()
            .and_then(|e| e.accept_chunk(start, samples));
        let zh = self
            .zh
            .as_mut()
            .and_then(|e| e.accept_chunk(start, samples));
        ja.or(zh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_keywords_and_verification() {
        assert_eq!(replay_slice_bounds(1000, 5000, 8000, 0), (1160, 0));
        assert_eq!(replay_slice_bounds(100, 200, 40000, 8000), (8000, 8000));
        let e = WakeKeywordEntry {
            id: "bad\n@token".into(),
            label: "#1".into(),
            ..Default::default()
        };
        assert_eq!(
            keyword_lines("ja", &[e]).unwrap(),
            "n i h o N k o ch a N :1.5 #0.25 @kw0\n"
        );
        assert!(verified_kana("ニホンコ。", "にほんこ"));
        assert!(verified_kana(
            "ニッポンコチャン、単語モード",
            "にほんこちゃん"
        ));
        assert!(verified_kana("にほんこちゃん", "にほんこちゃん"));
        for word in ["日本語", "にほんご", "日本", "にほん", "こんにちは"] {
            assert!(!verified_kana(word, "にほんこ"));
        }
    }
    #[test]
    fn clock_desync_freshness_and_verifier_slice_bounds() {
        // Fresh hit with reliable timestamps (0s lead silence: A=200ms, T=520ms, D=792ms).
        assert!(timestamps_are_reliable(0, Some(3_200), Some(8_320), 12_672));
        // 4s lead silence: sherpa resets frame_offset so A=1.0s, T=1.36s while D=4.956s.
        assert!(!timestamps_are_reliable(
            0,
            Some(16_000),
            Some(21_760),
            79_296
        ));
        // 20s lead silence: A=1.0s falls outside 4s ring [16.952s, 20.952s], but D=20.952s is fresh.
        let latest = 335_424u64;
        let history_start = latest - 64_000;
        let d = 335_232u64;
        assert!(!timestamps_are_reliable(0, Some(16_000), Some(21_760), d));
        assert!(hit_is_fresh(d, history_start, latest));
        assert!(!hit_is_fresh(history_start - 1, history_start, latest));
        let stale_hit = WakeDetection {
            lang: "ja",
            entry_id: "ja-default".into(),
            label: "にほんこちゃん".into(),
            reading: "にほんこちゃん".into(),
            wake_start_sample: 16_000,
            wake_end_sample: 21_760,
            detected_at_sample: d,
            timestamps_reliable: false,
        };
        let (v_start, v_end) = verifier_slice_bounds(&stale_hit, history_start, latest);
        assert_eq!(v_start, d - 32_000);
        assert_eq!(v_end, latest);
        assert!(v_start >= history_start && v_end > v_start);

        let reliable_hit = WakeDetection {
            wake_start_sample: 3_200,
            wake_end_sample: 8_320,
            detected_at_sample: 12_672,
            timestamps_reliable: true,
            ..stale_hit
        };
        assert_eq!(
            verifier_slice_bounds(&reliable_hit, 0, 16_000),
            (640, 10_880)
        );
    }
    #[test]
    fn chinese_official_sample() {
        use nihonco_core::assets::{KWS_ZH_DIR, SHERPA_RUNTIME_DIR};
        let Some(app) = std::env::var_os("APPDATA") else {
            return;
        };
        let runtime = Path::new(&app)
            .join("jp.nihonco.desktop/models")
            .join(SHERPA_RUNTIME_DIR);
        let model = std::env::temp_dir()
            .join("nihonco-m66-verified")
            .join(KWS_ZH_DIR);
        if !runtime.join("sherpa-onnx-c-api.dll").is_file()
            || !model.join("test_wavs/3.wav").is_file()
        {
            return;
        }
        let readings = [
            "wen2 sen1 te4 ka3 suo3",
            "zhou1 wang4 jun1",
            "zhu1 li4 nan2",
            "jiang3 you3 bo2",
            "nü3 er2",
            "fa3 guo2",
            "jian4 mian4 hui4",
            "luo4 shi2",
        ];
        let entries = readings
            .into_iter()
            .map(|reading| WakeKeywordEntry {
                reading: reading.into(),
                label: reading.into(),
                score: 1.,
                threshold: 0.25,
                ..Default::default()
            })
            .collect();
        let mut engine = KeywordSpotterEngine::new(&runtime, &model, "zh", entries).unwrap();
        let mut pcm =
            crate::wav::wav_to_16k_f32(&std::fs::read(model.join("test_wavs/3.wav")).unwrap())
                .unwrap();
        pcm.resize(pcm.len() + 16000, 0.);
        let hits: Vec<_> = pcm
            .chunks(320)
            .enumerate()
            .filter_map(|(i, c)| engine.accept_chunk(i as u64 * 320, c))
            .collect();
        assert_eq!(
            hits.iter().map(|h| h.reading.as_str()).collect::<Vec<_>>(),
            [readings[0], readings[5]]
        );
        for hit in hits {
            eprintln!(
                "Chinese 3.wav: {} {}..{} detected={}",
                hit.label, hit.wake_start_sample, hit.wake_end_sample, hit.detected_at_sample
            );
        }
    }
    #[test]
    fn default_japanese_phrase_on_native_model() {
        use crate::tts_voicevox::{VoicevoxConfig, VoicevoxCoreEngine};
        use nihonco_core::{assets::SHERPA_RUNTIME_DIR, dto::TtsRequest, traits::TtsEngine};
        let Some(app) = std::env::var_os("APPDATA") else {
            return;
        };
        let runtime = Path::new(&app)
            .join("jp.nihonco.desktop/models")
            .join(SHERPA_RUNTIME_DIR);
        let model = std::env::temp_dir().join("nihonco-kws-2dc3f00b");
        let voices = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime/voicevox");
        if !runtime.join("sherpa-onnx-c-api.dll").exists()
            || !model.join("tokens.txt").exists()
            || !voices.join("models/vvms/15.vvm").is_file()
        {
            return;
        }
        let synth = VoicevoxCoreEngine::new(VoicevoxConfig::from_runtime_root(voices)).unwrap();
        let request: TtsRequest =
            serde_json::from_value(serde_json::json!({"text":"にほんこちゃん","speakerId":46}))
                .unwrap();
        let bytes = synth.synthesize(&request).unwrap();
        let mut pcm = crate::wav::wav_to_16k_f32(&bytes).unwrap();
        pcm.resize(pcm.len() + 16000, 0.);
        let mut engine =
            KeywordSpotterEngine::new(&runtime, &model, "ja", vec![Default::default()]).unwrap();
        let hit = pcm
            .chunks(320)
            .enumerate()
            .find_map(|(i, c)| engine.accept_chunk(i as u64 * 320, c))
            .expect("にほんこちゃん");
        assert_eq!(hit.entry_id, "ja-default");
        eprintln!(
            "にほんこちゃん: {}..{} detected={}",
            hit.wake_start_sample, hit.wake_end_sample, hit.detected_at_sample
        );
    }
    #[test]
    fn installed_native_probe() {
        use nihonco_core::assets::SHERPA_RUNTIME_DIR;
        let Some(app) = std::env::var_os("APPDATA") else {
            return;
        };
        let runtime = Path::new(&app)
            .join("jp.nihonco.desktop/models")
            .join(SHERPA_RUNTIME_DIR);
        let model = std::env::temp_dir().join("nihonco-kws-2dc3f00b");
        if !runtime.join("sherpa-onnx-c-api.dll").exists() || !model.join("wake.wav").exists() {
            return;
        }
        let e = WakeKeywordEntry {
            reading: "にほんこ".into(),
            threshold: 0.45,
            ..Default::default()
        };
        let mut engine = KeywordSpotterEngine::new(&runtime, &model, "ja", vec![e]).unwrap();
        for (file, expected, offset) in [("wake.wav", true, 80000), ("near.wav", false, 180000)] {
            let mut pcm =
                crate::wav::wav_to_16k_f32(&std::fs::read(model.join(file)).unwrap()).unwrap();
            pcm.resize(pcm.len() + 16000, 0.);
            let hits: Vec<_> = pcm
                .chunks(320)
                .enumerate()
                .filter_map(|(i, c)| engine.accept_chunk(offset + i as u64 * 320, c))
                .collect();
            if expected {
                assert!(!hits.is_empty(), "{file}");
            } else {
                // This intentionally short keyword collides with 日本語. Check the actual local verifier when installed.
                let models = runtime.parent().unwrap();
                let v = nihonco_core::dto::ReazonModelVariant::Int8;
                let dir = nihonco_core::assets::reazon_model_dir(models, v);
                if nihonco_core::assets::reazon_model_files(&dir, v).is_ok() {
                    use nihonco_core::traits::AsrEngine;
                    let verifier =
                        crate::asr_reazon::ReazonSpeechEngine::new(&dir, &runtime, v, None)
                            .unwrap();
                    for h in &hits {
                        let start = (h.wake_start_sample - offset).saturating_sub(2560) as usize;
                        let end = ((h.wake_end_sample - offset + 2560) as usize).min(pcm.len());
                        let actual = verifier
                            .transcribe(&pcm[start..end], &Default::default())
                            .unwrap()
                            .text;
                        eprintln!("near.wav verifier={actual}");
                        assert!(!verified_kana(&actual, "にほんこ"));
                    }
                }
                let mut default_engine =
                    KeywordSpotterEngine::new(&runtime, &model, "ja", vec![Default::default()])
                        .unwrap();
                assert!(
                    pcm.chunks(320)
                        .enumerate()
                        .all(|(i, c)| default_engine.accept_chunk(i as u64 * 320, c).is_none()),
                    "default long keyword must reject 日本語"
                );
            }
            for h in hits {
                assert!(h.wake_start_sample >= offset && h.wake_end_sample <= h.detected_at_sample);
                eprintln!(
                    "{file}: start={} end={} detected={}",
                    h.wake_start_sample - offset,
                    h.wake_end_sample - offset,
                    h.detected_at_sample - offset
                );
            }
        }
    }
}

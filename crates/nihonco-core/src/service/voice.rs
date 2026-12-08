use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;

use super::CoreService;
use crate::dto::{
    AsrIntonationHint, AsrOptions, AsrResult, AsrStudyMode, AsrTranscribeRequest, RubySpan,
    SpeakerInfo, Token, TtsProviderMode, TtsRequest, TtsResolveRequest, TtsSynthesisResponse,
};
use crate::error::{CoreError, CoreResult};
use crate::jp::{lang_guard::looks_chinese, reading_assist};
use crate::pause_comma::{self, SegmentPauses};
use crate::traits::{AsrEngine, AsrInputEvidence, Tokenizer, TtsEngine};
use crate::voice_director;

pub(super) struct AsrRoute {
    pub(super) version: u64,
    pub(super) engine: Arc<dyn AsrEngine>,
}

#[derive(Default)]
pub struct ChatPauseCommas(Vec<usize>);

impl ChatPauseCommas {
    /// Render against an exact retained suffix of the original or trimmed transcript.
    pub fn render(&self, baseline: &str, retained: &str) -> Option<String> {
        let origin = if let Some(prefix) = baseline.strip_suffix(retained) {
            prefix.len()
        } else {
            let prefix = baseline.trim().strip_suffix(retained)?;
            baseline.len() - baseline.trim_start().len() + prefix.len()
        };
        let end = origin + retained.len();
        let mut offsets = self.0.iter().rev().filter(|&&byte| origin < byte && byte < end);
        let first = *offsets.next()? - origin;
        let mut rendered = retained.to_owned();
        for byte in std::iter::once(first).chain(offsets.map(|&byte| byte - origin)) {
            if !retained.is_char_boundary(byte) {
                return None;
            }
            rendered.insert(byte, '、');
        }
        Some(rendered)
    }
}

impl CoreService {
    pub fn fast_voice_commands_enabled(&self) -> CoreResult<bool> {
        self.config.read().map(|cfg| crate::commands::has_fast_path_commands(&cfg.voice_commands))
            .map_err(|e| CoreError::Config(e.to_string()))
    }

    /// Pin an actual local engine under the same route lock used by transcription.
    pub fn local_asr_route_version(&self) -> CoreResult<Option<u64>> {
        use crate::dto::AsrBackendKind::{Cpu, Cuda, Vulkan};
        let route = self.asr.read().map_err(|e| CoreError::Asr(e.to_string()))?;
        Ok(matches!(route.engine.active_backend().kind, Cpu | Cuda | Vulkan).then_some(route.version))
    }

    pub fn asr_route_version(&self) -> CoreResult<u64> {
        self.asr
            .read()
            .map(|route| route.version)
            .map_err(|e| CoreError::Asr(e.to_string()))
    }

    pub fn set_tts_engine(&self, engine: Arc<dyn TtsEngine>) -> CoreResult<()> {
        let mut guard = self
            .tts
            .write()
            .map_err(|e| CoreError::Audio(e.to_string()))?;
        if !Arc::ptr_eq(&guard, &engine) {
            guard.revoke_requests();
        }
        *guard = engine;
        Ok(())
    }

    pub fn set_asr_engine(&self, engine: Arc<dyn AsrEngine>) -> CoreResult<()> {
        let mut guard = self
            .asr
            .write()
            .map_err(|e| CoreError::Audio(e.to_string()))?;
        guard.version = guard.version.wrapping_add(1);
        guard.engine = engine;
        Ok(())
    }

    pub fn set_tokenizer(&self, tokenizer: Arc<dyn Tokenizer>) -> CoreResult<()> {
        self.replace_tokenizer(tokenizer).map(drop)
    }

    pub fn replace_tokenizer(
        &self,
        tokenizer: Arc<dyn Tokenizer>,
    ) -> CoreResult<Arc<dyn Tokenizer>> {
        let mut guard = self
            .tokenizer
            .write()
            .map_err(|e| CoreError::Tokenizer(e.to_string()))?;
        Ok(std::mem::replace(&mut *guard, tokenizer))
    }

    pub fn list_tts_speakers(&self) -> CoreResult<Vec<SpeakerInfo>> {
        let tts = self
            .tts
            .read()
            .map_err(|e| CoreError::Tts(e.to_string()))?
            .clone();
        tts.list_speakers()
    }

    pub fn preload_tts(&self, speaker_id: u32) -> CoreResult<()> {
        let tts = self
            .tts
            .read()
            .map_err(|e| CoreError::Tts(e.to_string()))?
            .clone();
        tts.preload(speaker_id)
    }

    /// Resolve a high-level TTS request into concrete speaker/style/prosody/cloud parameters
    /// using the active `TtsConfig`, user routing rules, and available speakers.
    pub fn resolve_tts_request(&self, req: &TtsResolveRequest) -> CoreResult<TtsRequest> {
        let app_cfg = self.get_config()?;
        let cfg = &app_cfg.tts;
        let rule = voice_director::best_rule(cfg, req);
        let speakers = if voice_director::auto_emotion(cfg, req, rule).is_some() {
            self.list_tts_speakers()?
        } else {
            Vec::new()
        };
        let mut resolved = voice_director::resolve_tts_request(cfg, req, rule, &speakers);
        if cfg.mode == TtsProviderMode::CloudAi {
            if let Some(ruby) = resolved.expected_ruby.as_deref() {
                let tokenizer = self
                    .tokenizer
                    .read()
                    .map_err(|e| CoreError::Tokenizer(e.to_string()))?
                    .clone();
                resolved.text = reading_assist::build_cloud_speech_text_for_persona(
                    &resolved.text,
                    ruby,
                    tokenizer.as_ref(),
                    &app_cfg.persona,
                );
            }
        }
        Ok(resolved)
    }

    pub fn synthesize_tts(&self, req: &TtsRequest) -> CoreResult<TtsSynthesisResponse> {
        self.synthesize_on(self.tts_engine()?.as_ref(), req)
    }

    pub fn synthesize_on(&self, tts: &dyn TtsEngine, req: &TtsRequest) -> CoreResult<TtsSynthesisResponse> {
        let started = Instant::now();
        let wav = if tts.engine_id() == "cloud-ai-tts" {
            let tokenizer = self.tokenizer.read().ok().map(|active| active.clone());
            tts.synthesize_with_tokenizer(req, tokenizer.as_deref())?
        } else {
            tts.synthesize(req)?
        };
        let elapsed_ms = started.elapsed().as_millis() as u32;
        let (sample_rate, duration_ms) = inspect_wav_header(&wav);
        let wav_base64 = base64::engine::general_purpose::STANDARD.encode(&wav);

        Ok(TtsSynthesisResponse {
            wav_base64,
            sample_rate,
            duration_ms,
            engine_id: tts.engine_id().to_string(),
            elapsed_ms,
        })
    }

    pub fn unload_idle_tts(&self) -> CoreResult<()> {
        let tts = self
            .tts
            .read()
            .map_err(|e| CoreError::Tts(e.to_string()))?
            .clone();
        tts.unload_idle()
    }

    pub fn transcribe_asr(&self, req: &AsrTranscribeRequest) -> CoreResult<AsrResult> {
        self.transcribe_on_route(req, None)
    }

    pub fn transcribe_recording(
        &self,
        req: &AsrTranscribeRequest,
        recorded_version: u64,
    ) -> CoreResult<AsrResult> {
        self.transcribe_on_route(req, Some(recorded_version))
    }

    fn transcribe_on_route(
        &self,
        req: &AsrTranscribeRequest,
        recorded_version: Option<u64>,
    ) -> CoreResult<AsrResult> {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(req.wav_base64.trim())
            .map_err(|e| CoreError::InvalidInput(format!("invalid base64 audio: {e}")))?;
        let pcm_16k = decode_wav_or_pcm16_to_f32(&raw)?;
        self.transcribe_pcm_on_route(
            &pcm_16k,
            &req.options,
            AsrInputEvidence::RawPtt,
            recorded_version,
        )
    }

    pub fn transcribe_pcm_on_route(
        &self,
        pcm_16k: &[f32],
        opts: &AsrOptions,
        evidence: AsrInputEvidence,
        recorded_version: Option<u64>,
    ) -> CoreResult<AsrResult> {
        self.transcribe_pcm(pcm_16k, opts, evidence, recorded_version, false)
            .map(|(result, _)| result)
    }

    pub fn transcribe_chat_pcm_on_route(
        &self,
        pcm_16k: &[f32],
        opts: &AsrOptions,
        evidence: AsrInputEvidence,
        recorded_version: Option<u64>,
    ) -> CoreResult<(AsrResult, ChatPauseCommas)> {
        self.transcribe_pcm(pcm_16k, opts, evidence, recorded_version, true)
    }

    fn transcribe_pcm(
        &self,
        pcm_16k: &[f32],
        opts: &AsrOptions,
        evidence: AsrInputEvidence,
        recorded_version: Option<u64>,
        ordinary_chat: bool,
    ) -> CoreResult<(AsrResult, ChatPauseCommas)> {
        let mut effective_opts = opts.clone();
        match effective_opts.study_mode {
            AsrStudyMode::JpKana => {
                effective_opts.language = "ja".to_string();
                effective_opts.initial_prompt = None;
            }
            AsrStudyMode::ZhMeaning => {
                effective_opts.language = "zh".to_string();
            }
            AsrStudyMode::None => {}
        }

        let ja_chat_text = effective_opts.study_mode == AsrStudyMode::None
            && effective_opts.language.eq_ignore_ascii_case("ja");
        let collect_pauses = ordinary_chat
            && ja_chat_text
            && !effective_opts.translate
            && self.config.read().is_ok_and(|cfg| {
                cfg.asr.provider_mode == crate::dto::AsrProviderMode::ReazonSpeechLocal
                    && cfg.asr.reazon_pause_comma
            });
        let (mut result, pauses, pause_engine) = {
            let route = self.asr.read().map_err(|e| CoreError::Asr(e.to_string()))?;
            if recorded_version.is_some_and(|version| version != route.version) {
                return Err(CoreError::InvalidInput(
                    "识别服务已更改，本段录音已丢弃，请重新录音。".into(),
                ));
            }
            if collect_pauses {
                let (result, pauses) = route.engine.transcribe_with_pauses(pcm_16k, &effective_opts, evidence)?;
                (result, pauses, Some(route.engine.clone()))
            } else {
                (route.engine.transcribe_segment(pcm_16k, &effective_opts, evidence)?, Vec::new(), None)
            }
        };

        if effective_opts.study_mode == AsrStudyMode::JpKana {
            let trimmed = result.text.trim();
            if !trimmed.is_empty() {
                if reading_assist::contains_hangul(trimmed) || looks_chinese(trimmed) {
                    return Err(CoreError::InvalidInput(
                        "语音识别疑似漂移为韩语或中文，请再读一次，或切回本地 Whisper 识别（本次不计答错）。"
                            .into(),
                    ));
                }
                let tokenizer = self
                    .tokenizer
                    .read()
                    .map_err(|e| CoreError::Tokenizer(e.to_string()))?
                    .clone();
                if let Ok(tokens) =
                    tokenizer.tokenize(&reading_assist::expand_japanese_digits_to_kana(trimmed))
                {
                    let kana = reading_assist::tokens_to_study_kana(&tokens);
                    if !kana.trim().is_empty() {
                        result.text = kana.clone();
                        for seg in &mut result.segments {
                            if let Ok(seg_tokens) = tokenizer.tokenize(
                                &reading_assist::expand_japanese_digits_to_kana(&seg.text),
                            ) {
                                let seg_kana = reading_assist::tokens_to_study_kana(&seg_tokens);
                                if !seg_kana.trim().is_empty() {
                                    seg.text = seg_kana;
                                }
                            }
                        }
                    }
                }
            }
        } else if ja_chat_text {
            let tokenizer = if pauses.is_empty() {
                None
            } else {
                self.tokenizer.read().ok().map(|guard| guard.clone())
            };
            let commas = punctuate_ja_asr_result(&mut result, &pauses, tokenizer.as_deref(), pause_engine.as_deref());
            if collect_pauses {
                tracing::debug!(
                    physical_segments = result.segments.len(),
                    final_pause_commas = commas.0.len(),
                    "Japanese chat pause punctuation"
                );
            }
            return Ok((result, commas));
        }
        Ok((result, ChatPauseCommas::default()))
    }

    pub fn tokenize(&self, text: &str) -> CoreResult<Vec<Token>> {
        let tokenizer = self
            .tokenizer
            .read()
            .map_err(|e| CoreError::Tokenizer(e.to_string()))?
            .clone();
        tokenizer.tokenize(text)
    }

    pub fn furigana(&self, text: &str) -> CoreResult<Vec<RubySpan>> {
        let tokenizer = self
            .tokenizer
            .read()
            .map_err(|e| CoreError::Tokenizer(e.to_string()))?
            .clone();
        tokenizer.furigana(text)
    }
}

fn inspect_wav_header(wav: &[u8]) -> (u32, u32) {
    if wav.len() >= 44 && &wav[0..4] == b"RIFF" && &wav[8..12] == b"WAVE" {
        let sample_rate = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]).max(1);
        let byte_rate = u32::from_le_bytes([wav[28], wav[29], wav[30], wav[31]]).max(1);
        let data_len = wav.len().saturating_sub(44) as u64;
        let duration_ms = ((data_len * 1000) / byte_rate as u64) as u32;
        (sample_rate, duration_ms)
    } else {
        (24_000, 0)
    }
}

fn punctuate_ja_asr_result(
    result: &mut AsrResult,
    pauses: &[SegmentPauses],
    tokenizer: Option<&dyn Tokenizer>,
    engine: Option<&dyn AsrEngine>,
) -> ChatPauseCommas {
    let mut joined = String::with_capacity(result.text.len() + result.segments.len() * 3);
    let mut remaining = result.text.as_str();
    let mut prev_end_ms: Option<u32> = None;
    let mut commas = Vec::new();
    let mut pauses = pauses.iter().peekable();
    for (index, seg) in result.segments.iter().enumerate() {
        let piece = seg.text.trim();
        if piece.is_empty() {
            continue;
        }
        let Some(after_piece) = remaining.trim_start().strip_prefix(piece) else {
            // Only insert punctuation where the segments align to the original transcript.
            return ChatPauseCommas::default();
        };
        if let Some(prev_end) = prev_end_ms {
            let gap_ms = seg.start_ms.saturating_sub(prev_end);
            if !ends_asr_punctuation(&joined) {
                if gap_ms >= 650 {
                    joined.push('。');
                } else if gap_ms >= 260 {
                    joined.push('、');
                }
            }
        }
        let consumed = remaining.len() - after_piece.len();
        if let Some(evidence) = pauses.next_if(|pause| pause.segment == index) {
            if let Some(tokenizer) = tokenizer {
                let start = joined.len() + consumed - piece.len();
                let syntax = tokenizer.pause_comma_boundaries(piece);
                let (cuts, lexical_hits, model_hits) = pause_comma::select(evidence, &syntax, || {
                    let proposals = engine.map_or_else(Vec::new, |engine| engine.pause_comma_proposals(piece));
                    if proposals.is_empty() {
                        Vec::new()
                    } else {
                        tokenizer.pause_comma_model_boundaries(piece, &proposals)
                    }
                });
                tracing::debug!(
                    qualified_valleys = evidence.valleys.len(),
                    lexical_hits, model_hits,
                    "Japanese pause comma alignment"
                );
                commas.extend(cuts.into_iter().map(|byte| start + byte));
            }
        }
        joined.push_str(&remaining[..consumed]);
        if !ends_asr_punctuation(piece) {
            if let Some(mark) = ja_asr_terminal_mark(piece, seg.intonation.as_ref()) {
                joined.push(mark);
            }
        }
        remaining = after_piece;
        prev_end_ms = Some(seg.end_ms);
    }
    if prev_end_ms.is_some() && remaining.trim().is_empty() {
        joined.push_str(remaining);
        result.text = joined;
        return ChatPauseCommas(commas);
    }
    ChatPauseCommas::default()
}

fn ends_asr_punctuation(text: &str) -> bool {
    text.ends_with(['。', '！', '？', '!', '?', '、', ',', '…', '.'])
}

fn ja_asr_terminal_mark(text: &str, intonation: Option<&AsrIntonationHint>) -> Option<char> {
    let has_suffix = |suffixes: &[&str]| suffixes.iter().any(|suffix| text.ends_with(suffix));
    let non_question = has_suffix(&["とか", "かどうか", "というか", "なんか"]);
    let chars = text.chars().count();
    if !non_question
        && (has_suffix(&[
            "ですか",
            "ますか",
            "でしょうか",
            "ませんか",
            "かな",
            "かしら",
            "っけ",
            "のか",
        ]) || (chars >= 2 && matches!(intonation, Some(AsrIntonationHint::Rising))))
    {
        return Some('？');
    }
    let emphatic = matches!(
        intonation,
        Some(AsrIntonationHint::Emphatic | AsrIntonationHint::VeryEmphatic)
    );
    let strong_ending = has_suffix(&[
        "ぞ",
        "ぜ",
        "しろ",
        "やめろ",
        "だめだ",
        "すごい",
        "やばい",
        "ありがとう",
        "おはよう",
    ]);
    let very_loud_short =
        (2..=8).contains(&chars) && matches!(intonation, Some(AsrIntonationHint::VeryEmphatic));
    (emphatic && strong_ending || very_loud_short).then_some('！')
}

fn decode_wav_or_pcm16_to_f32(raw: &[u8]) -> CoreResult<Vec<f32>> {
    let pcm_bytes = if raw.len() >= 44 && &raw[0..4] == b"RIFF" && &raw[8..12] == b"WAVE" {
        // Locate "data" subchunk safely (handles optional LIST/JUNK headers).
        let mut pos = 12usize;
        let mut found = None;
        while pos + 8 <= raw.len() {
            let chunk_id = &raw[pos..pos + 4];
            let chunk_size =
                u32::from_le_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]])
                    as usize;
            let data_start = pos + 8;
            if chunk_id == b"data" {
                let data_end = data_start.saturating_add(chunk_size).min(raw.len());
                found = Some(&raw[data_start..data_end]);
                break;
            }
            pos = data_start.saturating_add(chunk_size + (chunk_size % 2));
        }
        found.ok_or_else(|| CoreError::InvalidInput("WAV missing data chunk".into()))?
    } else {
        raw
    };

    if pcm_bytes.len() < 2 || pcm_bytes.len() % 2 != 0 {
        return Err(CoreError::InvalidInput(
            "expected non-empty 16-bit PCM audio payload".into(),
        ));
    }

    let mut samples = Vec::with_capacity(pcm_bytes.len() / 2);
    for chunk in pcm_bytes.as_chunks::<2>().0 {
        let s = i16::from_le_bytes(*chunk);
        samples.push(s as f32 / 32768.0);
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{match_voice_command, VoiceCommandAction, VoiceCommandBinding, VoiceCommandsConfig};
    use crate::dto::AsrSegment;
    use crate::pause_comma::{SyntaxBoundary, SyntaxStrength, TimedBoundary};
    use crate::service::{MockAsrEngine, MockTokenizer};
    use crate::wake::{strip_wake_prefix_with_tokens, WakePrefixOutcome};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const CLAUSE: &str = "雨だから";
    const BODY: &str = "雨だから音楽を止める";
    const WAKE: &str = "ひより、";

    struct PauseEngine(AtomicUsize);

    impl AsrEngine for PauseEngine {
        fn active_backend(&self) -> crate::dto::AsrBackendInfo {
            MockAsrEngine.active_backend()
        }

        fn transcribe(&self, _: &[f32], _: &AsrOptions) -> CoreResult<AsrResult> {
            Ok(AsrResult {
                text: format!(" {WAKE}{BODY}"),
                segments: vec![AsrSegment {
                    text: format!("{WAKE}{BODY}"),
                    start_ms: 0, end_ms: 1200, intonation: None,
                }],
                backend: self.active_backend(),
                elapsed_ms: 0,
            })
        }

        fn transcribe_with_pauses(
            &self, pcm: &[f32], options: &AsrOptions, _: AsrInputEvidence,
        ) -> CoreResult<(AsrResult, Vec<SegmentPauses>)> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok((self.transcribe(pcm, options)?, vec![SegmentPauses {
                segment: 0,
                anchors: vec![TimedBoundary { byte: WAKE.len() + CLAUSE.len(), sample: 8_000 }],
                valleys: std::iter::once(5_440..10_560).collect(),
            }]))
        }
    }

    struct PauseDictionary;

    impl Tokenizer for PauseDictionary {
        fn tokenize(&self, text: &str) -> CoreResult<Vec<Token>> {
            MockTokenizer.tokenize(text)
        }

        fn furigana(&self, text: &str) -> CoreResult<Vec<RubySpan>> {
            MockTokenizer.furigana(text)
        }

        fn pause_comma_boundaries(&self, text: &str) -> Vec<SyntaxBoundary> {
            text.find(CLAUSE).map(|start| SyntaxBoundary {
                byte: start + CLAUSE.len(), morpheme: 4, strength: SyntaxStrength::Connective,
            }).into_iter().collect()
        }
    }

    #[test]
    fn chat_pause_commas_preserve_the_service_baseline_and_wake_remainder() {
        let core = CoreService::with_mocks();
        let engine = Arc::new(PauseEngine(AtomicUsize::new(0)));
        core.set_asr_engine(engine.clone()).unwrap();
        let mut config = core.get_config().unwrap();
        let route = Some(core.asr_route_version().unwrap());
        let opts = AsrOptions::default();
        let endpointed = AsrInputEvidence::Endpointed { speech_ms: 400 };

        let (off, commas) = core.transcribe_chat_pcm_on_route(&[], &opts, endpointed, route).unwrap();
        assert!(commas.render(&off.text, &off.text).is_none());
        assert_eq!(engine.0.load(Ordering::Relaxed), 0);
        config.asr.reazon_pause_comma = true;
        config.asr.provider_mode = crate::dto::AsrProviderMode::ReazonSpeechLocal;
        core.update_config(config).unwrap();
        let (with_mock, commas) = core.transcribe_chat_pcm_on_route(&[], &opts, endpointed, route).unwrap();
        assert!(commas.render(&with_mock.text, &with_mock.text).is_none());
        core.set_tokenizer(Arc::new(PauseDictionary)).unwrap();
        let (on, commas) = core.transcribe_chat_pcm_on_route(&[], &opts, endpointed, route).unwrap();
        assert_eq!(serde_json::to_value(&off).unwrap(), serde_json::to_value(&on).unwrap());
        let mut rendered = commas.render(&on.text, &on.text).unwrap();
        let offset = " ".len() + WAKE.len() + CLAUSE.len();
        assert_eq!(&rendered[offset..offset + '、'.len_utf8()], "、");
        rendered.remove(offset);
        assert_eq!(rendered.as_bytes(), off.text.as_bytes());

        let WakePrefixOutcome::Remainder(clean) = strip_wake_prefix_with_tokens(&on.text, &["ひより".into()], &[Token {
            surface: "ひより".into(), base_form: "ひより".into(), reading_kana: "ひより".into(), pos: "名詞".into(),
        }]) else {
            panic!("wake prefix should strip from the original text");
        };
        assert_eq!(clean, BODY);
        assert_eq!(commas.render(&on.text, &clean).as_deref(), Some("雨だから、音楽を止める"));
        assert!(commas.render(&on.text, "雨だから音楽をとめる").is_none());
        let bindings = VoiceCommandsConfig {
            bindings: vec![VoiceCommandBinding {
                aliases: vec![BODY.into()], fast_path: true, action: VoiceCommandAction::MediaPause,
                ..Default::default()
            }],
            ..Default::default()
        };
        for fast in [false, true] {
            assert!(match_voice_command(&bindings, &clean, fast).is_some());
            assert!(match_voice_command(&bindings, &format!("{clean}？"), fast).is_none());
        }

        // Direct recognition powers standalone wake verification. The default
        // service entry also powers fast probes and sentence study.
        assert_eq!(engine.transcribe(&[], &opts).unwrap().text, off.text);
        for evidence in [AsrInputEvidence::RawPtt, endpointed] {
            assert_eq!(core.transcribe_pcm_on_route(&[], &opts, evidence, route).unwrap().text, off.text);
        }
        for study_mode in [AsrStudyMode::JpKana, AsrStudyMode::ZhMeaning] {
            let study = AsrOptions { study_mode, ..opts.clone() };
            let baseline = core.transcribe_pcm_on_route(&[], &study, endpointed, route).unwrap();
            let (on, commas) = core.transcribe_chat_pcm_on_route(&[], &study, endpointed, route).unwrap();
            assert_eq!(on.text, baseline.text);
            assert!(commas.render(&on.text, &on.text).is_none());
        }
        assert_eq!(engine.0.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn commas_keep_segment_formatting_raw_bytes_and_existing_punctuation() {
        let text = format!("  「そうですか」と聞いた。 {WAKE}{BODY}  最後ですか ");
        let mut result = AsrResult {
            text,
            segments: vec![
                AsrSegment { text: "「そうですか」と聞いた。".into(), start_ms: 0, end_ms: 300, intonation: None },
                AsrSegment { text: format!("{WAKE}{BODY}"), start_ms: 700, end_ms: 2100, intonation: Some(AsrIntonationHint::Emphatic) },
                AsrSegment { text: "最後ですか".into(), start_ms: 2800, end_ms: 3200, intonation: Some(AsrIntonationHint::Rising) },
            ],
            backend: MockAsrEngine.active_backend(),
            elapsed_ms: 0,
        };
        let mut baseline = result.clone();
        punctuate_ja_asr_result(&mut baseline, &[], None, None);
        let pauses = [SegmentPauses {
            segment: 1,
            anchors: vec![TimedBoundary { byte: WAKE.len() + CLAUSE.len(), sample: 17_000 }],
            valleys: std::iter::once(14_000..20_000).collect(),
        }];
        let edits = punctuate_ja_asr_result(&mut result, &pauses, Some(&PauseDictionary), None);
        let mut rendered = edits.render(&result.text, &result.text).unwrap();
        assert_eq!(rendered, "  「そうですか」と聞いた。 ひより、雨だから、音楽を止める。  最後ですか？ ");
        for (i, &byte) in edits.0.iter().enumerate().rev() {
            rendered.remove(byte + i * '、'.len_utf8());
        }
        assert_eq!(rendered.as_bytes(), baseline.text.as_bytes());
        assert_eq!(serde_json::to_value(result).unwrap(), serde_json::to_value(baseline).unwrap());
    }

    #[test]
    fn punctuates_japanese_asr_segments_by_pause_gap() {
        let mut res = AsrResult {
            text: "おはよう今日は暑いねまた明日".into(),
            backend: MockAsrEngine.active_backend(),
            elapsed_ms: 100,
            segments: vec![
                AsrSegment {
                    text: "おはよう".into(),
                    start_ms: 0,
                    end_ms: 600,
                    intonation: None,
                },
                AsrSegment {
                    text: "今日は暑いね".into(),
                    start_ms: 950,
                    end_ms: 1800,
                    intonation: None,
                },
                AsrSegment {
                    text: "また明日".into(),
                    start_ms: 2600,
                    end_ms: 3200,
                    intonation: None,
                },
            ],
        };
        punctuate_ja_asr_result(&mut res, &[], None, None);
        assert_eq!(res.text, "おはよう、今日は暑いね。また明日");
    }

    #[test]
    fn japanese_asr_terminal_marks_require_grammar_or_clear_prosody() {
        use AsrIntonationHint::{Emphatic, Rising, VeryEmphatic};
        for (text, intonation, expected) in [
            ("そうですか", None, "そうですか？"),
            ("行きます", Some(Rising), "行きます？"),
            ("あ", Some(Rising), "あ"),
            ("映画とか", Some(Rising), "映画とか"),
            ("行くかどうか", Some(Rising), "行くかどうか"),
            ("ありがとう", None, "ありがとう"),
            ("行ってきました", Some(Emphatic), "行ってきました"),
            ("やめろ", Some(Emphatic), "やめろ！"),
            ("待って", Some(VeryEmphatic), "待って！"),
            ("そうですか！", Some(Rising), "そうですか！"),
        ] {
            let mut result = AsrResult {
                text: text.into(),
                backend: MockAsrEngine.active_backend(),
                elapsed_ms: 0,
                segments: vec![AsrSegment {
                    start_ms: 0,
                    end_ms: 600,
                    text: text.into(),
                    intonation,
                }],
            };
            punctuate_ja_asr_result(&mut result, &[], None, None);
            assert_eq!(result.text, expected);
        }
    }

    #[test]
    fn japanese_asr_punctuation_preserves_the_original_transcript() {
        let original = "昨日 学校に行きますそれから、図書館に寄りました。";
        let mut result = AsrResult {
            text: original.into(),
            backend: MockAsrEngine.active_backend(),
            elapsed_ms: 0,
            segments: vec![
                AsrSegment {
                    text: "昨日".into(),
                    start_ms: 0,
                    end_ms: 400,
                    intonation: None,
                },
                AsrSegment {
                    text: " 学校に行きます".into(),
                    start_ms: 700,
                    end_ms: 1_600,
                    intonation: None,
                },
                AsrSegment {
                    text: "それから、図書館に寄りました。".into(),
                    start_ms: 2_300,
                    end_ms: 3_600,
                    intonation: None,
                },
            ],
        };
        punctuate_ja_asr_result(&mut result, &[], None, None);
        assert_eq!(
            result.text,
            "昨日、 学校に行きます。それから、図書館に寄りました。"
        );
        assert_eq!(result.text.remove("昨日、 学校に行きます".len()), '。');
        assert_eq!(result.text.remove("昨日".len()), '、');
        assert_eq!(result.text, original);

        result.segments[1].text = "学校に行きました".into();
        punctuate_ja_asr_result(&mut result, &[], None, None);
        assert_eq!(result.text, original);
    }
}

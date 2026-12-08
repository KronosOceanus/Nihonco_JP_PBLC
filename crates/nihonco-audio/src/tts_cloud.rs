//! OpenAI-compatible Cloud AI TTS engine (`POST /audio/speech`).
//!
//! Supports high-expressiveness neural TTS endpoints such as OpenAI `gpt-4o-mini-tts`,
//! compatible relay gateways, and Fish/Gemini OpenAI-compatible bridges with zero local
//! model disk/RAM overhead.

use std::borrow::Cow;
use std::io::{BufRead, BufReader, Read};
use std::sync::Mutex;
use std::time::Duration;

use nihonco_core::dto::{SpeakerInfo, SpeakerStyle, TtsRequest};
use nihonco_core::error::{CoreError, CoreResult};
use nihonco_core::jp::reading_assist::ruby_for_excerpt;
use nihonco_core::traits::{Tokenizer, TtsEngine};
use nihonco_core::voice_director::STEADY_CHAT_INSTRUCTION;
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde::Serialize;
use url::Url;

use crate::dashscope_sse::{self, Timestamps};
use crate::pace_text::Phrases;
use crate::steady_pace;
use crate::voice_clone::{TOKEN_PLAN_HINT, clone_origin, is_cloned_voice, is_token_plan};
use crate::wav::{decode_wav, encode_wav_pcm16, finalize_tts_pcm, postprocess_tts_wav, sample_peak};

const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SSE_BYTES: u64 = MAX_RESPONSE_BYTES * 2;
const MAX_ERROR_BODY_BYTES: u64 = 4096;
const DEFAULT_CLOUD_MODEL: &str = "gpt-4o-mini-tts";
const DEFAULT_CLOUD_VOICE: &str = "coral";
const DEFAULT_DASHSCOPE_FEMALE_VOICE: &str = "longanlingxin";
const DEFAULT_DASHSCOPE_MALE_VOICE: &str = "longanlufeng";

const BUILTIN_VOICES: &[(&str, &str)] = &[
    ("coral", "Coral（自然活泼女声）"),
    ("nova", "Nova（清亮元气女声）"),
    ("shimmer", "Shimmer（温柔柔和女声）"),
    ("sage", "Sage（沉稳知性）"),
    ("alloy", "Alloy（中性清晰）"),
    ("ballad", "Ballad（表现力叙事）"),
    ("verse", "Verse（生动对话）"),
    ("ash", "Ash（沉稳男声）"),
    ("echo", "Echo（温和男声）"),
    ("onyx", "Onyx（低沉男声）"),
    ("fable", "Fable（轻快故事感）"),
];

const JAPANESE_INSTRUCTION: &str =
    "Strictly speak in Japanese pronunciation only. Never read Japanese kanji in Mandarin Chinese.";

const QWEN_TTS_VOICES: &[(&str, &str)] = &[
    ("Cherry", "芊悦（阳光亲切女声）"),
    ("Serena", "苏瑶（温柔女声）"),
    ("Chelsie", "千雪（二次元虚拟女友）"),
    ("Momo", "茉兔（活泼撒娇女声）"),
    ("Vivian", "十三（个性女声）"),
    ("Moon", "月白（率性男声）"),
    ("Ethan", "晨煦（阳光男声）"),
];

const DASHSCOPE_VOICES: &[(&str, &str)] = &[
    ("longanlingxin", "龙安灵心（温柔知心女声）"),
    ("longanlufeng", "龙安鲁风（明亮开朗男声）"),
];

const COSYVOICE_JA_VOICES: &[(&str, &str)] = &[
    ("loongtomoka_v2", "Tomoka（日语音色女声）"),
    ("loongtomoya_v2", "Tomoya（日语音色男声）"),
];

#[derive(Debug, Clone)]
pub struct CloudAiTtsConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub voice: String,
    pub timeout: Duration,
    pub postprocess_wav: bool,
    pub steady_pace_target: Option<f32>,
    pub max_speed_scale: Option<f32>,
}

impl CloudAiTtsConfig {
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: Option<String>,
        voice: Option<String>,
    ) -> Self {
        let model = model
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_CLOUD_MODEL.to_string());
        let voice = voice
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_CLOUD_VOICE.to_string());
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            model,
            voice,
            timeout: Duration::from_secs(30),
            postprocess_wav: true,
            steady_pace_target: None,
            max_speed_scale: None,
        }
    }
}

pub struct CloudAiTtsEngine {
    base_url: String,
    api_key: String,
    model: String,
    default_voice: String,
    dashscope_mode: bool,
    cloned_voice: bool,
    token_plan: bool,
    postprocess_wav: bool,
    steady_pace_target: Option<f32>,
    max_speed_scale: Option<f32>,
    client: Client,
    audio_download: Client,
    revoked: Mutex<bool>,
}

#[derive(Serialize)]
struct SpeechRequest<'a> {
    model: &'a str,
    input: &'a str,
    voice: &'a str,
    response_format: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    speed: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<&'a str>,
}

#[derive(Serialize)]
struct DashScopeSpeechRequest<'a> {
    model: &'a str,
    input: DashScopeSpeechInput<'a>,
}

#[derive(Serialize)]
struct DashScopeSpeechInput<'a> {
    text: &'a str,
    voice: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sample_rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language_type: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language_hints: Option<[&'static str; 1]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rate: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pitch: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instruction: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    word_timestamp_enabled: Option<bool>,
}

#[derive(serde::Deserialize)]
struct DashScopeSpeechResponse {
    output: Option<DashScopeSpeechOutput>,
}

#[derive(serde::Deserialize)]
struct DashScopeSpeechOutput {
    audio: Option<DashScopeSpeechAudio>,
}

#[derive(serde::Deserialize)]
struct DashScopeSpeechAudio {
    url: Option<String>,
    data: Option<String>,
}

impl CloudAiTtsEngine {
    pub fn new(config: CloudAiTtsConfig) -> CoreResult<Self> {
        let cloned_voice = is_cloned_voice(&config.model, &config.voice);
        let base_url = if cloned_voice {
            let mut endpoint = clone_origin(&config.base_url, &config.api_key)?;
            endpoint.set_path(dashscope_speech_path(&config.model));
            endpoint.into()
        } else {
            config.base_url.trim().trim_end_matches('/').to_owned()
        };
        let parsed = Url::parse(&base_url)
            .map_err(|e| CoreError::Config(format!("云端语音 Base URL 格式无效：{e}")))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(CoreError::Config(
                "云端语音 Base URL 必须是以 http:// 或 https:// 开头的有效地址".into(),
            ));
        }

        let api_key = config.api_key.trim().to_string();
        if api_key.is_empty() {
            return Err(CoreError::Config("云端 AI 语音 API Key 未配置".into()));
        }

        let model = config.model.trim().to_string();
        if model.is_empty() {
            return Err(CoreError::Config("云端 AI 语音模型名称不能为空".into()));
        }

        let default_voice = config.voice.trim().to_string();
        if default_voice.is_empty() {
            return Err(CoreError::Config("云端 AI 语音音色不能为空".into()));
        }

        let dashscope_mode = is_dashscope_tts(&parsed, &model);

        let build = |redirects| {
            let mut builder = Client::builder()
                .timeout(config.timeout)
                .redirect(redirects);
            if crate::cloud_audio_bypasses_proxy(&parsed) {
                builder = builder.no_proxy();
            }
            builder
                .build()
                .map_err(|e| CoreError::Tts(format!("初始化云端语音客户端失败：{e}")))
        };
        let client = build(crate::credential_redirects())?;
        // The provider's audio download carries no authorization and may redirect to a CDN.
        let audio_download = if dashscope_mode {
            build(reqwest::redirect::Policy::default())?
        } else {
            client.clone()
        };

        let token_plan = cloned_voice && is_token_plan(&parsed, &api_key);
        Ok(Self {
            base_url,
            api_key,
            model,
            default_voice,
            dashscope_mode,
            cloned_voice,
            token_plan,
            postprocess_wav: config.postprocess_wav,
            steady_pace_target: config.steady_pace_target.filter(|p| (5.0..=8.5).contains(p)),
            max_speed_scale: config.max_speed_scale.filter(|p| (0.5..=1.5).contains(p)),
            client,
            audio_download,
            revoked: Mutex::new(false),
        })
    }

    fn speech_url(&self) -> String {
        if self.dashscope_mode {
            let language_api = is_qwen_tts(&self.model);
            if self.base_url.ends_with("/multimodal-generation/generation")
                || (!language_api && self.base_url.ends_with("/SpeechSynthesizer"))
            {
                return self.base_url.clone();
            }
            if let Ok(parsed) = Url::parse(&self.base_url) {
                let mut origin =
                    format!("{}://{}", parsed.scheme(), parsed.host_str().unwrap_or(""));
                if let Some(port) = parsed.port() {
                    origin.push_str(&format!(":{port}"));
                }
                return format!("{origin}{}", dashscope_speech_path(&self.model));
            }
        }
        if self.base_url.ends_with("/audio/speech") {
            self.base_url.clone()
        } else if let Ok(parsed) = Url::parse(&self.base_url) {
            if parsed.path().is_empty() || parsed.path() == "/" {
                format!("{}/v1/audio/speech", self.base_url)
            } else {
                format!("{}/audio/speech", self.base_url)
            }
        } else {
            format!("{}/audio/speech", self.base_url)
        }
    }

    fn known_voices(&self) -> Vec<(&str, String)> {
        if self.cloned_voice {
            return vec![(&self.default_voice, self.default_voice.clone())];
        }
        let presets = if self.dashscope_mode && is_qwen_tts(&self.model) {
            QWEN_TTS_VOICES
        } else if self.dashscope_mode && is_cosyvoice(&self.model) {
            COSYVOICE_JA_VOICES
        } else if self.dashscope_mode {
            DASHSCOPE_VOICES
        } else {
            BUILTIN_VOICES
        };
        let mut voices: Vec<(&str, String)> = presets
            .iter()
            .map(|(id, label)| (*id, (*label).to_string()))
            .collect();
        if !voices
            .iter()
            .any(|(id, _)| id.eq_ignore_ascii_case(&self.default_voice))
        {
            voices.insert(0, (self.default_voice.as_str(), self.default_voice.clone()));
        }
        voices
    }

    fn resolve_voice<'a>(&'a self, req: &'a TtsRequest) -> &'a str {
        if self.cloned_voice {
            return &self.default_voice;
        }
        let raw = if let Some(override_voice) = req
            .voice_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            override_voice
        } else {
            let voices = self.known_voices();
            voices
                .get(req.speaker_id as usize)
                .map(|(id, _)| *id)
                .unwrap_or(self.default_voice.as_str())
        };
        if self.dashscope_mode {
            let mapped = map_openai_voice_for_dashscope(raw);
            if is_qwen_tts(&self.model) {
                match mapped {
                    DEFAULT_DASHSCOPE_FEMALE_VOICE => "Cherry",
                    DEFAULT_DASHSCOPE_MALE_VOICE => "Ethan",
                    _ => mapped,
                }
            } else {
                mapped
            }
        } else {
            raw
        }
    }

    fn synthesize_dashscope(
        &self,
        mut payload: DashScopeSpeechRequest<'_>,
    ) -> CoreResult<(Vec<u8>, Option<Timestamps>)> {
        let url = self.speech_url();
        if self.steady_pace_target.is_some() && url.ends_with("/SpeechSynthesizer")
            && supports_word_timestamps(&self.model)
        {
            payload.input.word_timestamp_enabled = Some(true);
            if let Ok(audio) = self.send_dashscope(&url, &payload).and_then(|resp| self.read_dashscope_stream(resp)) {
                return Ok(audio);
            }
            payload.input.word_timestamp_enabled = None;
        }
        self.read_dashscope_json(self.send_dashscope(&url, &payload)?)
            .map(|wav| (wav, None))
    }

    fn send_authenticated(&self, request: RequestBuilder) -> CoreResult<Response> {
        // Block replacement until any already admitted send has returned its headers.
        // Reading the body and preparing retries do not hold this lock.
        let revoked = self.revoked.lock().unwrap_or_else(|error| error.into_inner());
        if *revoked {
            return Err(CoreError::Tts("云端语音配置已更改，请重试".into()));
        }
        request.bearer_auth(&self.api_key).send()
            .map_err(|error| CoreError::Tts(sanitize_network_error(&error)))
    }

    fn send_dashscope(&self, url: &str, payload: &DashScopeSpeechRequest<'_>) -> CoreResult<Response> {
        let body = serde_json::to_vec(payload)
            .map_err(|e| CoreError::Tts(format!("序列化百炼语音请求失败：{e}")))?;
        let mut request = self.client.post(url)
            .header("Content-Type", "application/json").body(body);
        if payload.input.word_timestamp_enabled == Some(true) {
            request = request.header("X-DashScope-SSE", "enable");
        }
        let resp = self.send_authenticated(request)?;
        let status = resp.status();
        if !status.is_success() {
            let detail = read_error_detail(resp, &self.api_key);
            return Err(CoreError::Tts(format_http_status_error(status, detail.as_deref())));
        }
        Ok(resp)
    }

    fn read_dashscope_stream(&self, resp: Response) -> CoreResult<(Vec<u8>, Option<Timestamps>)> {
        let mut reader = BufReader::new(resp.take(MAX_SSE_BYTES + 1));
        let prefix = reader.fill_buf()?;
        let has_bom = prefix.starts_with(&[0xef, 0xbb, 0xbf]);
        let prefix = if has_bom { &prefix[3..] } else { prefix };
        // Some gateways accept the request but return a complete ordinary JSON result.
        if prefix.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
            if has_bom {
                reader.consume(3);
            }
            let parsed = serde_json::from_reader(reader)
                .map_err(|e| CoreError::Tts(format!("解析百炼语音响应失败：{e}")))?;
            let wav = self.dashscope_json_audio(parsed)?;
            if complete_stream_wav(&wav) {
                return Ok((wav, None));
            }
        } else if let Some(stream) = dashscope_sse::parse(reader, MAX_RESPONSE_BYTES as usize) {
            let wav = if complete_stream_wav(&stream.bytes) {
                stream.bytes
            } else if let Some(url) = stream.url {
                self.download_dashscope_audio(&url)?
            } else {
                Vec::new()
            };
            if complete_stream_wav(&wav) {
                return Ok((wav, stream.timestamps));
            }
        }
        Err(CoreError::Tts("百炼流式响应未返回完整 WAV".into()))
    }

    fn read_dashscope_json(&self, resp: Response) -> CoreResult<Vec<u8>> {
        let mut json_bytes = Vec::new();
        resp.take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut json_bytes)
            .map_err(|e| CoreError::Tts(format!("读取百炼语音响应失败：{e}")))?;
        let parsed = serde_json::from_slice(&json_bytes)
            .map_err(|e| CoreError::Tts(format!("解析百炼语音响应失败：{e}")))?;
        self.dashscope_json_audio(parsed)
    }

    fn dashscope_json_audio(&self, parsed: DashScopeSpeechResponse) -> CoreResult<Vec<u8>> {
        let audio = parsed
            .output
            .and_then(|o| o.audio)
            .ok_or_else(|| CoreError::Tts("百炼语音服务未返回音频对象".into()))?;

        if let Some(url) = audio.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return self.download_dashscope_audio(url);
        }
        if let Some(b64) = audio.data.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return decode_base64_standard(b64)
                .map_err(|e| CoreError::Tts(format!("解码百炼音频数据失败：{e}")));
        }
        Err(CoreError::Tts("百炼语音服务未返回有效的音频地址或数据".into()))
    }

    fn download_dashscope_audio(&self, url: &str) -> CoreResult<Vec<u8>> {
        let resp = self.audio_download.get(url).send()
            .map_err(|e| CoreError::Tts(sanitize_network_error(&e)))?;
        let status = resp.status();
        if !status.is_success() {
            let detail = read_error_detail(resp, &self.api_key);
            return Err(CoreError::Tts(format_http_status_error(status, detail.as_deref())));
        }
        let mut wav = Vec::new();
        resp.take(MAX_RESPONSE_BYTES + 1).read_to_end(&mut wav)
            .map_err(|e| CoreError::Tts(format!("下载百炼 WAV 音频失败：{e}")))?;
        Ok(wav)
    }
}

impl TtsEngine for CloudAiTtsEngine {
    fn revoke_requests(&self) {
        *self.revoked.lock().unwrap_or_else(|error| error.into_inner()) = true;
    }

    fn engine_id(&self) -> &str {
        "cloud-ai-tts"
    }

    fn list_speakers(&self) -> CoreResult<Vec<SpeakerInfo>> {
        let styles = self
            .known_voices()
            .into_iter()
            .enumerate()
            .map(|(idx, (_, label))| SpeakerStyle {
                id: idx as u32,
                name: label,
            })
            .collect();
        Ok(vec![SpeakerInfo {
            name: format!("Cloud AI ({})", self.model),
            uuid: "cloud-ai-tts".to_string(),
            styles,
        }])
    }

    fn synthesize(&self, req: &TtsRequest) -> CoreResult<Vec<u8>> {
        self.synthesize_with_tokenizer(req, None)
    }

    fn synthesize_with_tokenizer(&self, req: &TtsRequest, tokenizer: Option<&dyn Tokenizer>) -> CoreResult<Vec<u8>> {
        let text = japanese_speech_text(req);
        if text.is_empty() {
            return Err(CoreError::InvalidInput("TTS text cannot be empty".into()));
        }

        let voice = self.resolve_voice(req);
        let mut speed = cloud_scale(req.speed_scale);
        if let Some(cap) = self.max_speed_scale {
            speed = Some(speed.unwrap_or(1.0).min(cap));
        }
        let pitch = cloud_scale(req.cloud_pitch_scale);
        let emotion_hint = req
            .emotion_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (wav, timestamps) = if self.dashscope_mode {
            self.synthesize_dashscope(dashscope_speech_request(
                &self.model, &text, voice, emotion_hint, speed, pitch,
            ))
            .map_err(|error| match error {
                CoreError::Tts(message) if self.token_plan => {
                    CoreError::Tts(format!("{message}。 {TOKEN_PLAN_HINT}"))
                }
                error => error,
            })?
        } else {
            let mut instructions = JAPANESE_INSTRUCTION.to_owned();
            if let Some(hint) = emotion_hint.filter(|hint| *hint != STEADY_CHAT_INSTRUCTION
                || !matches!(self.model.as_str(), "tts-1" | "tts-1-hd")) {
                instructions.push(' ');
                instructions.push_str(hint);
            }
            if let Some(pitch) = pitch.filter(|pitch| *pitch != 1.0) {
                instructions.push_str(&format!(
                    " Use a pitch ratio of {pitch:.2} relative to your natural pitch."
                ));
            }
            let payload = SpeechRequest {
                model: &self.model,
                input: &text,
                voice,
                response_format: "wav",
                speed,
                instructions: Some(&instructions),
            };

            let body = serde_json::to_vec(&payload)
                .map_err(|e| CoreError::Tts(format!("序列化云端语音请求失败：{e}")))?;

            let request = self
                .client
                .post(self.speech_url())
                .header("Content-Type", "application/json")
                .body(body);
            let resp = self.send_authenticated(request)?;

            let status = resp.status();
            if !status.is_success() {
                let detail = read_error_detail(resp, &self.api_key);
                return Err(CoreError::Tts(format_http_status_error(
                    status,
                    detail.as_deref(),
                )));
            }

            let mut wav = Vec::new();
            resp.take(MAX_RESPONSE_BYTES + 1)
                .read_to_end(&mut wav)
                .map_err(|e| CoreError::Tts(format!("读取云端语音数据失败：{e}")))?;
            (wav, None)
        };

        if wav.len() as u64 > MAX_RESPONSE_BYTES {
            return Err(CoreError::Tts("云端语音返回体积超过 16 MiB 上限".into()));
        }
        if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
            return Err(CoreError::Tts(
                "云端语音服务未返回有效的 WAV 音频（请确认模型支持 response_format=wav）".into(),
            ));
        }

        if let Some(target) = self.steady_pace_target {
            return postprocess_steady_pace(&wav, &text, req, tokenizer, timestamps.as_ref(), target, self.postprocess_wav);
        }
        if self.postprocess_wav {
            postprocess_tts_wav(&wav)
        } else {
            decode_wav(&wav)?;
            Ok(wav)
        }
    }

    fn unload_idle(&self) -> CoreResult<()> {
        Ok(())
    }
}

fn postprocess_steady_pace(
    wav: &[u8],
    text: &str,
    req: &TtsRequest,
    tokenizer: Option<&dyn Tokenizer>,
    timestamps: Option<&Timestamps>,
    target: f32,
    postprocess: bool,
) -> CoreResult<Vec<u8>> {
    let mut decoded = decode_wav(wav)?;
    let plan = Phrases::new(text, req.expected_ruby.as_deref(), tokenizer, timestamps.is_some());
    let ranges = timestamps.and_then(|times| {
        times.phrase_samples(text, &plan.ranges, decoded.sample_rate, decoded.samples.len())
    });
    let stretched = steady_pace::apply(&decoded.samples, decoded.sample_rate, target,
        &plan.mora, ranges.as_deref(), plan.allow_pause_split);
    let reference_peak = stretched.as_ref().map(|_| sample_peak(&decoded.samples));
    if let Some(stretched) = stretched {
        decoded.samples = stretched;
        if !postprocess {
            return Ok(encode_wav_pcm16(&decoded.samples, decoded.sample_rate));
        }
    }
    if postprocess {
        // Keep the original gain so unedited phrases match ordinary postprocessing sample for sample.
        Ok(finalize_tts_pcm(decoded, reference_peak))
    } else {
        Ok(wav.to_vec())
    }
}

fn complete_stream_wav(wav: &[u8]) -> bool {
    (44..=MAX_RESPONSE_BYTES as usize).contains(&wav.len())
        && &wav[..4] == b"RIFF" && &wav[8..12] == b"WAVE"
        && (36..=wav.len() - 8).contains(&(u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize))
}

fn supports_word_timestamps(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    matches!(model.as_str(), "qwen-audio-3.1-tts-flash" | "qwen-audio-3.1-tts-plus" | "qwen-audio-3.0")
        || model.starts_with("qwen-audio-3.0-") || is_cosyvoice(&model)
}

fn cloud_scale(value: Option<f32>) -> Option<f32> {
    value
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(0.5, 2.0))
}

fn is_qwen_tts(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.starts_with("qwen3-tts") || model.starts_with("qwen-tts")
}

fn dashscope_speech_path(model: &str) -> &'static str {
    if is_qwen_tts(model) {
        "/api/v1/services/aigc/multimodal-generation/generation"
    } else {
        "/api/v1/services/audio/tts/SpeechSynthesizer"
    }
}

fn is_cosyvoice(model: &str) -> bool {
    model.to_ascii_lowercase().starts_with("cosyvoice")
}

fn dashscope_speech_request<'a>(
    model: &'a str,
    text: &'a str,
    voice: &'a str,
    instruction: Option<&'a str>,
    rate: Option<f32>,
    pitch: Option<f32>,
) -> DashScopeSpeechRequest<'a> {
    let qwen_tts = is_qwen_tts(model);
    let mut instruction = instruction.filter(|s| !qwen_tts && !s.is_empty());
    if is_cosyvoice(model) {
        let lower = model.to_ascii_lowercase();
        if (lower == "cosyvoice-v3-plus" && is_cloned_voice(model, voice))
            || (instruction == Some(STEADY_CHAT_INSTRUCTION)
                && !matches!(lower.as_str(), "cosyvoice-v3-flash" | "cosyvoice-v3.5-plus" | "cosyvoice-v3.5-flash"))
        {
            instruction = None;
        } else {
            instruction = instruction.map(truncate_cosyvoice_instruction);
        }
    }
    DashScopeSpeechRequest {
        model,
        input: DashScopeSpeechInput {
            text,
            voice,
            format: (!qwen_tts).then_some("wav"),
            sample_rate: (!qwen_tts).then_some(24_000),
            language_type: qwen_tts.then_some("Japanese"),
            language_hints: (!qwen_tts).then_some(["ja"]),
            instruction,
            rate: rate.filter(|value| !qwen_tts || *value != 1.0),
            pitch: pitch.filter(|value| !qwen_tts || *value != 1.0),
            word_timestamp_enabled: None,
        },
    }
}

fn truncate_cosyvoice_instruction(text: &str) -> &str {
    let mut units = 0;
    for (offset, ch) in text.char_indices() {
        // Non-ASCII text uses the more conservative two-unit budget.
        units += if ch.is_ascii() { 1 } else { 2 };
        if units > 100 {
            return text[..offset].trim_end();
        }
    }
    text
}

fn japanese_speech_text(req: &TtsRequest) -> Cow<'_, str> {
    let text = req.text.trim();
    let is_kanji = |ch: char| ('㐀'..='鿿').contains(&ch) || ch == '々';
    let has_kana = text.chars().any(|ch| ('ぁ'..='ヿ').contains(&ch));
    let has_punct_or_space = text
        .chars()
        .any(|ch| ch.is_whitespace() || "、。！？!?…「」『』（）()・,.;:".contains(ch));
    // Only convert isolated pure-kanji words (e.g. 五月, 図書館) into kana so cloud TTS
    // never reads them in Mandarin; sentence-level polyphonic disambiguation happens
    // per-position in nihonco-core using Lindera IPADIC dictionary risk + context ruby.
    if text.chars().any(is_kanji) && !has_kana && !has_punct_or_space && text.chars().count() <= 8 {
        if let Some(spans) = req
            .expected_ruby
            .as_deref()
            .and_then(|spans| ruby_for_excerpt(spans, text))
        {
            let kana: String = spans
                .iter()
                .map(|span| span.reading.as_deref().unwrap_or(&span.text))
                .collect();
            if !kana.is_empty() && !kana.chars().any(is_kanji) {
                return Cow::Owned(kana);
            }
        }
    }
    Cow::Borrowed(text)
}

fn is_dashscope_tts(url: &Url, model: &str) -> bool {
    if url.path().ends_with("/SpeechSynthesizer")
        || url.path().ends_with("/multimodal-generation/generation")
    {
        return true;
    }
    let is_aliyun = url.host_str().is_some_and(|h| {
        h.eq_ignore_ascii_case("aliyuncs.com") || h.to_ascii_lowercase().ends_with(".aliyuncs.com")
    });
    if !is_aliyun {
        return false;
    }
    let lower = model.to_ascii_lowercase();
    lower.starts_with("qwen") || lower.starts_with("cosyvoice") || lower.contains("tts")
}

fn map_openai_voice_for_dashscope(voice: &str) -> &str {
    match voice.to_ascii_lowercase().as_str() {
        "coral" | "nova" | "shimmer" | "sage" | "alloy" | "ballad" | "verse" | "fable" => {
            DEFAULT_DASHSCOPE_FEMALE_VOICE
        }
        "ash" | "echo" | "onyx" => DEFAULT_DASHSCOPE_MALE_VOICE,
        _ => voice,
    }
}

fn read_error_detail(resp: reqwest::blocking::Response, api_key: &str) -> Option<String> {
    let mut buf = Vec::new();
    let _ = resp.take(MAX_ERROR_BODY_BYTES).read_to_end(&mut buf);
    extract_safe_error_detail_with_key(&buf, Some(api_key))
}

pub(crate) fn extract_safe_error_detail(body: &[u8]) -> Option<String> {
    extract_safe_error_detail_with_key(body, None)
}

pub(crate) fn extract_safe_error_detail_with_key(
    body: &[u8],
    api_key: Option<&str>,
) -> Option<String> {
    let raw = std::str::from_utf8(body).ok()?.trim();
    if raw.is_empty() || raw.starts_with("<!") || raw.starts_with("<html") {
        return None;
    }
    let extracted = if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) {
        let msg = val
            .get("error")
            .and_then(|e| {
                e.get("message")
                    .and_then(|m| m.as_str())
                    .or_else(|| e.as_str())
            })
            .or_else(|| val.get("message").and_then(|m| m.as_str()))
            .or_else(|| val.get("detail").and_then(|m| m.as_str()))
            .map(str::to_string);
        let code = val
            .get("code")
            .and_then(|c| c.as_str())
            .map(str::trim)
            .filter(|c| !c.is_empty());
        match (code, msg) {
            (Some(code), Some(msg)) if !msg.contains(code) => Some(format!("{code}: {msg}")),
            (_, Some(msg)) => Some(msg),
            (Some(code), None) => Some(code.to_string()),
            (None, None) => None,
        }
    } else {
        Some(raw.to_string())
    }?;
    let cleaned: String = extracted
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = collapsed.to_ascii_lowercase();
    if collapsed.is_empty()
        || ["sk-", "bearer ", "gsk_", "aiza"]
            .iter()
            .any(|marker| lower.contains(marker))
        || api_key.is_some_and(|key| !key.is_empty() && (extracted.contains(key) || collapsed.contains(key)))
    {
        return None;
    }
    let truncated: String = collapsed.chars().take(180).collect();
    Some(truncated)
}

fn decode_base64_standard(input: &str) -> Result<Vec<u8>, String> {
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !bytes.len().is_multiple_of(4) {
        return Err("base64 长度无效".into());
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                pad += 1;
                vals[i] = 0;
            } else {
                vals[i] = match b {
                    b'A'..=b'Z' => b - b'A',
                    b'a'..=b'z' => b - b'a' + 26,
                    b'0'..=b'9' => b - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => return Err("base64 含非法字符".into()),
                };
            }
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad < 1 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

fn sanitize_network_error(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "云端语音请求超时，请检查网络或代理设置".into()
    } else if err.is_connect() {
        "无法连接到云端语音服务，请检查 Base URL 或网络代理".into()
    } else {
        "云端语音请求失败，请检查网络与服务配置".into()
    }
}

fn format_http_status_error(status: StatusCode, detail: Option<&str>) -> String {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            format!(
                "云端语音鉴权失败（HTTP {}），请检查 API Key 与模型权限",
                status.as_u16()
            )
        }
        StatusCode::NOT_FOUND => match detail {
            Some(msg) => format!("云端语音接口不存在（HTTP 404：{msg}），请检查 Base URL 和模型名"),
            None => {
                "云端语音接口不存在（HTTP 404），请检查 Base URL（通常以 /v1 结尾）和模型名".into()
            }
        },
        StatusCode::TOO_MANY_REQUESTS => match detail {
            Some(msg) => format!("云端语音请求触发限流（HTTP 429：{msg}），请稍后重试"),
            None => "云端语音请求触发限流（HTTP 429），请稍后重试".into(),
        },
        _ => match detail {
            Some(msg) => format!("云端语音服务返回错误（HTTP {}：{msg}）", status.as_u16()),
            None => format!("云端语音服务返回错误（HTTP {}）", status.as_u16()),
        },
    }
}

#[cfg(test)]
#[path = "tts_cloud_pace_tests.rs"]
mod pace_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::{decode_wav, encode_wav_pcm16};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    #[test]
    fn validates_config_fields() {
        assert!(
            CloudAiTtsEngine::new(CloudAiTtsConfig::new(
                "ftp://bad.example/v1",
                "sk-test",
                None,
                None,
            ))
            .is_err()
        );
        assert!(
            CloudAiTtsEngine::new(CloudAiTtsConfig::new(
                "https://api.openai.com/v1",
                "   ",
                None,
                None,
            ))
            .is_err()
        );
    }

    #[test]
    fn cloud_ai_tts_roundtrip_sends_instructions_and_normalizes_wav() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let captured_body = Arc::new(Mutex::new(String::new()));
        let captured_auth = Arc::new(Mutex::new(String::new()));
        let body_slot = captured_body.clone();
        let auth_slot = captured_auth.clone();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(rest) = lower.strip_prefix("content-length:") {
                    content_len = rest.trim().parse().unwrap_or(0);
                } else if lower.starts_with("authorization:") {
                    *auth_slot.lock().unwrap() = line.trim().to_string();
                }
            }
            let mut body_bytes = vec![0u8; content_len];
            reader.read_exact(&mut body_bytes).unwrap();
            *body_slot.lock().unwrap() = String::from_utf8_lossy(&body_bytes).into_owned();

            let pcm: Vec<f32> = (0..2400).map(|i| (i as f32 * 0.08).sin() * 0.25).collect();
            let wav = encode_wav_pcm16(&pcm, 24_000);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                wav.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(&wav).unwrap();
        });

        let engine = CloudAiTtsEngine::new(CloudAiTtsConfig::new(
            format!("http://{addr}/v1"),
            "sk-secret-key-123",
            Some("gpt-4o-mini-tts".into()),
            Some("coral".into()),
        ))
        .expect("engine init");

        let speakers = engine.list_speakers().unwrap();
        assert!(!speakers[0].styles.is_empty());

        let wav = engine
            .synthesize(&TtsRequest {
                text: "含み益で買い増しとか、マジで突っ込みすぎだよ〜".into(),
                speaker_id: 0,
                speed_scale: Some(1.15),
                cloud_pitch_scale: None,
                pitch_scale: None,
                intonation_scale: None,
                volume_scale: None,
                emotion_hint: Some("Playful teasing friend tone in natural Japanese".into()),
                voice_override: Some("nova".into()),
                expected_ruby: Some(vec![nihonco_core::dto::RubySpan {
                    text: "五月".into(),
                    reading: Some("ごがつ".into()),
                }]),
                use_cache: false,
            })
            .expect("cloud synthesize");

        server.join().unwrap();

        let auth = captured_auth.lock().unwrap().clone();
        assert!(auth.contains("Bearer sk-secret-key-123"));
        let sent: serde_json::Value =
            serde_json::from_str(&captured_body.lock().unwrap()).expect("valid json payload");
        assert_eq!(sent["model"], "gpt-4o-mini-tts");
        assert_eq!(sent["voice"], "nova");
        assert_eq!(sent["response_format"], "wav");
        assert_eq!(
            sent["instructions"],
            format!("{JAPANESE_INSTRUCTION} Playful teasing friend tone in natural Japanese")
        );

        let decoded = decode_wav(&wav).expect("valid returned wav");
        assert_eq!(decoded.sample_rate, 24_000);
        assert_eq!(decoded.samples.len(), 2400);
    }

    #[test]
    fn cloud_ai_tts_sanitizes_401_without_leaking_key_or_body() {
        let key = "K89zz31";
        let detail = extract_safe_error_detail_with_key(b"{\"error\":\"echo K89zz31\"}", Some(key));
        let bad_request = format_http_status_error(StatusCode::BAD_REQUEST, detail.as_deref());
        assert!(!bad_request.contains(key));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_len = rest.trim().parse().unwrap_or(0);
                }
            }
            let mut drain = vec![0u8; content_len];
            let _ = reader.read_exact(&mut drain);
            let body = r#"{"error":"upstream-secret-token-leak"}"#;
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let engine = CloudAiTtsEngine::new(CloudAiTtsConfig::new(
            format!("http://{addr}/v1"),
            "sk-very-secret-key",
            None,
            None,
        ))
        .unwrap();

        let err = engine
            .synthesize(&TtsRequest {
                text: "テスト".into(),
                speaker_id: 0,
                speed_scale: None,
                cloud_pitch_scale: None,
                pitch_scale: None,
                intonation_scale: None,
                volume_scale: None,
                emotion_hint: None,
                voice_override: None,
                expected_ruby: None,
                use_cache: false,
            })
            .expect_err("401 should fail");
        server.join().unwrap();

        let msg = err.to_string();
        assert!(msg.contains("401"));
        assert!(!msg.contains("sk-very-secret-key"));
        assert!(!msg.contains("upstream-secret-token-leak"));
    }

    #[test]
    fn cloud_ai_tts_surfaces_safe_http_400_message() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_len = rest.trim().parse().unwrap_or(0);
                }
            }
            let mut drain = vec![0u8; content_len];
            let _ = reader.read_exact(&mut drain);
            let body = r#"{"code":"InvalidParameter","message":"unsupported voice Cherry"}"#;
            let resp = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let engine = CloudAiTtsEngine::new(CloudAiTtsConfig::new(
            format!("http://{addr}/v1"),
            "sk-test-key",
            None,
            None,
        ))
        .unwrap();
        let err = engine
            .synthesize(&TtsRequest {
                text: "テスト".into(),
                speaker_id: 0,
                speed_scale: None,
                cloud_pitch_scale: None,
                pitch_scale: None,
                intonation_scale: None,
                volume_scale: None,
                emotion_hint: None,
                voice_override: None,
                expected_ruby: None,
                use_cache: false,
            })
            .expect_err("400 should fail");
        server.join().unwrap();
        let msg = err.to_string();
        assert!(msg.contains("HTTP 400"));
        assert!(msg.contains("unsupported voice Cherry"));
    }

    #[test]
    fn dashscope_tts_roundtrip_fetches_wav_url_and_maps_default_voice() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let captured_body = Arc::new(Mutex::new(String::new()));
        let body_slot = captured_body.clone();

        let server = thread::spawn(move || {
            // Request 1: POST SpeechSynthesizer -> returns JSON with WAV URL
            {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_len = rest.trim().parse().unwrap_or(0);
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                reader.read_exact(&mut body_bytes).unwrap();
                *body_slot.lock().unwrap() = String::from_utf8_lossy(&body_bytes).into_owned();

                let json =
                    format!(r#"{{"output":{{"audio":{{"url":"http://{addr}/result.wav"}}}}}}"#);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    json.len(),
                    json
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
            // The anonymous download can redirect to another origin.
            let cdn = TcpListener::bind("127.0.0.1:0").unwrap();
            let (mut redirect, _) = listener.accept().unwrap();
            let mut headers = BufReader::new(redirect.try_clone().unwrap());
            let mut line = String::new();
            loop {
                line.clear();
                assert!(headers.read_line(&mut line).unwrap() > 0);
                if line.trim().is_empty() {
                    break;
                }
                assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
            }
            write!(redirect, "HTTP/1.1 302 Found\r\nLocation: http://{}/audio.wav\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", cdn.local_addr().unwrap()).unwrap();
            // Request 3: anonymous GET at the download origin.
            {
                let (mut stream, _) = cdn.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let pcm: Vec<f32> = (0..1600).map(|i| (i as f32 * 0.1).sin() * 0.3).collect();
                let wav = encode_wav_pcm16(&pcm, 24_000);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    wav.len()
                );
                stream.write_all(header.as_bytes()).unwrap();
                stream.write_all(&wav).unwrap();
            }
        });

        let engine = CloudAiTtsEngine::new(CloudAiTtsConfig::new(
            format!("http://{addr}/api/v1/services/audio/tts/SpeechSynthesizer"),
            "sk-sp-test",
            Some("qwen-audio-3.0-tts-plus".into()),
            Some("nova".into()),
        ))
        .expect("dashscope engine");

        let wav = engine
            .synthesize(&TtsRequest {
                text: "五月".into(),
                speaker_id: 0,
                speed_scale: Some(3.0),
                cloud_pitch_scale: Some(0.75),
                pitch_scale: None,
                intonation_scale: None,
                volume_scale: None,
                emotion_hint: Some("明るく優しく".into()),
                voice_override: Some("nova".into()),
                expected_ruby: Some(vec![nihonco_core::dto::RubySpan {
                    text: "五月".into(),
                    reading: Some("ごがつ".into()),
                }]),
                use_cache: false,
            })
            .expect("dashscope synthesize");
        server.join().unwrap();

        let sent: serde_json::Value = serde_json::from_str(&captured_body.lock().unwrap()).unwrap();
        assert_eq!(sent["model"], "qwen-audio-3.0-tts-plus");
        assert_eq!(sent["input"]["voice"], "longanlingxin");
        assert_eq!(sent["input"]["format"], "wav");
        assert_eq!(sent["input"]["text"], "ごがつ");
        assert_eq!(sent["input"]["rate"], 2.0);
        assert_eq!(sent["input"]["pitch"], 0.75);
        assert_eq!(sent["input"]["instruction"], "明るく優しく");
        assert_eq!(sent["input"]["language_hints"], serde_json::json!(["ja"]));

        let no_emotion = dashscope_speech_request(
            "qwen-audio-3.1-tts-flash",
            "なんでもない話",
            "longanlingxin",
            None,
            Some(1.0),
            Some(1.0),
        );
        let no_emotion_json = serde_json::to_value(no_emotion).unwrap();
        assert!(no_emotion_json["input"].get("instruction").is_none());
        assert_eq!(
            no_emotion_json["input"]["language_hints"],
            serde_json::json!(["ja"])
        );

        let decoded = decode_wav(&wav).expect("valid decoded wav");
        assert_eq!(decoded.sample_rate, 24_000);
    }

    #[test]
    fn qwen_tts_uses_japanese_language_type_on_multimodal_endpoint() {
        let engine = CloudAiTtsEngine::new(CloudAiTtsConfig::new(
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            "test",
            Some("qwen3-tts-flash".into()),
            None,
        ))
        .unwrap();
        assert!(
            engine
                .speech_url()
                .ends_with("/aigc/multimodal-generation/generation")
        );
        let payload = dashscope_speech_request(
            &engine.model,
            "ごがつ",
            "Cherry",
            None,
            Some(1.0),
            Some(1.0),
        );
        let json = serde_json::to_value(payload).unwrap();
        assert_eq!(
            json["input"],
            serde_json::json!({"text":"ごがつ","voice":"Cherry","language_type":"Japanese"})
        );
    }

    #[test]
    fn cloned_qwen_voice_uses_japanese_multimodal_synthesis() {
        let voice = "qwen-tts-vc-test-123";
        for (base_url, origin) in [
            (
                "https://dashscope.aliyuncs.com",
                "https://dashscope.aliyuncs.com",
            ),
            (
                "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
                "https://dashscope-intl.aliyuncs.com",
            ),
            (
                "https://llm-demo123.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
                "https://llm-demo123.cn-beijing.maas.aliyuncs.com",
            ),
        ] {
            let model = "qwen3-tts-vc-2026-01-22";
            let engine = CloudAiTtsEngine::new(CloudAiTtsConfig::new(
                base_url,
                "test",
                Some(model.into()),
                Some(voice.into()),
            ))
            .unwrap();
            assert!(engine.dashscope_mode);
            assert_eq!(
                engine.speech_url(),
                format!("{origin}/api/v1/services/aigc/multimodal-generation/generation")
            );
            let req = dashscope_speech_request(
                &engine.model,
                "こんにちは",
                &engine.default_voice,
                None,
                Some(1.0),
                Some(1.0),
            );
            assert_eq!(
                serde_json::to_value(req).unwrap(),
                serde_json::json!({
                    "model": model,
                    "input": { "text": "こんにちは", "voice": voice, "language_type": "Japanese" }
                })
            );
        }
    }

    #[test]
    fn cloned_qwen_audio_strips_existing_paths_and_preserves_workspace_endpoint() {
        let origin = "https://llm-demo123.cn-beijing.maas.aliyuncs.com";
        let model = "qwen-audio-3.1-tts-flash";
        let voice = "qwen-audio-3.1-tts-flash-test-123";
        for path in [
            "",
            "/compatible-mode/v1",
            "/api/v1/services/aigc/multimodal-generation/generation?old=1",
        ] {
            let engine = CloudAiTtsEngine::new(CloudAiTtsConfig::new(
                format!("{origin}{path}"),
                "test",
                Some(model.into()),
                Some(voice.into()),
            ))
            .unwrap();
            assert!(engine.cloned_voice);
            assert_eq!(
                engine.speech_url(),
                format!("{origin}/api/v1/services/audio/tts/SpeechSynthesizer")
            );
            assert_eq!(engine.known_voices(), [(voice, voice.to_owned())]);
        }
    }

    #[test]
    fn timestamp_whitelist_matches_only_known_31_models() {
        assert!(supports_word_timestamps("qwen-audio-3.1-tts-plus"));
        assert!(supports_word_timestamps("qwen-audio-3.1-tts-flash"));
        assert!(!supports_word_timestamps("qwen-audio-3.1-unknown"));
    }

    #[test]
    fn cloned_synthesis_allows_token_plan_host_or_key() {
        for (model, voice) in [
            ("qwen-audio-3.1-tts-plus", "qwen-audio-3.1-tts-plus-test-123"),
            ("qwen3-tts-vc-2026-01-22", "qwen-tts-vc-test-123"),
        ] {
            for (url, key) in [
                ("https://token-plan.cn-beijing.aliyuncs.com", "ordinary-key"),
                ("https://dashscope.aliyuncs.com", "sk-sp-test"),
            ] {
                let engine = CloudAiTtsEngine::new(CloudAiTtsConfig::new(
                    url, key, Some(model.into()), Some(voice.into()),
                )).unwrap();
                assert!(engine.token_plan);
                assert!(engine.speech_url().ends_with(dashscope_speech_path(model)));
            }
        }
    }

    #[test]
    fn preset_qwen_audio_keeps_token_plan_address() {
        let engine = CloudAiTtsEngine::new(CloudAiTtsConfig::new(
            "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
            "sk-sp-test",
            Some("qwen-audio-3.0-tts-plus".into()),
            Some("longanlingxin".into()),
        ))
        .unwrap();
        assert_eq!(
            engine.speech_url(),
            "https://token-plan.cn-beijing.maas.aliyuncs.com/api/v1/services/audio/tts/SpeechSynthesizer"
        );
    }

    #[test]
    fn preset_models_keep_workspace_origin_and_select_their_synthesis_paths() {
        let origin = "https://llm-demo123.cn-beijing.maas.aliyuncs.com";
        for (model, voice, path) in [
            (
                "qwen-audio-3.1-tts-plus",
                "longanlingxin",
                "/api/v1/services/audio/tts/SpeechSynthesizer",
            ),
            (
                "qwen3-tts-flash",
                "Cherry",
                "/api/v1/services/aigc/multimodal-generation/generation",
            ),
        ] {
            let engine = CloudAiTtsEngine::new(CloudAiTtsConfig::new(
                format!("{origin}/compatible-mode/v1"),
                "test",
                Some(model.into()),
                Some(voice.into()),
            ))
            .unwrap();
            assert!(!engine.cloned_voice);
            assert_eq!(engine.speech_url(), format!("{origin}{path}"));
        }
    }

    #[test]
    fn filters_secret_markers_and_current_custom_key() {
        for secret in [
            "SK-abcdef123456",
            "gsk_abcdef123456",
            "AIzaabcdef123456",
            "Bearer token-123",
        ] {
            assert!(
                extract_safe_error_detail_with_key(secret.as_bytes(), None).is_none(),
                "{secret}"
            );
        }
        assert!(
            extract_safe_error_detail_with_key(b"upstream rejected the request", None).is_some()
        );
        assert!(
            extract_safe_error_detail_with_key(
                b"key is my-custom-secret-123",
                Some("my-custom-secret-123")
            )
            .is_none()
        );
    }

    #[test]
    fn cloud_tts_only_converts_isolated_pure_kanji_words_to_kana() {
        let word_req = TtsRequest {
            text: "図書館".into(),
            speaker_id: 0,
            speed_scale: None,
            cloud_pitch_scale: None,
            pitch_scale: None,
            intonation_scale: None,
            volume_scale: None,
            emotion_hint: None,
            voice_override: None,
            expected_ruby: Some(vec![nihonco_core::dto::RubySpan {
                text: "図書館".into(),
                reading: Some("としょかん".into()),
            }]),
            use_cache: false,
        };
        assert_eq!(japanese_speech_text(&word_req), "としょかん");

        let sentence_req = TtsRequest {
            text: "今日はいい天気。".into(),
            expected_ruby: Some(vec![
                nihonco_core::dto::RubySpan {
                    text: "今日".into(),
                    reading: Some("きょう".into()),
                },
                nihonco_core::dto::RubySpan {
                    text: "はいい".into(),
                    reading: None,
                },
                nihonco_core::dto::RubySpan {
                    text: "天気".into(),
                    reading: Some("てんき".into()),
                },
                nihonco_core::dto::RubySpan {
                    text: "。".into(),
                    reading: None,
                },
            ]),
            ..word_req
        };
        assert_eq!(japanese_speech_text(&sentence_req), "今日はいい天気。");
    }
}

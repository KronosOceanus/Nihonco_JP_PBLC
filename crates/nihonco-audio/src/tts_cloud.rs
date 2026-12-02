//! OpenAI-compatible Cloud AI TTS engine (`POST /audio/speech`).
//!
//! Supports high-expressiveness neural TTS endpoints such as OpenAI `gpt-4o-mini-tts`,
//! compatible relay gateways, and Fish/Gemini OpenAI-compatible bridges with zero local
//! model disk/RAM overhead.

use std::io::Read;
use std::time::Duration;

use nihonco_core::dto::{SpeakerInfo, SpeakerStyle, TtsRequest};
use nihonco_core::error::{CoreError, CoreResult};
use nihonco_core::traits::TtsEngine;
use reqwest::blocking::Client;
use reqwest::StatusCode;
use serde::Serialize;
use url::Url;

use crate::wav::{decode_wav, postprocess_tts_wav};

const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
const DEFAULT_CLOUD_MODEL: &str = "gpt-4o-mini-tts";
const DEFAULT_CLOUD_VOICE: &str = "coral";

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

#[derive(Debug, Clone)]
pub struct CloudAiTtsConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub voice: String,
    pub timeout: Duration,
    pub postprocess_wav: bool,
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
        }
    }
}

pub struct CloudAiTtsEngine {
    base_url: String,
    api_key: String,
    model: String,
    default_voice: String,
    postprocess_wav: bool,
    client: Client,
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

impl CloudAiTtsEngine {
    pub fn new(config: CloudAiTtsConfig) -> CoreResult<Self> {
        let trimmed_url = config.base_url.trim().trim_end_matches('/');
        let parsed = Url::parse(trimmed_url)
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

        let mut builder = Client::builder().timeout(config.timeout);
        if is_loopback(&parsed) {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|e| CoreError::Tts(format!("初始化云端语音客户端失败：{e}")))?;

        Ok(Self {
            base_url: trimmed_url.to_string(),
            api_key,
            model,
            default_voice,
            postprocess_wav: config.postprocess_wav,
            client,
        })
    }

    fn speech_url(&self) -> String {
        if self.base_url.ends_with("/audio/speech") {
            self.base_url.clone()
        } else {
            format!("{}/audio/speech", self.base_url)
        }
    }

    fn known_voices(&self) -> Vec<(&str, String)> {
        let mut voices: Vec<(&str, String)> = BUILTIN_VOICES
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
        if let Some(override_voice) = req
            .voice_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return override_voice;
        }
        let voices = self.known_voices();
        voices
            .get(req.speaker_id as usize)
            .map(|(id, _)| *id)
            .unwrap_or(self.default_voice.as_str())
    }
}

impl TtsEngine for CloudAiTtsEngine {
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
        let text = req.text.trim();
        if text.is_empty() {
            return Err(CoreError::InvalidInput("TTS text cannot be empty".into()));
        }

        let voice = self.resolve_voice(req);
        let speed = req
            .speed_scale
            .filter(|s| s.is_finite())
            .map(|s| s.clamp(0.25, 4.0));
        let instructions = req
            .emotion_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let payload = SpeechRequest {
            model: &self.model,
            input: text,
            voice,
            response_format: "wav",
            speed,
            instructions,
        };

        let body = serde_json::to_vec(&payload)
            .map_err(|e| CoreError::Tts(format!("序列化云端语音请求失败：{e}")))?;

        let resp = self
            .client
            .post(self.speech_url())
            .bearer_auth(&self.api_key)
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .map_err(|e| CoreError::Tts(sanitize_network_error(&e)))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(CoreError::Tts(format_http_status_error(status)));
        }

        let mut wav = Vec::new();
        resp.take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut wav)
            .map_err(|e| CoreError::Tts(format!("读取云端语音数据失败：{e}")))?;

        if wav.len() as u64 > MAX_RESPONSE_BYTES {
            return Err(CoreError::Tts("云端语音返回体积超过 16 MiB 上限".into()));
        }
        if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
            return Err(CoreError::Tts(
                "云端语音服务未返回有效的 WAV 音频（请确认模型支持 response_format=wav）".into(),
            ));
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

fn is_loopback(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("localhost") | Some("127.0.0.1") | Some("::1") | Some("[::1]")
    )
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

fn format_http_status_error(status: StatusCode) -> String {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            format!("云端语音鉴权失败（HTTP {}），请检查 API Key 与模型权限", status.as_u16())
        }
        StatusCode::NOT_FOUND => {
            "云端语音接口不存在（HTTP 404），请检查 Base URL（通常以 /v1 结尾）和模型名".into()
        }
        StatusCode::TOO_MANY_REQUESTS => {
            "云端语音请求触发限流（HTTP 429），请稍后重试".into()
        }
        _ => format!("云端语音服务返回错误（HTTP {}）", status.as_u16()),
    }
}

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
        assert!(CloudAiTtsEngine::new(CloudAiTtsConfig::new(
            "ftp://bad.example/v1",
            "sk-test",
            None,
            None,
        ))
        .is_err());
        assert!(CloudAiTtsEngine::new(CloudAiTtsConfig::new(
            "https://api.openai.com/v1",
            "   ",
            None,
            None,
        ))
        .is_err());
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

            let pcm: Vec<f32> = (0..2400)
                .map(|i| (i as f32 * 0.08).sin() * 0.25)
                .collect();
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
                pitch_scale: None,
                intonation_scale: None,
                volume_scale: None,
                emotion_hint: Some("Playful teasing friend tone in natural Japanese".into()),
                voice_override: Some("nova".into()),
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
            "Playful teasing friend tone in natural Japanese"
        );

        let decoded = decode_wav(&wav).expect("valid returned wav");
        assert_eq!(decoded.sample_rate, 24_000);
        assert_eq!(decoded.samples.len(), 2400);
    }

    #[test]
    fn cloud_ai_tts_sanitizes_401_without_leaking_key_or_body() {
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
                pitch_scale: None,
                intonation_scale: None,
                volume_scale: None,
                emotion_hint: None,
                voice_override: None,
            })
            .expect_err("401 should fail");
        server.join().unwrap();

        let msg = err.to_string();
        assert!(msg.contains("401"));
        assert!(!msg.contains("sk-very-secret-key"));
        assert!(!msg.contains("upstream-secret-token-leak"));
    }
}

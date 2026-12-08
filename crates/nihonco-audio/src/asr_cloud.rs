//! OpenAI-compatible & Alibaba Cloud Bailian (DashScope) Cloud AI ASR engine.
//!
//! - Universal default: OpenAI-compatible `POST /v1/audio/transcriptions` (`multipart/form-data`),
//!   compatible with OpenAI (`gpt-4o-mini-transcribe`, `whisper-1`), Groq (`whisper-large-v3-turbo`),
//!   SiliconFlow (`FunAudioLLM/SenseVoiceSmall`), and self-hosted Faster-Whisper / SenseVoice HTTP bridges.
//! - Alibaba Cloud Bailian (`*.aliyuncs.com`): automatically routes to DashScope's native synchronous
//!   multimodal REST endpoint `POST /api/v1/services/aigc/multimodal-generation/generation` with
//!   Base64 WAV (`type: "input_audio"`, `X-DashScope-SSE: disable`) for `qwen-audio-3.0-asr-flash` etc.

use std::cell::RefCell;
use std::io::{Cursor, Read};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use std::time::{Duration, Instant};

use nihonco_core::dto::{AsrBackendInfo, AsrBackendKind, AsrOptions, AsrResult, AsrSegment};
use nihonco_core::error::{CoreError, CoreResult};
use nihonco_core::traits::AsrEngine;
use reqwest::StatusCode;
use reqwest::blocking::Client;
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use crate::tts_cloud::extract_safe_error_detail_with_key;
use crate::wav::encode_wav_pcm16;

thread_local! {
    static CAPTURE_PERMIT: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

pub fn with_capture_permit<T>(
    permit: Arc<AtomicBool>,
    work: impl FnOnce() -> CoreResult<T>,
) -> CoreResult<T> {
    ensure_permitted(&permit)?;
    struct Restore(Option<Arc<AtomicBool>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAPTURE_PERMIT.replace(self.0.take());
        }
    }
    let _scope = Restore(CAPTURE_PERMIT.replace(Some(permit.clone())));
    let result = work();
    ensure_permitted(&permit)?;
    result
}

fn ensure_permitted(permit: &AtomicBool) -> CoreResult<()> {
    if permit.load(Ordering::Acquire) {
        Ok(())
    } else {
        Err(CoreError::InvalidInput("录音已取消".into()))
    }
}

struct CaptureBody {
    permit: Arc<AtomicBool>,
    bytes: Cursor<Vec<u8>>,
}
impl Read for CaptureBody {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        ensure_permitted(&self.permit).map_err(std::io::Error::other)?;
        self.bytes.read(buf)
    }
}

fn upload_body(bytes: Vec<u8>) -> CoreResult<reqwest::blocking::Body> {
    let Some(permit) = CAPTURE_PERMIT.with_borrow(Clone::clone) else {
        return Ok(bytes.into());
    };
    ensure_permitted(&permit)?;
    let len = bytes.len() as u64;
    Ok(reqwest::blocking::Body::sized(
        CaptureBody {
            permit,
            bytes: Cursor::new(bytes),
        },
        len,
    ))
}

const DEFAULT_CLOUD_ASR_MODEL: &str = "gpt-4o-mini-transcribe";
const DEFAULT_DASHSCOPE_ASR_MODEL: &str = "qwen-audio-3.0-asr-flash";
const MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: u64 = 4096;
const ASR_SAMPLE_RATE: u32 = 16_000;
const MULTIPART_BOUNDARY: &str = "----NihoncoAsrBoundary7MA4YWxkTrZu0gW";

#[derive(Debug, Clone)]
pub struct CloudAiAsrConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub timeout: Duration,
}

impl CloudAiAsrConfig {
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: Option<String>,
    ) -> Self {
        let model = model
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_CLOUD_ASR_MODEL.to_string());
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            model,
            timeout: Duration::from_secs(30),
        }
    }
}

pub struct CloudAiAsrEngine {
    base_url: String,
    api_key: String,
    model: String,
    is_aliyun: bool,
    dashscope_mode: bool,
    client: Client,
}

#[derive(Deserialize)]
struct TranscriptionJsonResponse {
    #[serde(default)]
    text: String,
}

impl CloudAiAsrEngine {
    pub fn new(config: CloudAiAsrConfig) -> CoreResult<Self> {
        let trimmed_url = config.base_url.trim().trim_end_matches('/');
        let parsed = Url::parse(trimmed_url)
            .map_err(|e| CoreError::Config(format!("云端语音识别 Base URL 格式无效：{e}")))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(CoreError::Config(
                "云端语音识别 Base URL 必须是以 http:// 或 https:// 开头的有效地址".into(),
            ));
        }

        let api_key = config.api_key.trim().to_string();
        if api_key.is_empty() {
            return Err(CoreError::Config("云端 AI 语音识别 API Key 未配置".into()));
        }

        let mut model = config.model.trim().to_string();
        if model.is_empty() {
            return Err(CoreError::Config("云端 AI 语音识别模型名称不能为空".into()));
        }

        let is_aliyun = parsed.host_str().is_some_and(|h| {
            h.eq_ignore_ascii_case("aliyuncs.com")
                || h.to_ascii_lowercase().ends_with(".aliyuncs.com")
        });
        let dashscope_mode = parsed.path().ends_with("/multimodal-generation/generation")
            || (is_aliyun && !parsed.path().ends_with("/audio/transcriptions"));
        if dashscope_mode && model.eq_ignore_ascii_case(DEFAULT_CLOUD_ASR_MODEL) {
            model = DEFAULT_DASHSCOPE_ASR_MODEL.to_string();
        }

        let mut builder = Client::builder()
            .timeout(config.timeout)
            .redirect(crate::credential_redirects());
        if crate::cloud_audio_bypasses_proxy(&parsed) {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|e| CoreError::Asr(format!("初始化云端语音识别客户端失败：{e}")))?;

        Ok(Self {
            base_url: trimmed_url.to_string(),
            api_key,
            model,
            is_aliyun,
            dashscope_mode,
            client,
        })
    }

    fn transcriptions_url(&self) -> String {
        if self.dashscope_mode {
            if self.base_url.ends_with("/multimodal-generation/generation") {
                return self.base_url.clone();
            }
            if let Ok(parsed) = Url::parse(&self.base_url) {
                let mut origin =
                    format!("{}://{}", parsed.scheme(), parsed.host_str().unwrap_or(""));
                if let Some(port) = parsed.port() {
                    origin.push_str(&format!(":{port}"));
                }
                return format!("{origin}/api/v1/services/aigc/multimodal-generation/generation");
            }
        }
        if self.base_url.ends_with("/audio/transcriptions") {
            return self.base_url.clone();
        }
        if let Ok(parsed) = Url::parse(&self.base_url) {
            if parsed.path().is_empty() || parsed.path() == "/" {
                return format!("{}/v1/audio/transcriptions", self.base_url);
            }
        }
        format!("{}/audio/transcriptions", self.base_url)
    }

    fn transcribe_dashscope(&self, wav: &[u8], opts: &AsrOptions) -> CoreResult<String> {
        let data_uri = crate::voice_clone::audio_data_uri("audio/wav", wav);
        let mut params = serde_json::json!({
            "format": "wav",
            "sample_rate": ASR_SAMPLE_RATE
        });
        let lang = opts.language.trim();
        if !lang.is_empty() && !lang.eq_ignore_ascii_case("auto") {
            let short_lang = lang
                .split(['-', '_'])
                .next()
                .unwrap_or(lang)
                .to_ascii_lowercase();
            params["asr_options"] = serde_json::json!({
                "language": short_lang
            });
        }
        let payload = serde_json::json!({
            "model": self.model,
            "input": {
                "messages": [{
                    "role": "user",
                    "content": [{
                        "type": "input_audio",
                        "input_audio": {
                            "data": data_uri
                        }
                    }]
                }]
            },
            "parameters": params
        });
        let body = serde_json::to_vec(&payload)
            .map_err(|e| CoreError::Asr(format!("序列化百炼语音识别请求失败：{e}")))?;

        let resp = self
            .client
            .post(self.transcriptions_url())
            .bearer_auth(&self.api_key)
            .header("Content-Type", "application/json")
            .header("X-DashScope-SSE", "disable")
            .body(upload_body(body)?)
            .send()
            .map_err(|e| CoreError::Asr(sanitize_network_error(&e)))?;

        let status = resp.status();
        if !status.is_success() {
            let mut err_buf = Vec::new();
            let _ = resp.take(MAX_ERROR_BODY_BYTES).read_to_end(&mut err_buf);
            let detail = extract_safe_error_detail_with_key(&err_buf, Some(&self.api_key));
            return Err(CoreError::Asr(format_http_status_error(
                status,
                detail.as_deref(),
                self.is_aliyun || self.dashscope_mode,
            )));
        }

        let mut resp_bytes = Vec::new();
        resp.take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut resp_bytes)
            .map_err(|e| CoreError::Asr(format!("读取百炼语音识别结果失败：{e}")))?;
        if resp_bytes.len() as u64 > MAX_RESPONSE_BYTES {
            return Err(CoreError::Asr("云端语音识别响应体超过限制".into()));
        }

        let parsed: Value = serde_json::from_slice(&resp_bytes)
            .map_err(|e| CoreError::Asr(format!("解析百炼语音识别响应失败：{e}")))?;
        Ok(extract_dashscope_asr_text(&parsed))
    }

    fn build_multipart_body(&self, wav: &[u8], opts: &AsrOptions) -> Vec<u8> {
        let mut body = Vec::with_capacity(wav.len() + 512);
        push_form_field(&mut body, "model", &self.model);
        push_form_field(&mut body, "response_format", "json");

        let lang = opts.language.trim();
        let is_auto = lang.eq_ignore_ascii_case("auto");
        if !lang.is_empty() && !is_auto {
            push_form_field(&mut body, "language", lang);
        }
        if let Some(prompt) = opts
            .initial_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !is_auto && !s.is_empty())
        {
            push_form_field(&mut body, "prompt", prompt);
        }

        body.extend_from_slice(format!("--{MULTIPART_BOUNDARY}\r\n").as_bytes());
        body.extend_from_slice(
            b"Content-Disposition: form-data; name=\"file\"; filename=\"recording.wav\"\r\n",
        );
        body.extend_from_slice(b"Content-Type: audio/wav\r\n\r\n");
        body.extend_from_slice(wav);
        body.extend_from_slice(format!("\r\n--{MULTIPART_BOUNDARY}--\r\n").as_bytes());
        body
    }
}

impl AsrEngine for CloudAiAsrEngine {
    fn active_backend(&self) -> AsrBackendInfo {
        AsrBackendInfo {
            kind: AsrBackendKind::Cloud,
            device_name: format!("Cloud AI ({})", self.model),
            is_discrete_gpu: false,
            fallback_reason: None,
        }
    }

    fn transcribe(&self, pcm_16k_mono: &[f32], opts: &AsrOptions) -> CoreResult<AsrResult> {
        if pcm_16k_mono.is_empty() {
            return Err(CoreError::InvalidInput("录音音频为空，无法转写".into()));
        }
        let started = Instant::now();
        let wav = encode_wav_pcm16(pcm_16k_mono, ASR_SAMPLE_RATE);

        let text = if self.dashscope_mode {
            self.transcribe_dashscope(&wav, opts)?
        } else {
            let body = self.build_multipart_body(&wav, opts);
            let content_type = format!("multipart/form-data; boundary={MULTIPART_BOUNDARY}");

            let resp = self
                .client
                .post(self.transcriptions_url())
                .bearer_auth(&self.api_key)
                .header("Content-Type", content_type)
                .body(upload_body(body)?)
                .send()
                .map_err(|e| CoreError::Asr(sanitize_network_error(&e)))?;

            let status = resp.status();
            if !status.is_success() {
                let mut err_buf = Vec::new();
                let _ = resp.take(MAX_ERROR_BODY_BYTES).read_to_end(&mut err_buf);
                let detail = extract_safe_error_detail_with_key(&err_buf, Some(&self.api_key));
                return Err(CoreError::Asr(format_http_status_error(
                    status,
                    detail.as_deref(),
                    self.is_aliyun,
                )));
            }

            let mut resp_bytes = Vec::new();
            resp.take(MAX_RESPONSE_BYTES + 1)
                .read_to_end(&mut resp_bytes)
                .map_err(|e| CoreError::Asr(format!("读取云端语音识别结果失败：{e}")))?;
            if resp_bytes.len() as u64 > MAX_RESPONSE_BYTES {
                return Err(CoreError::Asr("云端语音识别响应体超过限制".into()));
            }

            if let Ok(parsed) = serde_json::from_slice::<TranscriptionJsonResponse>(&resp_bytes) {
                parsed.text.trim().to_string()
            } else {
                String::from_utf8_lossy(&resp_bytes).trim().to_string()
            }
        };

        let elapsed_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        let duration_ms = ((pcm_16k_mono.len() as u64 * 1000) / u64::from(ASR_SAMPLE_RATE)) as u32;
        let segments = if text.is_empty() {
            Vec::new()
        } else {
            vec![AsrSegment {
                start_ms: 0,
                end_ms: duration_ms,
                text: text.clone(),
                intonation: None,
            }]
        };

        Ok(AsrResult {
            text,
            segments,
            backend: self.active_backend(),
            elapsed_ms,
        })
    }
}

fn extract_dashscope_asr_text(val: &Value) -> String {
    // 1. output.choices[0].message.content (string or [{text: "..."}])
    if let Some(content) = val.pointer("/output/choices/0/message/content") {
        if let Some(s) = content.as_str() {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        if let Some(arr) = content.as_array() {
            let joined = arr
                .iter()
                .filter_map(|item| item.get("text").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("");
            if !joined.is_empty() {
                return joined;
            }
        }
    }
    // 2. output.text / output.sentence.text / top-level text
    for ptr in ["/output/text", "/output/sentence/text", "/text"] {
        if let Some(s) = val.pointer(ptr).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

fn push_form_field(body: &mut Vec<u8>, name: &str, value: &str) {
    body.extend_from_slice(format!("--{MULTIPART_BOUNDARY}\r\n").as_bytes());
    body.extend_from_slice(
        format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
    );
    body.extend_from_slice(value.as_bytes());
    body.extend_from_slice(b"\r\n");
}

fn sanitize_network_error(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "云端语音识别请求超时，请检查网络或代理设置".into()
    } else if err.is_connect() {
        "无法连接到云端语音识别服务，请检查 Base URL 或网络代理".into()
    } else {
        "云端语音识别请求失败，请检查网络与服务配置".into()
    }
}

fn format_http_status_error(status: StatusCode, detail: Option<&str>, is_aliyun: bool) -> String {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            format!(
                "云端语音识别鉴权失败（HTTP {}），请检查 API Key 与模型权限",
                status.as_u16()
            )
        }
        StatusCode::NOT_FOUND if is_aliyun => match detail {
            Some(msg) => format!(
                "阿里云百炼语音识别返回 HTTP 404（{msg}），请确认模型名称（推荐 qwen-audio-3.0-asr-flash）与 API Key 权限"
            ),
            None => "阿里云百炼语音识别返回 HTTP 404，请确认模型名称（推荐 qwen-audio-3.0-asr-flash）与 API Key 权限".into(),
        },
        StatusCode::NOT_FOUND => match detail {
            Some(msg) => format!("云端语音识别接口不存在（HTTP 404：{msg}），请检查 Base URL（通常以 /v1 结尾）和模型名"),
            None => "云端语音识别接口不存在（HTTP 404），请检查 Base URL（通常以 /v1 结尾）和模型名".into(),
        },
        StatusCode::TOO_MANY_REQUESTS => match detail {
            Some(msg) => format!("云端语音识别请求触发限流（HTTP 429：{msg}），请稍后重试"),
            None => "云端语音识别请求触发限流（HTTP 429），请稍后重试".into(),
        },
        _ => match detail {
            Some(msg) => format!("云端语音识别服务返回错误（HTTP {}：{msg}）", status.as_u16()),
            None => format!("云端语音识别服务返回错误（HTTP {}）", status.as_u16()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hard_mute_revokes_queued_uploads_body_reads_and_late_results() {
        let permit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut body = super::CaptureBody {
            permit: permit.clone(),
            bytes: std::io::Cursor::new(vec![1; 128]),
        };
        let late = super::with_capture_permit(permit.clone(), || {
            permit.store(false, std::sync::atomic::Ordering::Release);
            assert!(super::upload_body(vec![1; 32]).is_err());
            assert!(std::io::Read::read(&mut body, &mut [0; 8]).is_err());
            Ok("late")
        });
        assert!(late.is_err());
        assert!(
            super::with_capture_permit(permit, || -> nihonco_core::CoreResult<()> {
                panic!("queued ASR ran")
            })
            .is_err()
        );
    }
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    #[test]
    fn multipart_omits_language_and_prompt_for_auto() {
        let engine =
            CloudAiAsrEngine::new(CloudAiAsrConfig::new("http://localhost", "fixture", None))
                .unwrap();
        for language in ["auto", "  AUTO  ", "ja"] {
            let options = AsrOptions {
                language: language.into(),
                initial_prompt: Some("日本語会話".into()),
                ..AsrOptions::default()
            };
            let body = String::from_utf8(engine.build_multipart_body(b"", &options)).unwrap();
            assert_eq!(body.contains("name=\"language\""), language == "ja");
            assert_eq!(body.contains("name=\"prompt\""), language == "ja");
            assert_eq!(body.contains("日本語会話"), language == "ja");
        }
    }

    #[test]
    fn cloud_ai_asr_multipart_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let captured_path = Arc::new(Mutex::new(String::new()));
        let captured_body = Arc::new(Mutex::new(Vec::<u8>::new()));
        let path_slot = captured_path.clone();
        let body_slot = captured_body.clone();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first_line = String::new();
            reader.read_line(&mut first_line).unwrap();
            *path_slot.lock().unwrap() = first_line;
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
            *body_slot.lock().unwrap() = body_bytes;

            let json = r#"{"text":"おはようございます"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                json.len(),
                json
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let engine = CloudAiAsrEngine::new(CloudAiAsrConfig::new(
            format!("http://{addr}"),
            "sk-asr-test",
            Some("whisper-large-v3-turbo".into()),
        ))
        .expect("engine init");

        let pcm = vec![0.1_f32; 8_000];
        let result = engine
            .transcribe(
                &pcm,
                &AsrOptions {
                    language: "ja".into(),
                    initial_prompt: Some("Nihonco".into()),
                    translate: false,
                    study_mode: Default::default(),
                },
            )
            .expect("cloud transcribe");
        server.join().unwrap();

        assert!(
            captured_path
                .lock()
                .unwrap()
                .starts_with("POST /v1/audio/transcriptions")
        );
        let body = String::from_utf8_lossy(&captured_body.lock().unwrap()).into_owned();
        assert!(body.contains("whisper-large-v3-turbo"));
        assert!(body.contains("name=\"language\"\r\n\r\nja"));
        assert!(body.contains("name=\"prompt\"\r\n\r\nNihonco"));
        assert!(body.contains("RIFF"));

        assert_eq!(result.text, "おはようございます");
        assert_eq!(result.backend.kind, AsrBackendKind::Cloud);
        assert_eq!(result.segments.len(), 1);
    }

    #[test]
    fn cloud_ai_asr_sanitizes_401_and_hints_aliyun_404() {
        let key = "q8Z";
        let detail = extract_safe_error_detail_with_key(b"{\"error\":\"echo q8Z\"}", Some(key));
        let bad_request = format_http_status_error(StatusCode::BAD_REQUEST, detail.as_deref(), false);
        assert!(!bad_request.contains(key));
        let msg401 =
            format_http_status_error(StatusCode::UNAUTHORIZED, Some("sk-secret-leak"), false);
        assert!(msg401.contains("401"));
        assert!(!msg401.contains("sk-secret-leak"));

        let msg404 = format_http_status_error(StatusCode::NOT_FOUND, Some("Api not found."), true);
        assert!(msg404.contains("阿里云百炼"));
        assert!(msg404.contains("qwen-audio-3.0-asr-flash"));
    }

    #[test]
    fn dashscope_asr_native_multimodal_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let captured_headers = Arc::new(Mutex::new(String::new()));
        let captured_body = Arc::new(Mutex::new(String::new()));
        let headers_slot = captured_headers.clone();
        let body_slot = captured_body.clone();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut headers = String::new();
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
                headers.push_str(&line);
            }
            *headers_slot.lock().unwrap() = headers;
            let mut body_bytes = vec![0u8; content_len];
            reader.read_exact(&mut body_bytes).unwrap();
            *body_slot.lock().unwrap() = String::from_utf8_lossy(&body_bytes).into_owned();

            let json = r#"{"output":{"choices":[{"message":{"content":[{"text":"こんにちは。今日もいい天気ですね。"}]}}]}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                json.len(),
                json
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let engine = CloudAiAsrEngine::new(CloudAiAsrConfig::new(
            format!("http://{addr}/api/v1/services/aigc/multimodal-generation/generation"),
            "sk-dashscope-test",
            None,
        ))
        .expect("dashscope engine init");

        let pcm = vec![0.05_f32; 4_000];
        let result = engine
            .transcribe(
                &pcm,
                &AsrOptions {
                    language: "  AUTO  ".into(),
                    initial_prompt: Some("日本語会話".into()),
                    ..AsrOptions::default()
                },
            )
            .expect("dashscope transcribe");
        server.join().unwrap();

        let headers = captured_headers.lock().unwrap().to_ascii_lowercase();
        assert!(headers.contains("x-dashscope-sse: disable"));
        assert!(headers.contains("authorization: bearer sk-dashscope-test"));

        let sent: Value = serde_json::from_str(&captured_body.lock().unwrap()).unwrap();
        assert_eq!(sent["model"], "qwen-audio-3.0-asr-flash");
        assert_eq!(sent["parameters"]["format"], "wav");
        assert_eq!(sent["parameters"]["sample_rate"], 16000);
        assert!(sent["parameters"].get("asr_options").is_none());
        assert!(!captured_body.lock().unwrap().contains("日本語会話"));
        let data_uri = sent["input"]["messages"][0]["content"][0]["input_audio"]["data"]
            .as_str()
            .unwrap();
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let payload = data_uri.strip_prefix("data:audio/wav;base64,").unwrap();
        assert_eq!(
            STANDARD.decode(payload).unwrap(),
            encode_wav_pcm16(&pcm, ASR_SAMPLE_RATE)
        );
        assert_eq!(result.text, "こんにちは。今日もいい天気ですね。");
    }
}

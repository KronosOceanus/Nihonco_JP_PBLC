//! OpenAI-compatible Cloud AI ASR engine (`POST /v1/audio/transcriptions`).
//!
//! Encodes captured 16 kHz mono PCM to a standard WAV buffer and uploads it as
//! `multipart/form-data`, compatible with OpenAI (`gpt-4o-mini-transcribe`, `whisper-1`),
//! Groq (`whisper-large-v3-turbo`), SiliconFlow (`FunAudioLLM/SenseVoiceSmall`), and
//! self-hosted Faster-Whisper / SenseVoice HTTP bridges.

use std::io::Read;
use std::time::{Duration, Instant};

use nihonco_core::dto::{AsrBackendInfo, AsrBackendKind, AsrOptions, AsrResult, AsrSegment};
use nihonco_core::error::{CoreError, CoreResult};
use nihonco_core::traits::AsrEngine;
use reqwest::blocking::Client;
use reqwest::StatusCode;
use serde::Deserialize;
use url::Url;

use crate::tts_cloud::extract_safe_error_detail;
use crate::wav::encode_wav_pcm16;

const DEFAULT_CLOUD_ASR_MODEL: &str = "gpt-4o-mini-transcribe";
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

        let model = config.model.trim().to_string();
        if model.is_empty() {
            return Err(CoreError::Config("云端 AI 语音识别模型名称不能为空".into()));
        }

        let is_aliyun = parsed.host_str().is_some_and(|h| {
            h.eq_ignore_ascii_case("aliyuncs.com")
                || h.to_ascii_lowercase().ends_with(".aliyuncs.com")
        });

        let mut builder = Client::builder().timeout(config.timeout);
        if is_loopback(&parsed) {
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
            client,
        })
    }

    fn transcriptions_url(&self) -> String {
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

    fn build_multipart_body(&self, wav: &[u8], opts: &AsrOptions) -> Vec<u8> {
        let mut body = Vec::with_capacity(wav.len() + 512);
        push_form_field(&mut body, "model", &self.model);
        push_form_field(&mut body, "response_format", "json");

        let lang = opts.language.trim();
        if !lang.is_empty() && !lang.eq_ignore_ascii_case("auto") {
            push_form_field(&mut body, "language", lang);
        }
        if let Some(prompt) = opts
            .initial_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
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
        let body = self.build_multipart_body(&wav, opts);
        let content_type = format!("multipart/form-data; boundary={MULTIPART_BOUNDARY}");

        let resp = self
            .client
            .post(self.transcriptions_url())
            .bearer_auth(&self.api_key)
            .header("Content-Type", content_type)
            .body(body)
            .send()
            .map_err(|e| CoreError::Asr(sanitize_network_error(&e)))?;

        let status = resp.status();
        if !status.is_success() {
            let mut err_buf = Vec::new();
            let _ = resp.take(MAX_ERROR_BODY_BYTES).read_to_end(&mut err_buf);
            let detail = extract_safe_error_detail(&err_buf);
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

        let text = if let Ok(parsed) = serde_json::from_slice::<TranscriptionJsonResponse>(&resp_bytes)
        {
            parsed.text.trim().to_string()
        } else {
            String::from_utf8_lossy(&resp_bytes).trim().to_string()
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

fn push_form_field(body: &mut Vec<u8>, name: &str, value: &str) {
    body.extend_from_slice(format!("--{MULTIPART_BOUNDARY}\r\n").as_bytes());
    body.extend_from_slice(
        format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
    );
    body.extend_from_slice(value.as_bytes());
    body.extend_from_slice(b"\r\n");
}

fn is_loopback(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("localhost") | Some("127.0.0.1") | Some("::1") | Some("[::1]")
    )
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
        StatusCode::NOT_FOUND if is_aliyun => {
            "当前阿里云百炼接口未开放标准 /audio/transcriptions 语音转写，请改用本地 Whisper，或为云端识别单独填写硅基流动 / Groq / OpenAI 等兼容接口".into()
        }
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
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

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
                },
            )
            .expect("cloud transcribe");
        server.join().unwrap();

        assert!(captured_path
            .lock()
            .unwrap()
            .starts_with("POST /v1/audio/transcriptions"));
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
        let msg401 = format_http_status_error(
            StatusCode::UNAUTHORIZED,
            Some("sk-secret-leak"),
            false,
        );
        assert!(msg401.contains("401"));
        assert!(!msg401.contains("sk-secret-leak"));

        let msg404 = format_http_status_error(StatusCode::NOT_FOUND, Some("Api not found."), true);
        assert!(msg404.contains("阿里云百炼"));
    }
}

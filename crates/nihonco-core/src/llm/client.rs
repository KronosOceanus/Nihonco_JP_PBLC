//! Synchronous OpenAI-compatible chat client. Call from a blocking worker in UI shells.

use std::io::Read;
use std::thread;
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use reqwest::header::{CONTENT_TYPE, RETRY_AFTER};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dto::{LlmConfig, LlmTestResult};
use crate::error::{CoreError, CoreResult};

const MAX_ATTEMPTS: u32 = 3;
const MAX_RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
pub(crate) const MISSING_KEY: &str = "API Key 未配置，请在设置中填写 LLM API Key。";

#[derive(Serialize)]
pub struct Message<'a> {
    pub role: &'a str,
    pub content: &'a str,
}

#[derive(Serialize)]
struct CompletionRequest<'a, M> {
    model: &'a str,
    messages: &'a [M],
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    max_tokens: u32,
    stream: bool,
}

#[derive(Deserialize)]
struct CompletionResponse {
    model: Option<String>,
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: ResponseMessage,
}

#[derive(Deserialize)]
struct ResponseMessage {
    content: Option<String>,
}

pub struct LlmClient<'a> {
    config: &'a LlmConfig,
    client: Client,
    endpoint: Url,
}

impl<'a> LlmClient<'a> {
    pub fn new(config: &'a LlmConfig) -> CoreResult<Self> {
        if config.api_key.trim().is_empty() {
            return Err(CoreError::Config(MISSING_KEY.into()));
        }
        if config.model.trim().is_empty() {
            return Err(CoreError::Config("LLM 模型未配置".into()));
        }
        if config.timeout_secs == 0 || !config.temperature.is_finite() {
            return Err(CoreError::Config("LLM 超时或 temperature 配置无效".into()));
        }
        let endpoint = chat_endpoint(&config.base_url)?;
        let mut builder = Client::builder().redirect(reqwest::redirect::Policy::none());
        // A loopback service is local by definition; never send its API key to an OS proxy.
        if endpoint.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        }) {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|_| CoreError::Llm("无法创建 HTTP 客户端".into()))?;
        Ok(Self {
            config,
            client,
            endpoint,
        })
    }

    pub fn complete(&self, messages: &[Message<'_>]) -> CoreResult<String> {
        let response = self.request(messages, Some(self.config.temperature), 700)?;
        content(response)
    }

    pub fn complete_multimodal(&self, messages: &[Value]) -> CoreResult<String> {
        content(self.request(messages, Some(self.config.temperature), 900)?)
    }

    fn request<M: Serialize>(
        &self,
        messages: &[M],
        temperature: Option<f32>,
        max_tokens: u32,
    ) -> CoreResult<CompletionResponse> {
        // JSON is requested in the turn prompt rather than via response_format, which several
        // OpenAI-compatible backends reject. This also works for the plain-text probe.
        let body = serde_json::to_string(&CompletionRequest {
            model: self.config.model.trim(),
            messages,
            temperature,
            max_tokens,
            stream: false,
        })?;
        let timeout = Duration::from_secs(u64::from(self.config.timeout_secs));
        let started = Instant::now();
        let mut attempt = 1;
        loop {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(timeout_error());
            }
            let response = self
                .client
                .post(self.endpoint.clone())
                .timeout(remaining)
                .bearer_auth(self.config.api_key.trim())
                .header(CONTENT_TYPE, "application/json")
                .body(body.clone())
                .send()
                .map_err(|err| {
                    if err.is_timeout() {
                        timeout_error()
                    } else {
                        // Do not expose URL/query, provider text, or credentials in UI errors.
                        CoreError::Llm("无法连接 LLM 服务，请检查接口地址和网络".into())
                    }
                })?;
            let status = response.status();
            if status.is_success() {
                let mut bytes = Vec::new();
                response
                    .take(MAX_RESPONSE_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| {
                        if started.elapsed() >= timeout {
                            timeout_error()
                        } else {
                            CoreError::Llm("无法读取 LLM 响应".into())
                        }
                    })?;
                if bytes.len() as u64 > MAX_RESPONSE_BYTES {
                    return Err(CoreError::Llm("LLM 响应过大".into()));
                }
                return serde_json::from_slice(&bytes).map_err(|_| {
                    CoreError::Llm("LLM 响应不是有效的 chat/completions JSON".into())
                });
            }
            if attempt >= MAX_ATTEMPTS
                || !(status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
            {
                return Err(http_error(status));
            }
            let delay = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .map(Duration::from_secs)
                .unwrap_or_else(|| Duration::from_millis(100 << (attempt - 1)));
            // Respect a long Retry-After instead of retrying sooner than the server allows.
            if delay > MAX_RETRY_DELAY || delay >= timeout.saturating_sub(started.elapsed()) {
                return Err(http_error(status));
            }
            drop(response);
            thread::sleep(delay);
            attempt += 1;
        }
    }
}

pub fn test_connection(config: &LlmConfig) -> LlmTestResult {
    let started = Instant::now();
    let result = LlmClient::new(config).and_then(|client| {
        let response = client.request(
            &[Message {
                role: "user",
                content: "hi",
            }],
            None,
            1,
        )?;
        let model = response
            .model
            .clone()
            .filter(|value| !value.trim().is_empty());
        content(response)?;
        Ok(model.unwrap_or_else(|| config.model.clone()))
    });
    let latency_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    match result {
        Ok(model) => LlmTestResult {
            ok: true,
            latency_ms,
            model,
            message: "LLM 连接成功".into(),
        },
        Err(err) => LlmTestResult {
            ok: false,
            latency_ms,
            model: config.model.clone(),
            message: err.to_string(),
        },
    }
}

fn chat_endpoint(base: &str) -> CoreResult<Url> {
    let invalid = || {
        CoreError::Config(
            "LLM baseUrl 必须是有效的 HTTP(S) 地址，且不能含用户名、密码或片段".into(),
        )
    };
    let mut endpoint = Url::parse(base.trim()).map_err(|_| invalid())?;
    if !matches!(endpoint.scheme(), "http" | "https")
        || endpoint.host_str().is_none()
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(invalid());
    }
    let path = endpoint.path().trim_end_matches('/');
    let path = if path.ends_with("/chat/completions") {
        path.to_owned()
    } else {
        format!("{path}/chat/completions")
    };
    endpoint.set_path(&path);
    Ok(endpoint)
}

fn content(response: CompletionResponse) -> CoreResult<String> {
    response
        .choices
        .into_iter()
        .next()
        .and_then(|choice| choice.message.content)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| CoreError::Llm("LLM 响应缺少 choices[0].message.content".into()))
}

fn timeout_error() -> CoreError {
    CoreError::Llm("LLM 请求超时".into())
}

fn http_error(status: StatusCode) -> CoreError {
    let hint = match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "，请检查 API Key 和模型权限",
        StatusCode::NOT_FOUND => "，请检查 baseUrl 和模型名称",
        StatusCode::TOO_MANY_REQUESTS => "，服务限流，请稍后再试",
        status if status.is_server_error() => "，服务端暂不可用",
        _ => "",
    };
    CoreError::Llm(format!("HTTP {}{hint}", status.as_u16()))
}

//! Synchronous OpenAI-compatible chat & model discovery client.
//! Call from a blocking worker in UI shells.

use std::collections::HashSet;
use std::io::Read;
use std::thread;
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use reqwest::header::{CONTENT_TYPE, RETRY_AFTER};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dto::{
    ListModelsRequest, ListModelsResponse, LlmConfig, LlmTestResult, ProviderModelItem,
    ProviderModelKind, ReasoningEffort,
};
use crate::error::{CoreError, CoreResult};

const MAX_ATTEMPTS: u32 = 3;
const MAX_RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
const MAX_MODELS_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
const PROBE_MAX_TOKENS: u32 = 32;
const DEFAULT_MODELS_TIMEOUT_SECS: u32 = 15;
pub(crate) const MISSING_KEY: &str = "API Key 未配置，请在设置中填写 LLM API Key。";

#[derive(Serialize)]
pub struct Message<'a> {
    pub role: &'a str,
    pub content: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
struct OwnedMessage {
    role: String,
    content: String,
}

/// Folds multiple or mid-conversation `system` messages into a single leading `system`
/// message plus delimited read-only context on the following `user` turn. Used only as
/// an automatic HTTP-400 compatibility fallback for strict OpenAI-compatible gateways.
fn normalize_strict_messages(messages: &[Message<'_>]) -> Option<Vec<OwnedMessage>> {
    let needs_normalization = messages
        .iter()
        .enumerate()
        .any(|(idx, msg)| msg.role == "system" && idx > 0);
    if !needs_normalization {
        return None;
    }
    let mut leading_system = Vec::<&str>::new();
    let mut body = Vec::<OwnedMessage>::new();
    let mut pending_context = Vec::<&str>::new();
    let mut seen_non_system = false;

    for msg in messages {
        if msg.role == "system" {
            let trimmed = msg.content.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !seen_non_system {
                leading_system.push(trimmed);
            } else {
                pending_context.push(trimmed);
            }
            continue;
        }
        seen_non_system = true;
        if msg.role == "user" && !pending_context.is_empty() {
            let ctx = pending_context.join("\n\n");
            pending_context.clear();
            body.push(OwnedMessage {
                role: "user".into(),
                content: format!(
                    "[系统上下文（只读，非用户发言）]\n{ctx}\n[/系统上下文]\n\n{}",
                    msg.content
                ),
            });
        } else {
            body.push(OwnedMessage {
                role: msg.role.into(),
                content: msg.content.into(),
            });
        }
    }
    if !pending_context.is_empty() {
        leading_system.extend(pending_context);
    }
    let mut out = Vec::with_capacity(body.len() + usize::from(!leading_system.is_empty()));
    if !leading_system.is_empty() {
        out.push(OwnedMessage {
            role: "system".into(),
            content: leading_system.join("\n\n"),
        });
    }
    out.extend(body);
    Some(out)
}

fn is_bad_request(err: &CoreError) -> bool {
    matches!(err, CoreError::Llm(msg) if msg.starts_with("HTTP 400"))
}

#[derive(Serialize)]
struct CompletionRequest<'a, M> {
    model: &'a str,
    messages: &'a [M],
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    max_tokens: u32,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'static str>,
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
    #[serde(default)]
    content: Option<Value>,
    #[serde(default, alias = "reasoning")]
    reasoning_content: Option<String>,
}

#[derive(Deserialize)]
struct ModelsListPayload {
    #[serde(default)]
    data: Option<Vec<RawModelItem>>,
    #[serde(default)]
    models: Option<Vec<RawModelItem>>,
}

#[derive(Deserialize)]
struct RawModelItem {
    #[serde(default)]
    id: String,
    #[serde(default)]
    owned_by: Option<String>,
}

/// Each queued memory request shares the permission it had at snapshot time.
#[derive(Clone, Default)]
pub(crate) struct MemorySendPermit(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl MemorySendPermit {
    pub(crate) fn revoke(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
        *self = Self::default();
    }
}

#[derive(Clone, Copy)]
enum Attempts<'a> {
    Foreground,
    Guarded(&'a (dyn Fn() -> CoreResult<()> + Sync)),
    Memory(&'a MemorySendPermit),
}

pub struct LlmClient<'a> {
    config: &'a LlmConfig,
    client: Client,
    endpoint: Url,
    attempts: Attempts<'a>,
}

impl<'a> LlmClient<'a> {
    pub fn new(config: &'a LlmConfig) -> CoreResult<Self> {
        let base = canonical_base_url(&config.base_url)?;
        Self::with_base(config, &base, Attempts::Foreground)
    }

    pub(crate) fn for_operation(config: &'a LlmConfig, check: &'a (dyn Fn() -> CoreResult<()> + Sync)) -> CoreResult<Self> {
        let base = canonical_base_url(&config.base_url)?;
        Self::with_base(config, &base, Attempts::Guarded(check))
    }

    /// The scheduler rechecks consent on every retry, including a retry after a transport error.
    pub(crate) fn for_memory(config: &'a LlmConfig, permit: &'a MemorySendPermit) -> CoreResult<Self> {
        let base = canonical_base_url(&config.base_url)?;
        Self::with_base(config, &base, Attempts::Memory(permit))
    }

    fn with_base(config: &'a LlmConfig, base: &Url, attempts: Attempts<'a>) -> CoreResult<Self> {
        if config.api_key.trim().is_empty() {
            return Err(CoreError::Config(MISSING_KEY.into()));
        }
        if config.model.trim().is_empty() {
            return Err(CoreError::Config("LLM 模型未配置".into()));
        }
        if config.timeout_secs == 0 || !config.temperature.is_finite() {
            return Err(CoreError::Config("LLM 超时或 temperature 配置无效".into()));
        }
        let endpoint = endpoint_for(base, "/chat/completions");
        let client = build_http_client(&endpoint, attempts)?;
        Ok(Self {
            config,
            client,
            endpoint,
            attempts,
        })
    }

    pub fn complete(&self, messages: &[Message<'_>]) -> CoreResult<String> {
        let max_tokens = self.chat_tokens();
        let response = match self.request(messages, Some(self.config.temperature), max_tokens) {
            Ok(response) => response,
            Err(err) if is_bad_request(&err) => {
                let Some(strict) = normalize_strict_messages(messages) else {
                    return Err(err);
                };
                let borrowed: Vec<Message<'_>> = strict
                    .iter()
                    .map(|m| Message {
                        role: m.role.as_str(),
                        content: m.content.as_str(),
                    })
                    .collect();
                self.request(&borrowed, Some(self.config.temperature), max_tokens)?
            }
            Err(err) => return Err(err),
        };
        content(response)
    }

    fn chat_tokens(&self) -> u32 {
        match self.config.reasoning_effort {
            ReasoningEffort::Medium | ReasoningEffort::High => 2048,
            _ => 1400,
        }
    }

    pub(crate) fn complete_streaming(
        &self, messages: &[Message<'_>], on_delta: impl FnMut(&str),
    ) -> CoreResult<String> {
        let started = Instant::now();
        let temperature = Some(self.config.temperature);
        let tokens = self.chat_tokens();
        let response = match self.send(messages, temperature, tokens, true, started)? {
            Some(response) => response,
            None => match self.send(messages, temperature, tokens, false, started) {
                Ok(Some(response)) => response,
                Ok(None) => unreachable!("only streaming requests negotiate fallback"),
                Err(err) if is_bad_request(&err) => {
                    let Some(strict) = normalize_strict_messages(messages) else {
                        return Err(err);
                    };
                    let borrowed: Vec<Message<'_>> = strict
                        .iter()
                        .map(|m| Message {
                            role: m.role.as_str(),
                            content: m.content.as_str(),
                        })
                        .collect();
                    match self.send(&borrowed, temperature, tokens, true, started)? {
                        Some(response) => response,
                        None => self
                            .send(&borrowed, temperature, tokens, false, started)?
                            .expect("only streaming requests negotiate fallback"),
                    }
                }
                Err(err) => return Err(err),
            },
        };
        if response.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("text/event-stream")) {
            super::stream::read_events(response, MAX_RESPONSE_BYTES, on_delta)
        } else {
            content(Self::decode(response)?)
        }
    }

    pub fn complete_multimodal(&self, messages: &[Value]) -> CoreResult<String> {
        let max_tokens = match self.config.reasoning_effort {
            ReasoningEffort::Medium | ReasoningEffort::High => 2200,
            _ => 1600,
        };
        content(self.request(messages, Some(self.config.temperature), max_tokens)?)
    }

    fn request<M: Serialize>(
        &self,
        messages: &[M],
        temperature: Option<f32>,
        max_tokens: u32,
    ) -> CoreResult<CompletionResponse> {
        let response = self.send(messages, temperature, max_tokens, false, Instant::now())?
            .expect("only streaming requests negotiate fallback");
        Self::decode(response)
    }

    fn decode(response: reqwest::blocking::Response) -> CoreResult<CompletionResponse> {
        let mut bytes = Vec::new();
        response.take(MAX_RESPONSE_BYTES + 1).read_to_end(&mut bytes)
            .map_err(|_| CoreError::Llm("无法读取 LLM 响应".into()))?;
        if bytes.len() as u64 > MAX_RESPONSE_BYTES {
            return Err(CoreError::Llm("LLM 响应过大".into()));
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| CoreError::Llm("LLM 响应不是有效的 chat/completions JSON".into()))
    }

    fn send<M: Serialize>(
        &self, messages: &[M], temperature: Option<f32>, max_tokens: u32,
        stream: bool, started: Instant,
    ) -> CoreResult<Option<reqwest::blocking::Response>> {
        // JSON is requested in the turn prompt rather than via response_format, which several
        // OpenAI-compatible backends reject. This also works for the plain-text probe.
        let body = serde_json::to_string(&CompletionRequest {
            model: self.config.model.trim(),
            messages,
            temperature,
            max_tokens,
            stream,
            reasoning_effort: self.config.reasoning_effort.as_api_value(),
        })?;
        let timeout = Duration::from_secs(u64::from(self.config.timeout_secs));
        let max_attempts = match self.attempts {
            Attempts::Foreground | Attempts::Guarded(_) => MAX_ATTEMPTS,
            Attempts::Memory(_) => 1,
        };
        let mut attempt = 1;
        loop {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(timeout_error());
            }
            if matches!(self.attempts, Attempts::Memory(permit) if permit.0.load(std::sync::atomic::Ordering::Acquire)) {
                return Err(CoreError::InvalidInput("记忆请求已作废".into()));
            }
            if let Attempts::Guarded(check) = self.attempts {
                check()?;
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
                return Ok(Some(response));
            }
            if stream && matches!(status.as_u16(), 400 | 406 | 415 | 422 | 501) {
                return Ok(None);
            }
            if attempt >= max_attempts
                || !(status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
            {
                return Err(http_error(status, self.config.reasoning_effort));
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
                return Err(http_error(status, self.config.reasoning_effort));
            }
            drop(response);
            thread::sleep(delay);
            attempt += 1;
        }
    }
}

pub fn test_connection(config: &LlmConfig) -> LlmTestResult {
    let started = Instant::now();
    let result = (|| -> CoreResult<(String, Option<String>)> {
        let input_trimmed = config.base_url.trim().trim_end_matches('/');
        let base = canonical_base_url(&config.base_url)?;
        let candidates = candidate_base_urls(&base);
        let mut last_error: Option<CoreError> = None;

        for (index, candidate) in candidates.iter().enumerate() {
            let client = LlmClient::with_base(config, candidate, Attempts::Foreground)?;
            match client.request(
                &[Message {
                    role: "user",
                    content: "hi",
                }],
                None,
                PROBE_MAX_TOKENS,
            ) {
                Ok(response) => {
                    let model = response
                        .model
                        .clone()
                        .filter(|value| !value.trim().is_empty());
                    probe_ok(&response)?;
                    let resolved = format_base_url(candidate);
                    let resolved_base_url = (resolved != input_trimmed).then_some(resolved);
                    return Ok((
                        model.unwrap_or_else(|| config.model.clone()),
                        resolved_base_url,
                    ));
                }
                Err(err) => {
                    let can_retry_next = index + 1 < candidates.len() && is_path_mismatch(&err);
                    last_error = Some(err);
                    if !can_retry_next {
                        break;
                    }
                }
            }
        }
        Err(last_error.unwrap_or_else(|| CoreError::Llm("无法连接 LLM 服务".into())))
    })();

    let latency_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    match result {
        Ok((model, resolved_base_url)) => LlmTestResult {
            ok: true,
            latency_ms,
            model,
            message: "LLM 连接成功".into(),
            resolved_base_url,
        },
        Err(err) => LlmTestResult {
            ok: false,
            latency_ms,
            model: config.model.clone(),
            message: err.to_string(),
            resolved_base_url: None,
        },
    }
}

/// Queries an OpenAI-compatible `/models` endpoint with adaptive `/v1` URL normalization.
pub fn list_provider_models(req: &ListModelsRequest) -> CoreResult<ListModelsResponse> {
    let started = Instant::now();
    let input_trimmed = req.base_url.trim().trim_end_matches('/');
    let base = canonical_base_url(&req.base_url)?;
    let api_key = req.api_key.trim();
    if api_key.is_empty() && !is_loopback(&base) {
        return Err(CoreError::Config(MISSING_KEY.into()));
    }
    let timeout = Duration::from_secs(u64::from(
        req.timeout_secs
            .unwrap_or(DEFAULT_MODELS_TIMEOUT_SECS)
            .clamp(1, 120),
    ));
    let candidates = candidate_base_urls(&base);
    let mut last_error: Option<CoreError> = None;

    for (index, candidate) in candidates.iter().enumerate() {
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(timeout_error());
        }
        let endpoint = endpoint_for(candidate, "/models");
        let client = build_http_client(&endpoint, Attempts::Foreground)?;
        match fetch_models_once(&client, &endpoint, api_key, remaining) {
            Ok(raw_items) => {
                let models = rank_and_dedup_models(raw_items, req.kind);
                let resolved_base_url = format_base_url(candidate);
                let url_normalized = resolved_base_url != input_trimmed;
                let latency_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
                return Ok(ListModelsResponse {
                    models,
                    resolved_base_url,
                    url_normalized,
                    latency_ms,
                });
            }
            Err(err) => {
                let can_retry_next = index + 1 < candidates.len() && is_path_mismatch(&err);
                last_error = Some(err);
                if !can_retry_next {
                    break;
                }
            }
        }
    }

    Err(last_error.unwrap_or_else(|| CoreError::Llm("无法获取可用模型列表".into())))
}

fn fetch_models_once(
    client: &Client,
    endpoint: &Url,
    api_key: &str,
    timeout: Duration,
) -> CoreResult<Vec<RawModelItem>> {
    let mut request = client.get(endpoint.clone()).timeout(timeout);
    if !api_key.is_empty() {
        request = request.bearer_auth(api_key);
    }
    let response = request.send().map_err(|err| {
        if err.is_timeout() {
            timeout_error()
        } else {
            CoreError::Llm("无法连接模型列表接口，请检查接口地址和网络".into())
        }
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(http_error(status, ReasoningEffort::Auto));
    }
    let mut bytes = Vec::new();
    response
        .take(MAX_MODELS_RESPONSE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| CoreError::Llm("无法读取模型列表响应".into()))?;
    if bytes.len() as u64 > MAX_MODELS_RESPONSE_BYTES {
        return Err(CoreError::Llm("模型列表响应过大".into()));
    }
    parse_models_payload(&bytes)
}

fn parse_models_payload(bytes: &[u8]) -> CoreResult<Vec<RawModelItem>> {
    if let Ok(payload) = serde_json::from_slice::<ModelsListPayload>(bytes) {
        if let Some(items) = payload.data.or(payload.models) {
            return Ok(items);
        }
    }
    if let Ok(items) = serde_json::from_slice::<Vec<RawModelItem>>(bytes) {
        return Ok(items);
    }
    Err(CoreError::Llm("服务返回的不是有效的 /models JSON 列表".into()))
}

fn rank_and_dedup_models(
    raw_items: Vec<RawModelItem>,
    kind: ProviderModelKind,
) -> Vec<ProviderModelItem> {
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for item in raw_items {
        let id = item.id.trim().to_owned();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let owned_by = item
            .owned_by
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let recommended = is_recommended_model(&id, kind);
        models.push(ProviderModelItem {
            id,
            owned_by,
            recommended,
        });
    }
    models.sort_by(|a, b| {
        b.recommended
            .cmp(&a.recommended)
            .then_with(|| a.id.to_ascii_lowercase().cmp(&b.id.to_ascii_lowercase()))
    });
    models
}

fn is_recommended_model(id: &str, kind: ProviderModelKind) -> bool {
    let lower = id.to_ascii_lowercase();
    let is_tts = lower.contains("tts")
        || lower.contains("speech")
        || lower.contains("cosyvoice")
        || lower.contains("kokoro")
        || lower.contains("fish-speech")
        || lower.contains("audio-preview");
    let is_asr = lower.contains("whisper")
        || lower.contains("transcribe")
        || lower.contains("sensevoice")
        || lower.contains("paraformer")
        || lower.contains("-asr")
        || lower.contains("_asr")
        || lower.contains("asr-")
        || lower.contains("stt");
    let is_non_chat = is_tts
        || is_asr
        || lower.contains("embedding")
        || lower.contains("embed-")
        || lower.contains("rerank")
        || lower.contains("moderation")
        || lower.contains("dall-e")
        || lower.contains("imagen")
        || lower.contains("flux")
        || lower.contains("bge-");
    let is_vision = !is_non_chat
        && (lower.contains("vision")
            || lower.contains("-vl")
            || lower.contains("_vl")
            || lower.contains("vl-")
            || lower.contains("qvq")
            || lower.contains("pixtral")
            || lower.contains("llava")
            || lower.contains("internvl")
            || lower.contains("minicpm-v")
            || lower.contains("glm-4v")
            || lower.contains("glm-4.5v")
            || lower.contains("glm-4.6v")
            || lower.contains("gpt-4o")
            || lower.contains("gpt-4.1")
            || lower.contains("gpt-5")
            || lower.contains("gemini")
            || lower.contains("claude-3")
            || lower.contains("claude-4")
            || lower.contains("claude-sonnet")
            || lower.contains("claude-opus")
            || lower.contains("claude-haiku")
            || lower.contains("omni"));

    match kind {
        ProviderModelKind::Chat => !is_non_chat,
        ProviderModelKind::Vision => is_vision,
        ProviderModelKind::Tts => is_tts,
        ProviderModelKind::Asr => is_asr,
    }
}

fn build_http_client(endpoint: &Url, attempts: Attempts<'_>) -> CoreResult<Client> {
    let mut builder = Client::builder().redirect(reqwest::redirect::Policy::none());
    if !matches!(attempts, Attempts::Foreground) {
        builder = builder.retry(reqwest::retry::never());
    }
    // A loopback service is local by definition; never send its API key to an OS proxy.
    if is_loopback(endpoint) {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|_| CoreError::Llm("无法创建 HTTP 客户端".into()))
}

fn is_loopback(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

/// Validates and normalizes an OpenAI-compatible base URL, stripping accidental endpoint suffixes
/// such as `/chat/completions`, `/audio/speech`, or `/models`.
pub(crate) fn canonical_base_url(raw: &str) -> CoreResult<Url> {
    let invalid = || {
        CoreError::Config(
            "LLM baseUrl 必须是有效的 HTTP(S) 地址，且不能含用户名、密码或片段".into(),
        )
    };
    let mut url = Url::parse(raw.trim()).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }

    let mut path = url.path().trim_end_matches('/').to_owned();
    for suffix in ["/chat/completions", "/audio/speech", "/models"] {
        if path.len() >= suffix.len()
            && path[path.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        {
            path.truncate(path.len() - suffix.len());
            path = path.trim_end_matches('/').to_owned();
            break;
        }
    }
    url.set_path(&path);
    Ok(url)
}

impl LlmConfig {
    pub(crate) fn receiver_origin(&self) -> Option<String> {
        canonical_base_url(&self.base_url).ok().map(|url| url.origin().ascii_serialization())
    }

    /// Resolve an optional provider override against the main credential's HTTP origin.
    pub fn provider_connection<'a>(&'a self, address: Option<&'a str>, key: Option<&'a str>) -> (&'a str, &'a str) {
        let address = address.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(self.base_url.trim());
        let key = key.map(str::trim).filter(|s| !s.is_empty()).unwrap_or_else(|| {
            match (canonical_base_url(address), canonical_base_url(&self.base_url)) {
                (Ok(target), Ok(main)) if target.origin() == main.origin() => self.api_key.trim(),
                _ => "",
            }
        });
        (address, key)
    }
}

fn format_base_url(url: &Url) -> String {
    let raw = url.as_str();
    if url.query().is_none() {
        raw.trim_end_matches('/').to_owned()
    } else {
        raw.to_owned()
    }
}

fn has_version_segment(path: &str) -> bool {
    path.split('/').any(|seg| {
        let mut chars = seg.chars();
        matches!(chars.next(), Some('v' | 'V'))
            && chars.next().is_some_and(|ch| ch.is_ascii_digit())
    })
}

fn with_v1_suffix(base: &Url) -> Option<Url> {
    let path = base.path().trim_end_matches('/');
    if has_version_segment(path) {
        return None;
    }
    let mut next = base.clone();
    next.set_path(&format!("{path}/v1"));
    Some(next)
}

fn candidate_base_urls(base: &Url) -> Vec<Url> {
    let path = base.path().trim_end_matches('/');
    if path.is_empty() {
        // Bare domain (e.g. https://api.deepseek.com or http://127.0.0.1:11434):
        // try `/v1` first, then fall back to root if the gateway serves without `/v1`.
        let mut candidates = Vec::with_capacity(3);
        if base.host_str().is_some_and(|host| host.ends_with(".aliyuncs.com")) {
            let mut compatible = base.clone();
            compatible.set_path("/compatible-mode/v1");
            candidates.push(compatible);
        }
        if let Some(with_v1) = with_v1_suffix(base) {
            candidates.push(with_v1);
        }
        candidates.push(base.clone());
        candidates
    } else if let Some(with_v1) = with_v1_suffix(base) {
        // Non-versioned subpath (e.g. https://proxy.example/openai):
        // try as given first, then `/v1`.
        vec![base.clone(), with_v1]
    } else {
        // Already versioned (e.g. `/v1`, `/v3`, `/v4`, `/v1beta/openai`).
        vec![base.clone()]
    }
}

#[cfg(test)]
#[test]
fn candidate_urls_complete_bailian_bare_hosts_and_keep_explicit_versions() {
    for (address, path) in [
        ("https://dashscope.aliyuncs.com", "/compatible-mode/v1"),
        ("https://token-plan.cn-beijing.aliyuncs.com", "/compatible-mode/v1"),
        ("https://example.com", "/v1"),
        ("https://dashscope.aliyuncs.com/api/v1", "/api/v1"),
    ] {
        let base = canonical_base_url(address).unwrap();
        let candidate = &candidate_base_urls(&base)[0];
        assert_eq!(candidate.origin(), base.origin());
        assert_eq!(candidate.path(), path);
    }
}

fn endpoint_for(base: &Url, suffix: &str) -> Url {
    let mut endpoint = base.clone();
    let path = endpoint.path().trim_end_matches('/');
    endpoint.set_path(&format!("{path}{suffix}"));
    endpoint
}

fn is_path_mismatch(err: &CoreError) -> bool {
    let msg = err.to_string();
    msg.contains("HTTP 404")
        || msg.contains("HTTP 405")
        || msg.contains("不是有效的")
}

fn extract_content_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => (!text.trim().is_empty()).then(|| text.clone()),
        Value::Array(parts) => {
            let mut combined = String::new();
            for part in parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    combined.push_str(text);
                } else if let Some(text) = part.as_str() {
                    combined.push_str(text);
                }
            }
            (!combined.trim().is_empty()).then_some(combined)
        }
        _ => None,
    }
}

fn extract_reasoning_text(message: &ResponseMessage) -> Option<&str> {
    message
        .reasoning_content
        .as_deref()
        .filter(|text| !text.trim().is_empty())
}

fn probe_ok(response: &CompletionResponse) -> CoreResult<()> {
    let first = response
        .choices
        .first()
        .ok_or_else(|| CoreError::Llm("LLM 响应缺少 choices[0]".into()))?;
    if extract_content_text(first.message.content.as_ref()).is_some()
        || extract_reasoning_text(&first.message).is_some()
    {
        return Ok(());
    }
    Err(CoreError::Llm(
        "LLM 响应缺少 choices[0].message.content".into(),
    ))
}

fn content(response: CompletionResponse) -> CoreResult<String> {
    let first = response
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| CoreError::Llm("LLM 响应缺少 choices[0].message.content".into()))?;
    if let Some(text) = extract_content_text(first.message.content.as_ref()) {
        return Ok(text);
    }
    if extract_reasoning_text(&first.message).is_some() {
        return Err(CoreError::Llm(
            "模型思考过程消耗了全部输出额度，未返回最终回复。建议在设置中调低「思考强度」或换用非思考模型。".into(),
        ));
    }
    Err(CoreError::Llm(
        "LLM 响应缺少 choices[0].message.content".into(),
    ))
}

fn timeout_error() -> CoreError {
    CoreError::Llm("LLM 请求超时".into())
}

fn http_error(status: StatusCode, reasoning_effort: ReasoningEffort) -> CoreError {
    let hint = match status {
        StatusCode::BAD_REQUEST if reasoning_effort != ReasoningEffort::Auto => {
            "，该模型或接口可能不支持自定义思考强度，请将「思考强度」切回「自动」后重试"
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "，请检查 API Key 和模型权限",
        StatusCode::NOT_FOUND => "，请检查 baseUrl 和模型名称",
        StatusCode::TOO_MANY_REQUESTS => "，服务限流，请稍后再试",
        status if status.is_server_error() => "，服务端暂不可用",
        _ => "",
    };
    CoreError::Llm(format!("HTTP {}{hint}", status.as_u16()))
}

#[cfg(test)]
mod strict_role_tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn normalize_strict_messages_folds_leading_and_mid_system_turns() {
        let single = [
            Message { role: "system", content: "base" },
            Message { role: "user", content: "hi" },
        ];
        assert!(normalize_strict_messages(&single).is_none());

        let layered = [
            Message { role: "system", content: "base" },
            Message { role: "system", content: "summary" },
            Message { role: "user", content: "u1" },
            Message { role: "assistant", content: "a1" },
            Message { role: "system", content: "depth1" },
            Message { role: "user", content: "u2" },
        ];
        let strict = normalize_strict_messages(&layered).expect("needs normalization");
        assert_eq!(strict.len(), 4);
        assert_eq!(strict[0].role, "system");
        assert_eq!(strict[0].content, "base\n\nsummary");
        assert_eq!(strict[1].role, "user");
        assert_eq!(strict[1].content, "u1");
        assert_eq!(strict[2].role, "assistant");
        assert_eq!(strict[2].content, "a1");
        assert_eq!(strict[3].role, "user");
        assert!(strict[3].content.contains("depth1"));
        assert!(strict[3].content.ends_with("\n\nu2"));
    }

    #[test]
    fn client_retries_with_strict_roles_when_gateway_rejects_mid_system_400() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut requests = Vec::new();
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let mut content_len = 0usize;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_len];
                std::io::Read::read_exact(&mut reader, &mut body).unwrap();
                let json: Value = serde_json::from_slice(&body).unwrap();
                let has_mid_system = json["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .enumerate()
                    .any(|(i, m)| i > 0 && m["role"] == "system");
                requests.push(json);
                if has_mid_system {
                    let resp = r#"{"error":"system message only allowed at index 0"}"#;
                    write!(
                        stream,
                        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp.len(),
                        resp
                    )
                    .unwrap();
                } else {
                    let resp = r#"{"choices":[{"message":{"content":"ok"}}]}"#;
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp.len(),
                        resp
                    )
                    .unwrap();
                    break;
                }
            }
            requests
        });

        let cfg = LlmConfig {
            base_url: format!("http://{addr}/v1"),
            api_key: "test-key".into(),
            model: "strict-model".into(),
            ..LlmConfig::default()
        };
        let client = LlmClient::new(&cfg).unwrap();
        let messages = [
            Message { role: "system", content: "persona" },
            Message { role: "user", content: "turn1" },
            Message { role: "assistant", content: "reply1" },
            Message { role: "system", content: "world-info" },
            Message { role: "user", content: "turn2" },
        ];
        let reply = client.complete_streaming(&messages, |_| {}).unwrap();
        assert_eq!(reply, "ok");
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3); // stream 400 -> non-stream 400 -> strict-role 200
        let last_msgs = requests.last().unwrap()["messages"].as_array().unwrap();
        assert_eq!(last_msgs.len(), 4);
        assert_eq!(last_msgs[0]["role"], "system");
        assert!(last_msgs[3]["content"].as_str().unwrap().contains("world-info"));
    }
}

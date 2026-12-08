//! DashScope Qwen voice enrollment using a local reference recording.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use nihonco_core::dto::{ClonedVoiceDto, VoiceCloneSampleDto};
use nihonco_core::{CoreError, CoreResult};
use reqwest::blocking::Client;
use reqwest::{redirect::Policy, StatusCode};
use serde_json::{json, Value};
use url::Url;

use crate::tts_cloud::extract_safe_error_detail;

const CUSTOMIZATION_PATH: &str = "/api/v1/services/audio/tts/customization";
const DEFAULT_TARGET_MODEL: &str = "qwen-audio-3.1-tts-plus";
const MAX_AUDIO_BYTES: u32 = 7 * 1024 * 1024;
const MAX_RESPONSE_BYTES: u64 = 256 * 1024;
pub(crate) const TOKEN_PLAN_HINT: &str = "Token Plan 官方仅明示支持 qwen-audio-3.0-tts-plus 合成，未承诺支持自定义应用或 voice-enrollment。请试用同一业务空间的百炼通用地址和通用 API Key。";

pub struct VoiceCloneClient {
    client: Client,
    endpoint: Url,
    api_key: String,
}

#[derive(Clone, Copy)]
enum Enrollment {
    QwenAudio,
    Qwen3,
}

impl Enrollment {
    fn for_target(target_model: &str) -> Self {
        let model = target_model.trim().to_ascii_lowercase();
        if model.starts_with("qwen-audio-") || model.starts_with("cosyvoice") {
            Self::QwenAudio
        } else {
            Self::Qwen3
        }
    }

    fn resolve_target(target_model: Option<&str>) -> &str {
        target_model
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .unwrap_or(DEFAULT_TARGET_MODEL)
    }

    fn model(self) -> &'static str {
        match self {
            Self::QwenAudio => "voice-enrollment",
            Self::Qwen3 => "qwen-voice-enrollment",
        }
    }
}

impl VoiceCloneClient {
    pub fn new(base_url: &str, api_key: &str) -> CoreResult<Self> {
        Self::with_endpoint(customization_endpoint(base_url, api_key)?, api_key)
    }

    fn with_endpoint(endpoint: Url, api_key: &str) -> CoreResult<Self> {
        let api_key = api_key.trim();
        if api_key.is_empty() {
            return Err(CoreError::Config("请先填写百炼 API Key".into()));
        }

        let mut builder = Client::builder()
            .timeout(Duration::from_secs(60))
            .redirect(Policy::none());
        if endpoint.host_str() == Some("127.0.0.1") {
            builder = builder.no_proxy();
        }
        Ok(Self {
            client: builder
                .build()
                .map_err(|_| CoreError::Tts("无法初始化百炼声音复刻客户端".into()))?,
            endpoint,
            api_key: api_key.into(),
        })
    }

    pub fn create(
        &self,
        path: &Path,
        preferred_name: &str,
        target_model: Option<&str>,
    ) -> CoreResult<ClonedVoiceDto> {
        self.create_with_reference_language(path, preferred_name, target_model, false)
    }

    pub fn create_with_reference_language(
        &self,
        path: &Path,
        preferred_name: &str,
        target_model: Option<&str>,
        reference_japanese: bool,
    ) -> CoreResult<ClonedVoiceDto> {
        let target_model = Enrollment::resolve_target(target_model);
        let enrollment = Enrollment::for_target(target_model);
        let (max_len, allow_underscore, name_error) = match enrollment {
            Enrollment::QwenAudio => (10, false, "音色前缀须为 1–10 个英文字母或数字"),
            Enrollment::Qwen3 => (16, true, "音色前缀须为 1–16 个英文字母、数字或下划线"),
        };
        if !(1..=max_len).contains(&preferred_name.len())
            || !preferred_name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || (allow_underscore && byte == b'_'))
        {
            return Err(CoreError::InvalidInput(name_error.into()));
        }

        let (file, mime, _) = open_sample(path)?;
        let mut bytes = Vec::new();
        file.take(u64::from(MAX_AUDIO_BYTES) + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| CoreError::InvalidInput("无法读取参考音频".into()))?;
        validate_sample_size(bytes.len() as u64)?;
        validate_sample_magic(mime, &bytes)?;

        let audio = audio_data_uri(mime, &bytes);
        let mut input = match enrollment {
            Enrollment::QwenAudio => json!({
                "action": "create_voice", "target_model": target_model,
                "prefix": preferred_name, "audio": audio,
            }),
            Enrollment::Qwen3 => json!({
                "action": "create", "target_model": target_model,
                "preferred_name": preferred_name, "audio": { "data": audio },
            }),
        };
        if reference_japanese && matches!(enrollment, Enrollment::QwenAudio) {
            input["language_hints"] = json!(["ja"]);
        }
        let response = self.request(enrollment, input)?;
        let mut voice = parse_voice(&response["output"])
            .ok_or_else(|| CoreError::Tts("百炼未返回复刻音色 ID".into()))?;
        voice
            .target_model
            .get_or_insert_with(|| target_model.into());
        Ok(voice)
    }

    pub fn list(&self, target_model: Option<&str>) -> CoreResult<Vec<ClonedVoiceDto>> {
        let enrollment = Enrollment::for_target(Enrollment::resolve_target(target_model));
        let action = match enrollment {
            Enrollment::QwenAudio => "list_voice",
            Enrollment::Qwen3 => "list",
        };
        let response = self.request(
            enrollment,
            json!({
                "action": action,
                "page_size": 50,
                "page_index": 0
            }),
        )?;
        let output = &response["output"];
        Ok(output["voice_list"]
            .as_array()
            .or_else(|| output["voices"].as_array())
            .into_iter()
            .flatten()
            .filter_map(parse_voice)
            .collect())
    }

    pub fn delete(&self, voice_id: &str, target_model: Option<&str>) -> CoreResult<()> {
        if voice_id.trim().is_empty() {
            return Err(CoreError::InvalidInput("音色 ID 不能为空".into()));
        }
        let enrollment = Enrollment::for_target(target_model.unwrap_or(voice_id));
        let input = match enrollment {
            Enrollment::QwenAudio => json!({ "action": "delete_voice", "voice_id": voice_id }),
            Enrollment::Qwen3 => json!({ "action": "delete", "voice": voice_id }),
        };
        self.request(enrollment, input)?;
        Ok(())
    }

    fn request(&self, enrollment: Enrollment, input: Value) -> CoreResult<Value> {
        let response = self
            .client
            .post(self.endpoint.clone())
            .bearer_auth(&self.api_key)
            .header("Content-Type", "application/json")
            .body(json!({ "model": enrollment.model(), "input": input }).to_string())
            .send()
            .map_err(|error| {
                CoreError::Tts(if error.is_timeout() {
                    "百炼声音复刻请求超时，请稍后重试".into()
                } else {
                    "百炼声音复刻请求失败，请检查网络和服务地址".into()
                })
            })?;
        let status = response.status();
        if status == StatusCode::NO_CONTENT {
            return Ok(Value::Null);
        }

        let token_plan = is_token_plan(&self.endpoint, &self.api_key);
        let mut body = Vec::new();
        let read = response.take(MAX_RESPONSE_BYTES + 1).read_to_end(&mut body);
        if !status.is_success() {
            let detail = extract_safe_error_detail(&body);
            return Err(service_error(status, detail.as_deref(), token_plan));
        }
        read.map_err(|_| CoreError::Tts("无法读取百炼声音复刻响应".into()))?;
        if body.len() as u64 > MAX_RESPONSE_BYTES {
            return Err(CoreError::Tts("百炼声音复刻响应体积过大".into()));
        }
        let response: Value = serde_json::from_slice(&body)
            .map_err(|_| CoreError::Tts("百炼声音复刻响应格式无效".into()))?;
        if string_field(&response, "code").is_some_and(|code| !code.eq_ignore_ascii_case("success"))
        {
            let detail = extract_safe_error_detail(&body);
            return Err(service_error(status, detail.as_deref(), token_plan));
        }
        Ok(response)
    }
}

/// Derives a valid DashScope ASCII enrollment prefix (`<= 10` alphanumeric for Qwen-Audio/CosyVoice,
/// `<= 16` alphanumeric/underscore for Qwen3) from an arbitrary user display name (Chinese, kana,
/// kanji, or ASCII). Uses an optional tokenizer `kana_hint` to romanize Japanese names like `日和`
/// -> `hiyori`, falling back to a deterministic short hash prefix (`vxxxxxxx`) for non-Latin names.
pub fn derive_voice_prefix(
    display_name: &str,
    kana_hint: Option<&str>,
    target_model: Option<&str>,
) -> CoreResult<String> {
    let trimmed = display_name.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidInput("请填写音色名称".into()));
    }
    let enrollment = Enrollment::for_target(Enrollment::resolve_target(target_model));
    let (max_len, allow_underscore) = match enrollment {
        Enrollment::QwenAudio => (10usize, false),
        Enrollment::Qwen3 => (16usize, true),
    };
    let is_ok_byte =
        |b: u8| b.is_ascii_alphanumeric() || (allow_underscore && b == b'_');
    if trimmed.bytes().all(is_ok_byte) {
        return Ok(trimmed.chars().take(max_len).collect());
    }
    let source = kana_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed);
    let romanized = kana_and_ascii_to_prefix(source, allow_underscore);
    let prefix: String = romanized.chars().take(max_len).collect();
    if !prefix.is_empty() {
        return Ok(prefix);
    }
    // Pure Chinese / symbol display name: deterministic 8-char ASCII prefix (`v` + 7 hex chars).
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in trimmed.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    Ok(format!("v{:07x}", hash & 0x0fff_ffff))
}

fn kana_and_ascii_to_prefix(input: &str, allow_underscore: bool) -> String {
    let hira: Vec<char> = input
        .chars()
        .map(|c| {
            if ('ァ'..='ヶ').contains(&c) {
                char::from_u32(c as u32 - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect();
    let mut out = String::new();
    let mut i = 0usize;
    let mut geminate = false;
    while i < hira.len() {
        let c = hira[i];
        if c.is_ascii_alphanumeric() {
            geminate = false;
            out.push(c.to_ascii_lowercase());
            i += 1;
            continue;
        }
        if allow_underscore && c == '_' {
            geminate = false;
            out.push('_');
            i += 1;
            continue;
        }
        if c == 'っ' {
            geminate = true;
            i += 1;
            continue;
        }
        if c == 'ー' {
            if let Some(last) = out.chars().last().filter(|ch| "aeiou".contains(*ch)) {
                out.push(last);
            }
            i += 1;
            continue;
        }
        let pair = (i + 1 < hira.len()).then(|| digraph_romaji(c, hira[i + 1])).flatten();
        if let Some(rom) = pair {
            if geminate {
                if let Some(first) = rom.chars().next() {
                    out.push(first);
                }
                geminate = false;
            }
            out.push_str(rom);
            i += 2;
            continue;
        }
        if let Some(rom) = kana_romaji(c) {
            if geminate {
                if let Some(first) = rom.chars().next() {
                    out.push(first);
                }
                geminate = false;
            }
            out.push_str(rom);
        } else {
            geminate = false;
        }
        i += 1;
    }
    out
}

fn digraph_romaji(a: char, b: char) -> Option<&'static str> {
    Some(match (a, b) {
        ('き', 'ゃ') => "kya", ('き', 'ゅ') => "kyu", ('き', 'ょ') => "kyo",
        ('ぎ', 'ゃ') => "gya", ('ぎ', 'ゅ') => "gyu", ('ぎ', 'ょ') => "gyo",
        ('し', 'ゃ') => "sha", ('し', 'ゅ') => "shu", ('し', 'ょ') => "sho",
        ('じ', 'ゃ') => "ja",  ('じ', 'ゅ') => "ju",  ('じ', 'ょ') => "jo",
        ('ち', 'ゃ') => "cha", ('ち', 'ゅ') => "chu", ('ち', 'ょ') => "cho",
        ('に', 'ゃ') => "nya", ('に', 'ゅ') => "nyu", ('に', 'ょ') => "nyo",
        ('ひ', 'ゃ') => "hya", ('ひ', 'ゅ') => "hyu", ('ひ', 'ょ') => "hyo",
        ('び', 'ゃ') => "bya", ('び', 'ゅ') => "byu", ('び', 'ょ') => "byo",
        ('ぴ', 'ゃ') => "pya", ('ぴ', 'ゅ') => "pyu", ('ぴ', 'ょ') => "pyo",
        ('み', 'ゃ') => "mya", ('み', 'ゅ') => "myu", ('み', 'ょ') => "myo",
        ('り', 'ゃ') => "rya", ('り', 'ゅ') => "ryu", ('り', 'ょ') => "ryo",
        ('ふ', 'ぁ') => "fa",  ('ふ', 'ぃ') => "fi",  ('ふ', 'ぇ') => "fe", ('ふ', 'ぉ') => "fo",
        _ => return None,
    })
}

fn kana_romaji(c: char) -> Option<&'static str> {
    Some(match c {
        'あ' | 'ぁ' => "a", 'い' | 'ぃ' => "i", 'う' | 'ぅ' => "u", 'え' | 'ぇ' => "e", 'お' | 'ぉ' => "o",
        'か' => "ka", 'き' => "ki", 'く' => "ku", 'け' => "ke", 'こ' => "ko",
        'が' => "ga", 'ぎ' => "gi", 'ぐ' => "gu", 'げ' => "ge", 'ご' => "go",
        'さ' => "sa", 'し' => "shi", 'す' => "su", 'せ' => "se", 'そ' => "so",
        'ざ' => "za", 'じ' => "ji", 'ず' => "zu", 'ぜ' => "ze", 'ぞ' => "zo",
        'た' => "ta", 'ち' => "chi", 'つ' => "tsu", 'て' => "te", 'と' => "to",
        'だ' => "da", 'ぢ' => "ji", 'づ' => "zu", 'で' => "de", 'ど' => "do",
        'な' => "na", 'に' => "ni", 'ぬ' => "nu", 'ね' => "ne", 'の' => "no",
        'は' => "ha", 'ひ' => "hi", 'ふ' => "fu", 'へ' => "he", 'ほ' => "ho",
        'ば' => "ba", 'び' => "bi", 'ぶ' => "bu", 'べ' => "be", 'ぼ' => "bo",
        'ぱ' => "pa", 'ぴ' => "pi", 'ぷ' => "pu", 'ぺ' => "pe", 'ぽ' => "po",
        'ま' => "ma", 'み' => "mi", 'む' => "mu", 'め' => "me", 'も' => "mo",
        'や' | 'ゃ' => "ya", 'ゆ' | 'ゅ' => "yu", 'よ' | 'ょ' => "yo",
        'ら' => "ra", 'り' => "ri", 'る' => "ru", 'れ' => "re", 'ろ' => "ro",
        'わ' | 'ゎ' => "wa", 'を' => "wo", 'ん' => "n",
        'ゔ' => "vu",
        _ => return None,
    })
}

pub fn inspect_sample(path: &Path) -> CoreResult<VoiceCloneSampleDto> {
    let (file, mime, size_bytes) = open_sample(path)?;
    let mut header = Vec::new();
    file.take(12)
        .read_to_end(&mut header)
        .map_err(|_| CoreError::InvalidInput("无法读取参考音频".into()))?;
    validate_sample_magic(mime, &header)?;
    Ok(VoiceCloneSampleDto {
        path: path.to_string_lossy().into_owned(),
        file_name: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        size_bytes,
        duration_secs: None,
        preview_data_uri: None,
    })
}

pub(crate) fn is_token_plan(url: &Url, api_key: &str) -> bool {
    api_key.trim().starts_with("sk-sp-")
        || url.host_str().is_some_and(|host| host.starts_with("token-plan."))
}

pub(crate) fn clone_origin(base_url: &str, api_key: &str) -> CoreResult<Url> {
    let url = Url::parse(base_url.trim())
        .ok()
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some_and(|host| host.ends_with(".aliyuncs.com"))
        })
        .ok_or_else(|| CoreError::Config("请填写有效的百炼地址。".into()))?;
    if api_key.trim().is_empty() {
        return Err(CoreError::Config("请先填写百炼 API Key".into()));
    }
    Ok(Url::parse(&url.origin().ascii_serialization()).expect("HTTP origin is a URL"))
}

fn customization_endpoint(base_url: &str, api_key: &str) -> CoreResult<Url> {
    let mut endpoint = clone_origin(base_url, api_key)?;
    endpoint.set_path(CUSTOMIZATION_PATH);
    Ok(endpoint)
}

pub(crate) fn is_cloned_voice(model: &str, voice: &str) -> bool {
    let model = model.trim().to_ascii_lowercase();
    let voice = voice.trim().to_ascii_lowercase();
    // Bailian voice IDs encode the target model, prefix and unique ID.
    model.starts_with("qwen3-tts-vc-")
        || voice.starts_with("qwen-tts-vc-")
        || voice.starts_with("qwen3-tts-vc-")
        || (!model.is_empty()
            && voice
                .strip_prefix(&model)
                .and_then(|suffix| suffix.strip_prefix('-'))
                .and_then(|suffix| suffix.split_once('-'))
                .is_some_and(|(prefix, id)| !prefix.is_empty() && !id.is_empty()))
}

fn open_sample(path: &Path) -> CoreResult<(File, &'static str, u32)> {
    let mime = match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("wav") => "audio/wav",
        Some(ext) if ext.eq_ignore_ascii_case("mp3") => "audio/mpeg",
        Some(ext) if ext.eq_ignore_ascii_case("m4a") => "audio/mp4",
        _ => {
            return Err(CoreError::InvalidInput(
                "请选择 WAV、MP3 或 M4A 参考音频".into(),
            ))
        }
    };
    let file = File::open(path).map_err(|_| CoreError::InvalidInput("无法打开参考音频".into()))?;
    let metadata = file
        .metadata()
        .map_err(|_| CoreError::InvalidInput("无法读取参考音频大小".into()))?;
    if !metadata.is_file() {
        return Err(CoreError::InvalidInput("请选择本地音频文件".into()));
    }
    Ok((file, mime, validate_sample_size(metadata.len())?))
}

fn validate_sample_size(size: u64) -> CoreResult<u32> {
    if size > u64::from(MAX_AUDIO_BYTES) {
        return Err(CoreError::InvalidInput("参考音频不得超过 7 MiB".into()));
    }
    if size == 0 {
        return Err(CoreError::InvalidInput("参考音频为空".into()));
    }
    Ok(size as u32)
}

fn validate_sample_magic(mime: &str, bytes: &[u8]) -> CoreResult<()> {
    let matches = match mime {
        "audio/wav" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE"),
        "audio/mpeg" => {
            bytes.starts_with(b"ID3")
                || matches!(bytes, [0xff, header, bitrate, ..] if
                    header & 0xe0 == 0xe0 && header & 0x18 != 0x08
                    && header & 0x06 == 0x02 && bitrate & 0xf0 != 0xf0
                    && bitrate & 0x0c != 0x0c)
        }
        "audio/mp4" => bytes.len() >= 12 && bytes.get(4..8) == Some(b"ftyp"),
        _ => false,
    };
    if !matches {
        return Err(CoreError::InvalidInput(
            "音频文件内容与扩展名不符，请选择有效的 WAV、MP3 或 M4A".into(),
        ));
    }
    Ok(())
}

pub(crate) fn audio_data_uri(mime: &str, bytes: &[u8]) -> String {
    let mut uri = String::with_capacity(32 + bytes.len().div_ceil(3) * 4);
    uri.push_str("data:");
    uri.push_str(mime);
    uri.push_str(";base64,");
    STANDARD.encode_string(bytes, &mut uri);
    uri
}

fn string_field(value: &Value, field: &str) -> Option<String> {
    value[field]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn parse_voice(value: &Value) -> Option<ClonedVoiceDto> {
    Some(ClonedVoiceDto {
        voice_id: string_field(value, "voice").or_else(|| string_field(value, "voice_id"))?,
        target_model: string_field(value, "target_model"),
        created_at: string_field(value, "gmt_create").or_else(|| string_field(value, "created_at")),
        preferred_name: string_field(value, "preferred_name"),
        status: string_field(value, "status"),
    })
}

fn service_error(status: StatusCode, detail: Option<&str>, token_plan: bool) -> CoreError {
    // Use provider details only for classification. Error bodies can echo credentials or audio.
    let detail = detail.unwrap_or_default().to_ascii_lowercase();
    let hint = if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
        || ["apikey", "api key", "accessdenied", "unauthorized"]
            .iter()
            .any(|marker| detail.contains(marker))
    {
        "请检查百炼 API Key 是否有效，并确认业务空间和模型权限"
    } else if ["quota", "voice limit", "maximum number", "配额"]
        .iter()
        .any(|marker| detail.contains(marker))
    {
        "音色配额不足，请检查百炼账号的自定义音色额度"
    } else if ["too short", "tooshort", "duration", "时长", "过短"]
        .iter()
        .any(|marker| detail.contains(marker))
    {
        "参考音频时长不符合要求，请选择 5–20 秒的清晰录音"
    } else {
        match status {
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                "请检查目标模型、音色名称和参考音频，录音建议为 5–20 秒"
            }
            StatusCode::NOT_FOUND => "找不到模型、接口或音色，请检查业务空间和目标模型",
            StatusCode::PAYLOAD_TOO_LARGE => "参考音频超过百炼上传大小限制",
            StatusCode::TOO_MANY_REQUESTS => "请求过于频繁或音色配额不足，请稍后重试或检查额度",
            _ if status.is_server_error() => "百炼服务暂时不可用，请稍后重试",
            _ => "请检查百炼业务空间、目标模型和音色状态",
        }
    };
    let mut message = format!("百炼声音复刻失败（HTTP {}），{hint}", status.as_u16());
    if token_plan {
        message.push_str("。 ");
        message.push_str(TOKEN_PLAN_HINT);
    }
    CoreError::Tts(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread::{self, JoinHandle};

    const API_KEY: &str = "private-test-token";
    const WAV_HEADER: &[u8] = b"RIFF\x24\0\0\0WAVE";
    static SAMPLE_SEQUENCE: AtomicUsize = AtomicUsize::new(0);

    struct Sample(PathBuf);

    impl Sample {
        fn new(extension: &str, bytes: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!(
                "nihonco-voice-clone-{}-{}.{}",
                std::process::id(),
                SAMPLE_SEQUENCE.fetch_add(1, Ordering::Relaxed),
                extension
            ));
            std::fs::write(&path, bytes).expect("write sample fixture");
            Self(path)
        }
    }

    impl Drop for Sample {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn mock_server(status: &str, response: Value) -> (VoiceCloneClient, JoinHandle<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock listener");
        let endpoint = Url::parse(&format!(
            "http://{}{CUSTOMIZATION_PATH}",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let request = receive_clone_request(listener, status, response, API_KEY);
        (
            VoiceCloneClient::with_endpoint(endpoint, API_KEY).unwrap(),
            request,
        )
    }

    fn receive_clone_request(
        listener: TcpListener,
        status: &str,
        response: Value,
        expected_key: &'static str,
    ) -> JoinHandle<Value> {
        let status = status.to_owned();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept mock client");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(
                line.trim_end(),
                format!("POST {CUSTOMIZATION_PATH} HTTP/1.1")
            );
            let mut content_length = None;
            let mut authorized = false;
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                let (name, value) = line.trim_end().split_once(':').unwrap();
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = Some(value.trim().parse::<usize>().unwrap());
                } else if name.eq_ignore_ascii_case("authorization") {
                    authorized = value.trim() == format!("Bearer {expected_key}");
                }
            }
            assert!(authorized);
            let mut body = vec![0; content_length.expect("mock request body size")];
            reader.read_exact(&mut body).unwrap();
            let result = serde_json::from_slice(&body).unwrap();
            let body = if status.starts_with("204") {
                String::new()
            } else {
                response.to_string()
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            result
        })
    }

    #[test]
    fn audio_uri_uses_standard_alphabet_and_padding() {
        for (bytes, encoded) in [
            (b"".as_slice(), ""), (b"f", "Zg=="), (b"fo", "Zm8="),
            (b"foo", "Zm9v"), (&[0xfb, 0xff, 0xff], "+///"),
        ] {
            assert_eq!(audio_data_uri("audio/wav", bytes), format!("data:audio/wav;base64,{encoded}"));
        }
    }

    #[test]
    fn clone_origin_upload_counts() {
        use nihonco_core::dto::LlmConfig;
        let a = TcpListener::bind("127.0.0.1:0").unwrap();
        let b = TcpListener::bind("127.0.0.1:0").unwrap();
        let main = LlmConfig {
            base_url: format!(
                "http://dashscope.aliyuncs.com:{}/v1",
                a.local_addr().unwrap().port()
            ),
            api_key: API_KEY.into(),
            ..Default::default()
        };
        let sample = Sample::new("wav", WAV_HEADER);
        let mut counts = [0; 3];
        for (i, host, socket, dedicated, expected) in [
            (0, "dashscope.aliyuncs.com", &a, None, API_KEY),
            (
                1,
                "dashscope-intl.aliyuncs.com",
                &b,
                Some("synthetic-dedicated"),
                "synthetic-dedicated",
            ),
            (2, "dashscope-intl.aliyuncs.com", &b, None, ""),
        ] {
            let addr = socket.local_addr().unwrap();
            let target = format!("http://{host}:{}/compatible-mode/v1", addr.port());
            let (base, key) = main.provider_connection(Some(&target), dedicated);
            let client = VoiceCloneClient::new(base, key);
            if i == 2 {
                assert!(client.is_err());
            } else {
                let mut client = client.unwrap();
                // Keep the production allowlist, URL and authentication path. Route only DNS to the fixture.
                client.client = Client::builder()
                    .no_proxy()
                    .resolve(host, addr)
                    .redirect(Policy::none())
                    .timeout(Duration::from_secs(5))
                    .build()
                    .unwrap();
                let request = receive_clone_request(
                    socket.try_clone().unwrap(),
                    "200 OK",
                    json!({"output":{"voice":"voice-a"}}),
                    expected,
                );
                client.create(&sample.0, "fixture", None).unwrap();
                assert!(request
                    .join()
                    .unwrap()
                    .to_string()
                    .contains("data:audio/wav;base64,"));
                counts[i] += 1;
            }
        }
        for socket in [a, b] {
            socket.set_nonblocking(true).unwrap();
            assert_eq!(
                socket.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
        assert_eq!(counts, [1, 1, 0]);
        println!("clone POST same=1 cross-dedicated=1 cross-missing=0 cross-main=0");
    }

    #[test]
    fn create_uploads_a_wav_data_uri_with_default_model() {
        let sample = Sample::new("WAV", WAV_HEADER);
        let (client, request) = mock_server("200 OK", json!({"output": {"voice": "voice-a"}}));

        let info = inspect_sample(&sample.0).unwrap();
        assert!(info.file_name.ends_with(".WAV"));
        assert_eq!(info.size_bytes, 12);
        let voice = client.create(&sample.0, "Test123", None).unwrap();

        assert_eq!(voice.voice_id, "voice-a");
        assert_eq!(voice.target_model.as_deref(), Some(DEFAULT_TARGET_MODEL));
        assert_eq!(
            request.join().unwrap(),
            json!({
                "model": "voice-enrollment",
                "input": {
                    "action": "create_voice",
                    "target_model": DEFAULT_TARGET_MODEL,
                    "prefix": "Test123",
                    "audio": "data:audio/wav;base64,UklGRiQAAABXQVZF"
                }
            })
        );
    }

    #[test]
    fn japanese_reference_hint_is_sent_only_for_supported_enrollment() {
        let sample = Sample::new("wav", WAV_HEADER);
        for (model, expected) in [
            (DEFAULT_TARGET_MODEL, Some(json!(["ja"]))),
            ("cosyvoice-v3-flash", Some(json!(["ja"]))),
            ("qwen3-tts-vc-other", None),
        ] {
            let (client, request) = mock_server("200 OK", json!({"output":{"voice":"voice-a"}}));
            client.create_with_reference_language(&sample.0, "fixture", Some(model), true).unwrap();
            assert_eq!(request.join().unwrap()["input"].get("language_hints"), expected.as_ref());
        }
    }

    #[test]
    fn create_accepts_voice_id_and_model_override() {
        let sample = Sample::new("mp3", b"ID3\x04\x00\x00\x00\x00\x00\x00");
        let (client, request) = mock_server("200 OK", json!({"output": {"voice_id": "voice-b"}}));
        let model = "qwen3-tts-vc-other";
        let voice = client.create(&sample.0, "voice", Some(model)).unwrap();
        let sent = request.join().unwrap();

        assert_eq!(voice.voice_id, "voice-b");
        assert_eq!(voice.target_model.as_deref(), Some(model));
        assert_eq!(sent["model"], "qwen-voice-enrollment");
        assert_eq!(sent["input"]["action"], "create");
        assert_eq!(sent["input"]["target_model"], model);
        assert_eq!(
            sent["input"]["audio"]["data"],
            "data:audio/mpeg;base64,SUQzBAAAAAAAAA=="
        );
    }

    #[test]
    fn list_normalizes_aliases_and_incomplete_rows() {
        let (client, request) = mock_server(
            "200 OK",
            json!({
                "output": { "voice_list": [
                    { "voice": "voice-a", "target_model": DEFAULT_TARGET_MODEL, "gmt_create": "2026-01-22", "preferred_name": "test", "status": "OK" },
                    { "voice_id": "voice-b", "created_at": null },
                    { "status": "OK" }
                ] }
            }),
        );
        let voices = client.list(None).unwrap();

        assert_eq!(voices.len(), 2);
        assert_eq!(
            voices[0],
            ClonedVoiceDto {
                voice_id: "voice-a".into(),
                target_model: Some(DEFAULT_TARGET_MODEL.into()),
                created_at: Some("2026-01-22".into()),
                preferred_name: Some("test".into()),
                status: Some("OK".into()),
            }
        );
        assert_eq!(voices[1].voice_id, "voice-b");
        assert_eq!(voices[1].target_model, None);
        assert_eq!(voices[1].created_at, None);
        assert_eq!(
            request.join().unwrap(),
            json!({
                "model": "voice-enrollment",
                "input": { "action": "list_voice", "page_size": 50, "page_index": 0 }
            })
        );
    }

    #[test]
    fn delete_sends_voice_and_handles_no_content() {
        let (client, request) = mock_server("204 No Content", Value::Null);
        client.delete("voice-a", None).unwrap();

        assert_eq!(
            request.join().unwrap(),
            json!({
                "model": "qwen-voice-enrollment",
                "input": { "action": "delete", "voice": "voice-a" }
            })
        );
    }

    #[test]
    fn deletes_qwen_audio_voice_using_its_target_model() {
        let (client, request) = mock_server("200 OK", json!({"output": {}}));
        client
            .delete("voice-a", Some(DEFAULT_TARGET_MODEL))
            .unwrap();
        assert_eq!(
            request.join().unwrap(),
            json!({
                "model": "voice-enrollment",
                "input": { "action": "delete_voice", "voice_id": "voice-a" }
            })
        );
    }

    #[test]
    fn rejects_invalid_prefix_size_and_audio_magic_before_sending() {
        let client =
            VoiceCloneClient::with_endpoint(Url::parse("http://127.0.0.1:1").unwrap(), API_KEY)
                .unwrap();
        let wav = Sample::new("wav", WAV_HEADER);
        for name in ["", "has-hyphen", "声", "abcdefghijklmnopq", " a"] {
            assert!(client
                .create(&wav.0, name, None)
                .unwrap_err()
                .to_string()
                .contains("音色前缀"));
        }

        let oversized = Sample::new("wav", WAV_HEADER);
        File::options()
            .write(true)
            .open(&oversized.0)
            .unwrap()
            .set_len(u64::from(MAX_AUDIO_BYTES) + 1)
            .unwrap();
        assert!(inspect_sample(&oversized.0)
            .unwrap_err()
            .to_string()
            .contains("7 MiB"));
        assert!(client
            .create(&oversized.0, "valid", None)
            .unwrap_err()
            .to_string()
            .contains("7 MiB"));

        let mislabeled = Sample::new("mp3", WAV_HEADER);
        assert!(inspect_sample(&mislabeled.0)
            .unwrap_err()
            .to_string()
            .contains("扩展名不符"));
        let unsupported = Sample::new("ogg", WAV_HEADER);
        assert!(inspect_sample(&unsupported.0)
            .unwrap_err()
            .to_string()
            .contains("请选择 WAV"));

        let m4a = Sample::new("m4a", b"\0\0\0\x18ftypM4A ");
        assert!(inspect_sample(&m4a.0).is_ok());
        assert_eq!(
            audio_data_uri("audio/mp4", &[0xfb, 0xff]),
            "data:audio/mp4;base64,+/8="
        );
        assert_eq!(
            audio_data_uri("audio/mp4", &[0x00]),
            "data:audio/mp4;base64,AA=="
        );
        assert!(
            audio_data_uri("audio/mpeg", &vec![0; MAX_AUDIO_BYTES as usize]).len() < 10_000_000
        );
    }

    #[test]
    fn maps_http_and_provider_errors_without_echoing_secrets() {
        for (status, code, message, expected) in [
            (
                "403 Forbidden",
                "AccessDenied",
                "Bearer sk-test-key",
                "模型权限",
            ),
            ("400 Bad Request", "AudioTooShort", API_KEY, "时长不符合"),
            (
                "429 Too Many Requests",
                "QuotaExceeded",
                "data:audio/wav;base64,c2VjcmV0",
                "音色配额",
            ),
            ("200 OK", "QuotaExceeded", API_KEY, "音色配额"),
        ] {
            let (client, request) =
                mock_server(status, json!({ "code": code, "message": message }));
            let error = client.list(None).unwrap_err().to_string();
            request.join().unwrap();
            assert!(error.contains(expected), "{error}");
            assert!(!error.contains(message), "{error}");
        }
    }

    #[test]
    fn derives_customization_endpoint_from_trusted_dashscope_origin() {
        for (base, origin) in [
            (
                "https://llm-demo123.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
                "https://llm-demo123.cn-beijing.maas.aliyuncs.com",
            ),
            (
                "https://llm-demo123.cn-beijing.maas.aliyuncs.com",
                "https://llm-demo123.cn-beijing.maas.aliyuncs.com",
            ),
            (
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                "https://dashscope.aliyuncs.com",
            ),
            (
                "https://dashscope-intl.aliyuncs.com/api/v1?test=1",
                "https://dashscope-intl.aliyuncs.com",
            ),
            (
                "http://workspace.cn-beijing.maas.aliyuncs.com:8080/compatible-mode/v1#api",
                "http://workspace.cn-beijing.maas.aliyuncs.com:8080",
            ),
            (
                "https://user:pass@workspace.maas.aliyuncs.com/compatible-mode/v1",
                "https://workspace.maas.aliyuncs.com",
            ),
        ] {
            assert_eq!(
                customization_endpoint(base, API_KEY).unwrap().as_str(),
                format!("{origin}{CUSTOMIZATION_PATH}")
            );
        }
    }

    #[test]
    fn token_plan_host_and_key_reach_provider_validation() {
        for (url, key) in [
            ("https://token-plan.cn-beijing.aliyuncs.com", API_KEY),
            ("https://dashscope.aliyuncs.com", " sk-sp-test "),
        ] {
            assert!(clone_origin(url, key).is_ok());
            assert!(VoiceCloneClient::new(url, key).is_ok());
        }
        assert!(clone_origin("https://dashscope.aliyuncs.com", " ").is_err());
        assert!(clone_origin("https://token-plan.example.com", API_KEY).is_err());
        assert_eq!(Enrollment::resolve_target(None), "qwen-audio-3.1-tts-plus");
        for status in [StatusCode::UNAUTHORIZED, StatusCode::NOT_FOUND, StatusCode::BAD_REQUEST] {
            assert!(service_error(status, None, true).to_string().contains(TOKEN_PLAN_HINT));
        }
    }

    #[test]
    fn unrelated_or_invalid_origins_are_rejected() {
        for url in [
            "",
            "https://api.openai.com/v1",
            "https://dashscope.aliyuncs.com.other.com/v1",
        ] {
            assert!(VoiceCloneClient::new(url, API_KEY).is_err());
        }
    }

    #[test]
    fn derives_valid_short_ascii_prefix_from_kana_kanji_and_chinese_display_names() {
        assert_eq!(derive_voice_prefix("Test123", None, None).unwrap(), "Test123");
        assert_eq!(
            derive_voice_prefix("ひより", None, None).unwrap(),
            "hiyori"
        );
        assert_eq!(
            derive_voice_prefix("日和", Some("ひより"), None).unwrap(),
            "hiyori"
        );
        let long = derive_voice_prefix("にほんこちゃん", None, None).unwrap();
        assert_eq!(long, "nihonkocha");
        assert!(long.len() <= 10 && long.bytes().all(|b| b.is_ascii_alphanumeric()));

        let zh = derive_voice_prefix("温柔小樱", None, None).unwrap();
        assert!(zh.starts_with('v') && zh.len() <= 10 && zh.bytes().all(|b| b.is_ascii_alphanumeric()));
        assert_eq!(zh, derive_voice_prefix("温柔小樱", None, None).unwrap());
        assert!(derive_voice_prefix("   ", None, None).is_err());
    }
}

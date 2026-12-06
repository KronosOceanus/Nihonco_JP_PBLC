//! Optional external VOICEVOX / AivisSpeech compatible HTTP TTS client.
//!
//! Allows advanced users who manually run full VOICEVOX Engine (`http://127.0.0.1:50021`)
//! or AivisSpeech Engine (`http://127.0.0.1:10101`) to connect directly via HTTP.

use std::path::Path;
use std::time::Duration;

use nihonco_core::dto::{SpeakerInfo, SpeakerStyle, TtsRequest};
use nihonco_core::traits::TtsEngine;
use nihonco_core::{CoreError, CoreResult};
use reqwest::blocking::{multipart::Form, Client, Response};
use serde::Deserialize;
use url::{Host, Url};

use crate::wav;

/// Configuration for `ExternalHttpTtsEngine`.
#[derive(Debug, Clone)]
pub struct ExternalHttpTtsConfig {
    pub base_url: String,
    pub timeout_secs: u64,
    pub postprocess_wav: bool,
}

impl ExternalHttpTtsConfig {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            timeout_secs: 45,
            postprocess_wav: true,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawSpeaker {
    name: String,
    speaker_uuid: String,
    styles: Vec<RawStyle>,
}

#[derive(Debug, Deserialize)]
struct RawStyle {
    id: u32,
    name: String,
}

/// VOICEVOX / AivisSpeech compatible HTTP TTS client implementing `TtsEngine`.
pub struct ExternalHttpTtsEngine {
    base_url: Url,
    client: Client,
    postprocess_wav: bool,
}

impl ExternalHttpTtsEngine {
    /// Creates a new external HTTP TTS engine after validating `config.base_url`.
    pub fn new(config: ExternalHttpTtsConfig) -> CoreResult<Self> {
        let trimmed = config.base_url.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(CoreError::InvalidInput(
                "external TTS base_url cannot be empty".into(),
            ));
        }
        let parsed = Url::parse(trimmed).map_err(|e| {
            CoreError::InvalidInput(format!("invalid external TTS base_url '{trimmed}': {e}"))
        })?;
        match parsed.scheme() {
            "http" | "https" => {}
            scheme => {
                return Err(CoreError::InvalidInput(format!(
                    "unsupported external TTS URL scheme '{scheme}' (expected http or https)"
                )));
            }
        }
        if parsed.host_str().is_none() {
            return Err(CoreError::InvalidInput(format!(
                "external TTS base_url missing host: '{trimmed}'"
            )));
        }

        let timeout = Duration::from_secs(config.timeout_secs.clamp(2, 180));
        let mut client = Client::builder().timeout(timeout);
        if is_loopback(&parsed) {
            client = client
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none());
        }
        let client = client
            .build()
            .map_err(|e| CoreError::Tts(format!("failed to build HTTP TTS client: {e}")))?;

        Ok(Self {
            base_url: parsed,
            client,
            postprocess_wav: config.postprocess_wav,
        })
    }

    fn endpoint(&self, path: &str) -> CoreResult<Url> {
        let base = self.base_url.as_str().trim_end_matches('/');
        let full = format!("{base}/{path}");
        Url::parse(&full)
            .map_err(|e| CoreError::Tts(format!("failed to construct endpoint '{full}': {e}")))
    }

    fn audio_query(&self, text: &str, speaker_id: u32) -> CoreResult<String> {
        // 1. POST /audio_query?text=...&speaker=...
        let mut query_url = self.endpoint("audio_query")?;
        query_url
            .query_pairs_mut()
            .append_pair("text", text)
            .append_pair("speaker", &speaker_id.to_string());

        let q_resp = self
            .client
            .post(query_url)
            .send()
            .map_err(|error| synthesis_request_error("POST /audio_query", error))?;
        let q_status = q_resp.status();
        let q_body = q_resp
            .text()
            .map_err(|error| synthesis_request_error("读取 /audio_query 响应", error))?;
        if !q_status.is_success() {
            return Err(CoreError::Tts(format!(
                "external TTS /audio_query returned HTTP {q_status}: {q_body}"
            )));
        }

        Ok(q_body)
    }

    pub fn probe_version(&self) -> CoreResult<String> {
        let response = self
            .client
            .get(self.endpoint("version")?)
            .timeout(Duration::from_millis(400))
            .send()
            .map_err(|error| CoreError::Tts(format!("GET /version failed: {error}")))?;
        let body = require_success(response, "/version")?
            .text()
            .map_err(|error| CoreError::Tts(format!("reading /version failed: {error}")))?;
        let version: String = serde_json::from_str(&body)
            .map_err(|error| CoreError::Tts(format!("invalid /version response: {error}")))?;
        if version.trim().is_empty() {
            return Err(CoreError::Tts("empty /version response".into()));
        }
        Ok(version)
    }

    pub fn initialize_speaker(&self, speaker_id: u32) -> CoreResult<()> {
        let mut url = self.endpoint("initialize_speaker")?;
        url.query_pairs_mut()
            .append_pair("speaker", &speaker_id.to_string());
        let response = self
            .client
            .post(url)
            .timeout(Duration::from_secs(45))
            .send()
            .map_err(|error| synthesis_request_error("POST /initialize_speaker", error))?;
        require_success(response, "/initialize_speaker")?;
        Ok(())
    }

    pub fn install_aivmx(&self, path: &Path) -> CoreResult<()> {
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("aivmx"))
            || !path.is_file()
        {
            return Err(CoreError::InvalidInput("请选择存在的 .aivmx 文件".into()));
        }
        let form = Form::new().file("file", path)?;
        let response = self
            .client
            .post(self.endpoint("aivm_models/install")?)
            .timeout(Duration::from_secs(180))
            .multipart(form)
            .send()
            .map_err(|error| {
                CoreError::Tts(format!("POST /aivm_models/install failed: {error}"))
            })?;
        require_success(response, "/aivm_models/install")?;
        Ok(())
    }
}

pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(host)) => host.is_loopback(),
        Some(Host::Ipv6(host)) => host.is_loopback(),
        None => false,
    }
}

fn synthesis_request_error(step: &str, error: reqwest::Error) -> CoreError {
    if error.is_timeout() {
        CoreError::Tts("外部配音引擎响应超时。若勾选了 GPU（DirectML）加速但电脑无独立显卡或驱动不兼容，建议取消勾选 GPU 后重启引擎改用 CPU。".into())
    } else {
        CoreError::Tts(format!("{step} failed: {error}"))
    }
}

fn require_success(response: Response, endpoint: &str) -> CoreResult<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let detail = response.text().unwrap_or_default();
    Err(CoreError::Tts(format!(
        "{endpoint} returned HTTP {status}: {detail}"
    )))
}

impl TtsEngine for ExternalHttpTtsEngine {
    fn engine_id(&self) -> &str {
        "voicevox-http"
    }

    fn list_speakers(&self) -> CoreResult<Vec<SpeakerInfo>> {
        let url = self.endpoint("speakers")?;
        let resp = self
            .client
            .get(url)
            .send()
            .map_err(|e| CoreError::Tts(format!("external TTS GET /speakers failed: {e}")))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            return Err(CoreError::Tts(format!(
                "external TTS /speakers returned HTTP {status}: {body}"
            )));
        }

        let body = resp
            .text()
            .map_err(|e| CoreError::Tts(format!("failed reading /speakers body: {e}")))?;
        let raw: Vec<RawSpeaker> = serde_json::from_str(&body)
            .map_err(|e| CoreError::Tts(format!("failed parsing /speakers JSON response: {e}")))?;

        Ok(raw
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
            .collect())
    }

    fn synthesize(&self, req: &TtsRequest) -> CoreResult<Vec<u8>> {
        let text = req.text.trim();
        if text.is_empty() {
            return Err(CoreError::InvalidInput("TTS text cannot be empty".into()));
        }

        let initial = self.audio_query(text, req.speaker_id)?;
        let q_body = crate::tts_ruby::align_audio_query_with_ruby(req, initial, |text| {
            self.audio_query(text, req.speaker_id)
        });

        // 2. Patch optional prosody parameters into AudioQuery JSON.
        let patched_query = patch_audio_query(&q_body, req)?;

        // 3. POST /synthesis?speaker=...
        let mut synth_url = self.endpoint("synthesis")?;
        synth_url
            .query_pairs_mut()
            .append_pair("speaker", &req.speaker_id.to_string());

        let s_resp = self
            .client
            .post(synth_url)
            .header("Content-Type", "application/json")
            .body(patched_query)
            .send()
            .map_err(|error| synthesis_request_error("POST /synthesis", error))?;
        let s_status = s_resp.status();
        if !s_status.is_success() {
            let body = s_resp
                .text()
                .map_err(|error| synthesis_request_error("读取 /synthesis 响应", error))?;
            return Err(CoreError::Tts(format!(
                "external TTS /synthesis returned HTTP {s_status}: {body}"
            )));
        }

        let raw_wav = s_resp
            .bytes()
            .map_err(|error| synthesis_request_error("读取 /synthesis 音频", error))?
            .to_vec();

        if self.postprocess_wav {
            wav::postprocess_tts_wav(&raw_wav)
        } else {
            // Still validate WAV header even if postprocessing is disabled.
            wav::decode_wav(&raw_wav)?;
            Ok(raw_wav)
        }
    }

    fn unload_idle(&self) -> CoreResult<()> {
        // External engine process manages its own model lifecycle.
        Ok(())
    }
}

fn patch_audio_query(query_json: &str, req: &TtsRequest) -> CoreResult<String> {
    if req.speed_scale.is_none()
        && req.pitch_scale.is_none()
        && req.intonation_scale.is_none()
        && req.volume_scale.is_none()
    {
        return Ok(query_json.to_string());
    }

    let mut val: serde_json::Value = serde_json::from_str(query_json)?;
    if let Some(obj) = val.as_object_mut() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    fn sample_wav() -> Vec<u8> {
        let sr = 24_000u32;
        let samples: Vec<f32> = (0..4_800)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.3)
            .collect();
        wav::encode_wav_pcm16(&samples, sr)
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String, String, Vec<u8>) {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end;
        loop {
            let n = stream.read(&mut tmp).expect("read request");
            if n == 0 {
                panic!("EOF before HTTP header end");
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let headers_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let mut lines = headers_str.lines();
        let req_line = lines.next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let target = parts.next().unwrap_or("").to_string();

        let content_len = lines
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                if k.eq_ignore_ascii_case("content-length") {
                    v.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);

        let mut body = buf[header_end..].to_vec();
        while body.len() < content_len {
            let n = stream.read(&mut tmp).expect("read body");
            if n == 0 {
                break;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(content_len);
        (method, target, headers_str, body)
    }

    fn write_http_response(
        stream: &mut std::net::TcpStream,
        status: &str,
        content_type: &str,
        body: &[u8],
    ) {
        let header = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).expect("write header");
        stream.write_all(body).expect("write body");
        stream.flush().expect("flush");
    }

    #[test]
    fn rejects_invalid_base_urls() {
        assert!(ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new("")).is_err());
        assert!(ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new("ftp://127.0.0.1")).is_err());
        assert!(ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new("not-a-url")).is_err());
    }

    #[test]
    fn loopback_hosts_use_direct_connections() {
        for host in ["127.0.0.1", "LOCALHOST", "[::1]"] {
            assert!(is_loopback(
                &Url::parse(&format!("http://{host}:10101")).unwrap()
            ));
        }
        for host in ["localhost.example", "192.168.1.1", "[::2]"] {
            assert!(!is_loopback(
                &Url::parse(&format!("http://{host}:10101")).unwrap()
            ));
        }
    }

    #[test]
    fn probes_version_and_rejects_an_error_response() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let engine = ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new(format!(
            "http://{}",
            listener.local_addr().unwrap()
        )))
        .unwrap();
        let server = thread::spawn(move || {
            for (status, body) in [("200 OK", r#""1.3.0""#), ("503 Unavailable", "{}")] {
                let (mut stream, _) = listener.accept().unwrap();
                let (method, target, _, _) = read_http_request(&mut stream);
                assert_eq!((method.as_str(), target.as_str()), ("GET", "/version"));
                write_http_response(&mut stream, status, "application/json", body.as_bytes());
            }
        });
        assert_eq!(engine.probe_version().unwrap(), "1.3.0");
        assert!(engine
            .probe_version()
            .unwrap_err()
            .to_string()
            .contains("503"));
        server.join().unwrap();
    }

    #[test]
    fn initializes_the_selected_speaker() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let engine = ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new(format!(
            "http://{}",
            listener.local_addr().unwrap()
        )))
        .unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (method, target, _, _) = read_http_request(&mut stream);
            assert_eq!(
                (method.as_str(), target.as_str()),
                ("POST", "/initialize_speaker?speaker=888")
            );
            write_http_response(&mut stream, "204 No Content", "application/json", b"");
        });
        engine.initialize_speaker(888).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn installs_aivmx_as_multipart_file() {
        let model = tempfile::Builder::new()
            .suffix(".AIVMX")
            .tempfile()
            .unwrap();
        std::fs::write(model.path(), b"test-model-bytes").unwrap();
        let filename = model
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let engine = ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new(format!(
            "http://{}",
            listener.local_addr().unwrap()
        )))
        .unwrap();
        assert!(engine
            .install_aivmx(&model.path().with_extension("aivmx-missing"))
            .is_err());
        assert!(engine
            .install_aivmx(&model.path().with_extension("missing.aivmx"))
            .is_err());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (method, target, headers, body) = read_http_request(&mut stream);
            assert_eq!(
                (method.as_str(), target.as_str()),
                ("POST", "/aivm_models/install")
            );
            assert!(headers
                .to_ascii_lowercase()
                .contains("content-type: multipart/form-data; boundary="));
            let body = String::from_utf8(body).unwrap();
            assert!(body.contains(&format!("name=\"file\"; filename=\"{filename}\"")));
            assert!(body.contains("\r\n\r\ntest-model-bytes\r\n"));
            write_http_response(&mut stream, "204 No Content", "application/json", b"");
        });
        engine.install_aivmx(model.path()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn external_query_preserves_raw_bytes_until_an_override_needs_json() {
        let mut req: TtsRequest = serde_json::from_str(r#"{"text":"声","speakerId":1}"#).unwrap();
        let raw = r#"{ "postPhonemeLength": 0.10, "custom": [1,2] }"#;
        assert_eq!(patch_audio_query(raw, &req).unwrap(), raw);
        assert_eq!(patch_audio_query("{", &req).unwrap(), "{");

        req.pitch_scale = Some(0.25);
        let query: serde_json::Value =
            serde_json::from_str(&patch_audio_query(raw, &req).unwrap()).unwrap();
        let mut expected: serde_json::Value = serde_json::from_str(raw).unwrap();
        expected["pitchScale"] = serde_json::json!(0.25);
        assert_eq!(query, expected);
        assert!(patch_audio_query("{", &req).is_err());
    }

    #[test]
    fn external_http_tts_roundtrip_and_prosody_patch() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let captured_synth_body = Arc::new(Mutex::new(String::new()));
        let captured_clone = captured_synth_body.clone();

        let server = thread::spawn(move || {
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().expect("accept");
                let (method, target, _, body) = read_http_request(&mut stream);
                if method == "GET" && target == "/speakers" {
                    let json = r#"[{"name":"Aivis Anneli","speaker_uuid":"uuid-1","styles":[{"id":888,"name":"ノーマル"}]}]"#;
                    write_http_response(&mut stream, "200 OK", "application/json", json.as_bytes());
                } else if method == "POST"
                    && target.starts_with("/audio_query?")
                    && target.contains("speaker=888")
                {
                    let json = r#"{"accent_phrases":[],"speedScale":1.0,"pitchScale":0.0,"intonationScale":1.0,"volumeScale":1.0}"#;
                    write_http_response(&mut stream, "200 OK", "application/json", json.as_bytes());
                } else if method == "POST" && target == "/synthesis?speaker=888" {
                    *captured_clone.lock().unwrap() = String::from_utf8_lossy(&body).into_owned();
                    let wav = sample_wav();
                    write_http_response(&mut stream, "200 OK", "audio/wav", &wav);
                } else {
                    write_http_response(
                        &mut stream,
                        "500 Internal Server Error",
                        "text/plain",
                        b"boom",
                    );
                }
            }
        });

        let engine =
            ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new(format!("http://{addr}/")))
                .expect("engine should construct");
        assert_eq!(engine.engine_id(), "voicevox-http");

        let speakers = engine.list_speakers().expect("list_speakers");
        assert_eq!(speakers.len(), 1);
        assert_eq!(speakers[0].name, "Aivis Anneli");
        assert_eq!(speakers[0].styles[0].id, 888);

        let wav_out = engine
            .synthesize(&TtsRequest {
                text: "こんにちは！".into(),
                speaker_id: 888,
                speed_scale: Some(1.15),
                cloud_pitch_scale: None,
                pitch_scale: Some(0.05),
                intonation_scale: None,
                volume_scale: Some(0.9),
                emotion_hint: None,
                voice_override: None,
                expected_ruby: None,
                use_cache: false,
            })
            .expect("synthesize");
        let decoded = wav::decode_wav(&wav_out).expect("valid postprocessed wav");
        assert_eq!(decoded.sample_rate, 24_000);
        assert_eq!(decoded.samples.len(), 4_800);

        let patched: serde_json::Value =
            serde_json::from_str(&captured_synth_body.lock().unwrap()).expect("valid json");
        assert!((patched["speedScale"].as_f64().unwrap() - 1.15).abs() < 1e-4);
        assert!((patched["pitchScale"].as_f64().unwrap() - 0.05).abs() < 1e-4);
        assert!((patched["volumeScale"].as_f64().unwrap() - 0.9).abs() < 1e-4);

        // Verify HTTP 500 error propagation
        let err = engine
            .synthesize(&TtsRequest {
                text: "fail".into(),
                speaker_id: 999,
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
            .expect_err("unknown speaker should trigger 500");
        assert!(err.to_string().contains("500"));

        engine.unload_idle().expect("unload_idle no-op");
        server.join().expect("server thread");
    }
}

//! `nihonco-audio` (Track B): Local native AI inference and audio processing engines.
//!
//! Implements the platform-agnostic traits defined in `nihonco_core::traits`:
//! - `tts_voicevox`: built-in `voicevox_core` 0.16 with on-demand `.vvm` loading and idle unloading.
//! - `tts_http`: optional external VOICEVOX / AivisSpeech compatible HTTP client.
//! - `asr_whisper`: thin safe Rust FFI over official `whisper.cpp` dynamic libraries
//!   (`whisper.dll`, `ggml.dll`, `ggml-vulkan.dll`, `ggml-cpu.dll`, plus hot-pluggable `ggml-cuda.dll`).
//! - `tokenizer`: `lindera` (IPADIC) loaded strictly from an external dictionary directory
//!   (NEVER `embedded-ipadic`).
//! - `wav`: PCM16 peak normalization, 10ms fade-in/out, and 16kHz resampling.

pub mod asr_cloud;
pub mod asr_reazon;
pub mod asr_whisper;
mod pause_syntax;
mod reazon_punct;
pub mod barge_in;
mod dashscope_sse;
pub mod endpoint;
mod pace_text;
mod steady_pace;
mod time_stretch;
pub mod kws;
pub mod loopback;
pub mod mic;
pub mod sudachi_tokenizer;
pub mod tokenizer;
pub mod tts_cloud;
pub mod tts_http;
mod tts_ruby;
pub mod tts_voicevox;
pub mod voice_clone;
pub mod wav;

pub use nihonco_core::traits::{AsrEngine, Tokenizer, TtsEngine};

fn cloud_audio_bypasses_proxy(url: &url::Url) -> bool {
    matches!(
        url.host_str(),
        Some("localhost") | Some("127.0.0.1") | Some("::1") | Some("[::1]")
    )
}

/// Audio POSTs may follow the provider's same-origin redirects with their credential and payload.
fn credential_redirects() -> reqwest::redirect::Policy {
    use reqwest::redirect::Policy;
    Policy::custom(|attempt| {
        if attempt
            .previous()
            .first()
            .is_some_and(|url| url.origin() == attempt.url().origin())
        {
            Policy::default().redirect(attempt)
        } else {
            attempt.stop()
        }
    })
}

#[cfg(test)]
mod cloud_audio_tests {
    use std::net::TcpListener;
    use std::time::Duration;

    #[test]
    fn cloud_audio_proxy_matrix() {
        for (host, expected) in [
            ("localhost", true),
            ("[::1]", true),
            ("127.0.0.1", true),
            ("127.0.0.2", false),
            ("remote.example", false),
        ] {
            let url = url::Url::parse(&format!("http://{host}/audio")).unwrap();
            let bypass = super::cloud_audio_bypasses_proxy(&url);
            assert_eq!(bypass, expected, "{host}");
            println!("{host} bypass={bypass}");
        }
    }

    #[test]
    fn cloud_audio_timeouts_keep_provider_messages() {
        use super::asr_cloud::{CloudAiAsrConfig, CloudAiAsrEngine};
        use super::tts_cloud::{CloudAiTtsConfig, CloudAiTtsEngine};
        use super::{AsrEngine, TtsEngine};
        use nihonco_core::dto::{AsrOptions, TtsRequest};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let mut asr = CloudAiAsrConfig::new(&base, "fixture", None);
        let mut tts = CloudAiTtsConfig::new(&base, "fixture", None, None);
        asr.timeout = Duration::from_millis(200);
        tts.timeout = asr.timeout;
        let error = CloudAiAsrEngine::new(asr)
            .unwrap()
            .transcribe(&[0.5; 512], &AsrOptions::default())
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("云端语音识别请求超时，请检查网络或代理设置"));
        let req: TtsRequest = serde_json::from_value(serde_json::json!({
            "text": "日本語", "speakerId": 0
        }))
        .unwrap();
        let error = CloudAiTtsEngine::new(tts)
            .unwrap()
            .synthesize(&req)
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("云端语音请求超时，请检查网络或代理设置"));
    }
}

#[cfg(test)]
mod redirect_tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    #[test]
    fn credential_redirect_stops_at_an_origin_change() {
        let a = TcpListener::bind("127.0.0.1:0").unwrap();
        let b = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", a.local_addr().unwrap());
        let next = [
            format!("{origin}/same"),
            format!("http://{}/cross", b.local_addr().unwrap()),
        ];
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(super::credential_redirects())
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let task =
            std::thread::spawn(move || client.post(origin).bearer_auth("synthetic-main").send());
        a.set_nonblocking(true).unwrap();
        for destination in next {
            let (mut stream, _) = loop {
                match a.accept() {
                    Ok(pair) => break pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && !task.is_finished() => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(e) => panic!("missing same-origin request: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let reader = BufReader::new(stream.try_clone().unwrap());
            let headers: Vec<_> = reader
                .lines()
                .map(Result::unwrap)
                .take_while(|s| !s.is_empty())
                .collect();
            assert!(headers
                .iter()
                .any(|s| s.eq_ignore_ascii_case("authorization: Bearer synthetic-main")));
            write!(stream, "HTTP/1.1 307 Temporary Redirect\r\nLocation: {destination}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
        assert_eq!(task.join().unwrap().unwrap().status().as_u16(), 307);
        b.set_nonblocking(true).unwrap();
        assert_eq!(
            b.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        println!("authorized redirect requests: A=2 B=0");
    }
}

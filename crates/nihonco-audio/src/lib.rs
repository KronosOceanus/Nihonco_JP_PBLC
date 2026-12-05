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
pub mod loopback;
pub mod mic;
pub mod tokenizer;
pub mod tts_cloud;
pub mod tts_http;
pub mod tts_voicevox;
pub mod voice_clone;
pub mod wav;

pub use nihonco_core::traits::{AsrEngine, Tokenizer, TtsEngine};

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

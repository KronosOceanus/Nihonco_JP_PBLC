use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread::{self, JoinHandle};
use std::time::Instant;

const RATE: u32 = 24_000;
const MODEL: &str = "qwen-audio-3.1-tts-flash";
type Request = (String, Value);
type FixtureResponse = (&'static str, &'static str, Vec<u8>);

fn mock_cloud(
    responses: Vec<FixtureResponse>,
    model: &str,
    enabled: bool,
) -> (CloudAiTtsEngine, JoinHandle<Vec<Request>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        responses.into_iter().map(|(status, content_type, response)| {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("mock request did not arrive: {error}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            socket.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut headers = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line.trim().is_empty() { break; }
                let lower = line.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                headers.push_str(&lower);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            write!(socket, "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", response.len()).unwrap();
            socket.write_all(&response).unwrap();
            (headers, serde_json::from_slice(&body).unwrap())
        }).collect()
    });
    let path = if model.starts_with("qwen") {
        "/SpeechSynthesizer"
    } else {
        "/v1"
    };
    let mut config = CloudAiTtsConfig::new(
        format!("http://{addr}{path}"),
        "synthetic-fixture",
        Some(model.into()),
        None,
    );
    config.steady_pace_target = enabled.then_some(6.8);
    config.max_speed_scale = enabled.then_some(0.95);
    (CloudAiTtsEngine::new(config).unwrap(), server)
}

fn request(text: &str, speed: f32) -> TtsRequest {
    serde_json::from_value(json!({"text":text, "speakerId":0, "speedScale":speed})).unwrap()
}

fn waves() -> (String, Vec<u8>, Vec<Value>, usize) {
    let first = "あいうえおかきくけこさしすせそたちつ";
    let last = "なにぬねのはひふへほまみむめもやゆよ";
    assert_eq!(nihonco_core::jp::mora::count(first), Some(18));
    assert_eq!(nihonco_core::jp::mora::count(last), Some(18));
    let text = format!("{first}、{last}。");
    let edge = 36 * RATE as usize / 10;
    let pcm: Vec<f32> = (0..edge + 2 * RATE as usize)
        .map(|i| {
            let (offset, hz, amp) = if i < edge {
                (i, 200.0, 0.32)
            } else {
                (i - edge, 255.0, 0.48)
            };
            amp * (offset as f32 * hz * std::f32::consts::TAU / RATE as f32).sin()
        })
        .collect();
    let words = text
        .chars()
        .enumerate()
        .filter_map(|(index, ch)| {
            let (base, i, duration) = match index {
                0..=17 => (0, index, 3600),
                19..=36 => (3600, index - 19, 2000),
                _ => return None,
            };
            Some(json!({
                "text": ch.to_string(), "begin_index": index, "end_index": index + 1,
                "begin_time": base + i * duration / 18, "end_time": base + (i + 1) * duration / 18
            }))
        })
        .collect();
    (text, encode_wav_pcm16(&pcm, RATE), words, edge)
}

fn sse(text: &str, wav: &[u8], words: &[Value]) -> FixtureResponse {
    let mut body = format!(
        "event:result\r\ndata: {}\r\n\r\n",
        json!({"output":{
            "type":"sentence-begin", "original_text":text, "sentence":{"index":0, "words":[]}
        }})
    );
    for chunk in wav.chunks(8101) {
        body.push_str(&format!(
            "event:result\ndata:{}\n\n",
            json!({"output":{
                "type":"sentence-synthesis", "audio":{"data": STANDARD.encode(chunk)},
                "sentence":{"index":0,"words":words}
            }})
        ));
    }
    body.push_str(&format!(
        "data:{}\n\n",
        json!({"output":{
            "type":"sentence-end", "original_text":text,"sentence":{"index":0,"words":words}
        }})
    ));
    body.push_str("data: {\"output\":{\"finish_reason\":\"stop\"}}\n\n");
    ("200 OK", "text/event-stream", body.into_bytes())
}

fn ordinary(wav: &[u8]) -> FixtureResponse {
    (
        "200 OK",
        "application/json",
        json!({"output":{"audio":{"data":STANDARD.encode(wav)}}})
            .to_string()
            .into_bytes(),
    )
}

fn assert_sse_request(request: &Request) {
    assert!(request.0.starts_with("post /speechsynthesizer "));
    assert!(request.0.contains("x-dashscope-sse: enable"));
    assert_eq!(request.1["input"]["word_timestamp_enabled"], true);
}

#[test]
fn timestamped_five_then_nine_mora_per_second_edits_only_tail() {
    let (text, wav, words, prefix_len) = waves();
    let source_samples = decode_wav(&wav).unwrap().samples.len();
    let seconds = |samples| samples as f64 / f64::from(RATE);
    assert_eq!(18.0 / seconds(prefix_len), 5.0);
    assert_eq!(18.0 / seconds(source_samples - prefix_len), 9.0);
    assert!(36.0 / seconds(source_samples) < 6.8);
    let legacy = postprocess_tts_wav(&wav).unwrap();
    let (engine, server) = mock_cloud(vec![sse(&text, &wav, &words)], MODEL, true);
    let output = engine.synthesize(&request(&text, 1.2)).unwrap();
    let requests = server.join().unwrap();
    assert_sse_request(&requests[0]);
    assert_eq!(
        requests[0].1["input"]["rate"].as_f64().map(|x| x as f32),
        Some(0.95)
    );
    assert_eq!(
        &output[44..44 + prefix_len * 2],
        &legacy[44..44 + prefix_len * 2]
    );
    let decoded = decode_wav(&output).unwrap();
    assert!(
        (decoded.samples.len() - prefix_len).abs_diff((2.0 * RATE as f64 / 0.88).round() as usize)
            <= RATE as usize / 100
    );
    assert!(decoded
        .samples
        .iter()
        .all(|s| s.is_finite() && s.abs() <= 0.921));
    assert!(decoded.samples[prefix_len - 16..prefix_len + 16]
        .windows(2)
        .all(|s| (s[0] - s[1]).abs() < 0.11));
}

#[test]
fn missing_malformed_or_untrusted_words_keep_the_same_wav_without_retrying() {
    let (text, wav, words, _) = waves();
    let legacy = postprocess_tts_wav(&wav).unwrap();
    let missing = Vec::new();
    let malformed = vec![json!({"begin_time":"bad"})];
    let mut omitted = words.clone();
    omitted.pop();
    let mut unordered = words.clone();
    unordered.swap(16, 17);
    let mut out_of_bounds = words;
    out_of_bounds.last_mut().unwrap()["end_time"] = json!(5610);
    for timestamps in [missing, malformed, omitted, unordered, out_of_bounds] {
        let (engine, server) = mock_cloud(vec![sse(&text, &wav, &timestamps)], MODEL, true);
        assert_eq!(engine.synthesize(&request(&text, 0.8)).unwrap(), legacy);
        let requests = server.join().unwrap();
        assert_sse_request(&requests[0]);
        assert_eq!(
            requests[0].1["input"]["rate"].as_f64().map(|x| x as f32),
            Some(0.8)
        );
    }
}

#[test]
fn json_fallback_reuses_a_success_and_retries_a_rejected_or_incomplete_stream() {
    let (text, wav, words, _) = waves();
    let legacy = postprocess_tts_wav(&wav).unwrap();
    let (engine, server) = mock_cloud(vec![ordinary(&wav)], MODEL, true);
    assert_eq!(engine.synthesize(&request(&text, 0.8)).unwrap(), legacy);
    assert_sse_request(&server.join().unwrap()[0]);
    for first in [
        (
            "400 Bad Request",
            "application/json",
            br#"{"message":"unsupported word_timestamp_enabled"}"#.to_vec(),
        ),
        sse(&text, &wav[..wav.len() / 2], &words),
    ] {
        let (engine, server) = mock_cloud(vec![first, ordinary(&wav)], MODEL, true);
        assert_eq!(engine.synthesize(&request(&text, 0.8)).unwrap(), legacy);
        let requests = server.join().unwrap();
        assert_sse_request(&requests[0]);
        assert!(!requests[1].0.contains("x-dashscope-sse:"));
        assert!(requests[1].1["input"]
            .get("word_timestamp_enabled")
            .is_none());
    }
}

#[test]
fn plus_uses_word_timestamps_only_when_steady_pace_is_enabled() {
    let (text, wav, words, _) = waves();
    let model = "qwen-audio-3.1-tts-plus";
    let (enabled, server) = mock_cloud(vec![sse(&text, &wav, &words)], model, true);
    enabled.synthesize(&request(&text, 1.0)).unwrap();
    assert_sse_request(&server.join().unwrap()[0]);

    let (disabled, server) = mock_cloud(vec![ordinary(&wav)], model, false);
    disabled.synthesize(&request(&text, 1.0)).unwrap();
    let requests = server.join().unwrap();
    assert!(!requests[0].0.contains("x-dashscope-sse:"));
    assert!(requests[0].1["input"].get("word_timestamp_enabled").is_none());
}

#[test]
fn disabled_cloud_wav_is_byte_identical_to_legacy_postprocess() {
    let (text, wav, _, _) = waves();
    let expected = postprocess_tts_wav(&wav).unwrap();
    let (engine, server) = mock_cloud(vec![ordinary(&wav)], MODEL, false);
    assert_eq!(engine.synthesize(&request(&text, 1.2)).unwrap(), expected);
    let requests = server.join().unwrap();
    assert!(!requests[0].0.contains("x-dashscope-sse:"));
    assert!(requests[0].1["input"]
        .get("word_timestamp_enabled")
        .is_none());
    assert_eq!(
        requests[0].1["input"]["rate"].as_f64().map(|x| x as f32),
        Some(1.2)
    );
}

#[test]
fn openai_compat_caps_speed_after_frontend_multiplier_and_keeps_wav_fallback() {
    let input = encode_wav_pcm16(
        &(0..2 * RATE)
            .map(|i| (i as f32 * 0.052).sin() * 0.44)
            .collect::<Vec<_>>(),
        RATE,
    );
    let (engine, server) = mock_cloud(
        vec![("200 OK", "audio/wav", input.clone())],
        "gpt-4o-mini-tts",
        true,
    );
    let text = "あいうえおかきくけこさしすせそたちつ";
    let output = engine.synthesize(&request(text, 1.25)).unwrap();
    assert!(output.len() > input.len());
    let requests = server.join().unwrap();
    assert!(!requests[0].0.contains("x-dashscope-sse:"));
    assert_eq!(
        requests[0].1["speed"].as_f64().map(|x| x as f32),
        Some(0.95)
    );
}

#[test]
fn cosyvoice_omits_unsupported_clone_instruction_and_truncates_by_units() {
    let instruction = format!("{}ab日本", "漢".repeat(49));
    let make = |model, voice| {
        serde_json::to_value(dashscope_speech_request(
            model,
            "日本語",
            voice,
            Some(&instruction),
            Some(1.1),
            None,
        ))
        .unwrap()
    };
    let unsupported = make("cosyvoice-v3-plus", "cosyvoice-v3-plus-hiyori-12345678");
    assert!(unsupported["input"].get("instruction").is_none());
    let supported = make("cosyvoice-v3.5-plus", "cosyvoice-v3.5-plus-hiyori-12345678");
    assert_eq!(
        supported["input"]["instruction"],
        format!("{}ab", "漢".repeat(49))
    );
    let ascii = "a".repeat(120);
    assert_eq!(truncate_cosyvoice_instruction(&ascii), "a".repeat(100));
}

#[test]
fn wsola_ten_second_wav_timing() {
    let samples: Vec<f32> = (0..10 * RATE)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let p = t * 230.0 * std::f32::consts::TAU + (t * 9.0).sin() * 2.0;
            (0.65 + (t * 23.0).sin() * 0.25) * (p.sin() * 0.47 + (p * 2.0).sin() * 0.21)
        })
        .collect();
    let wav = encode_wav_pcm16(&samples, RATE);
    let text = "あいうえおかきくけこ".repeat(9);
    let req = request(&text, 1.0);
    let mut elapsed = Vec::new();
    let repeats = if cfg!(debug_assertions) { 1 } else { 31 };
    for _ in 0..repeats {
        let start = Instant::now();
        let output = postprocess_steady_pace(
            std::hint::black_box(&wav),
            &text,
            &req,
            None,
            None,
            6.8,
            true,
        )
        .unwrap();
        elapsed.push(start.elapsed().as_secs_f64() * 1000.0);
        assert!(
            (decode_wav(&output).unwrap().samples.len() as f64 / (10.0 * RATE as f64 / 0.88) - 1.0)
                .abs()
                < 0.03
        );
    }
    elapsed.sort_by(f64::total_cmp);
    println!(
        "10 s / 24 kHz WAV, {} runs, P50 {:.2} ms, P95 {:.2} ms, max {:.2} ms",
        elapsed.len(),
        elapsed[elapsed.len() / 2],
        elapsed[(elapsed.len() * 95).div_ceil(100) - 1],
        elapsed[elapsed.len() - 1]
    );
}

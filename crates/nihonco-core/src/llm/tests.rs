#[path = "memory_boundary_tests.rs"]
mod memory_boundary_tests;
#[path = "foreground_admission_tests.rs"]
mod foreground_admission_tests;
#[path = "memory_privacy_tests.rs"]
mod memory_privacy_tests;
#[path = "memory_admission_tests.rs"]
mod memory_admission_tests;
#[path = "memory_extract_tests.rs"]
mod memory_extract_tests;
#[path = "session_summary_race_tests.rs"]
mod session_summary_race_tests;
#[path = "session_summary_tests.rs"]
mod session_summary_tests;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

use crate::CoreService;
use crate::dto::{
    AppConfig, AppMode, ChatTurnRequest, CompanionMode, ListModelsRequest, LlmConfig,
    MemoryEpisode, ProviderModelKind, ReasoningEffort, RubySpan, ScreenPeekRequest,
    ScreenPeekStyle, Token,
};
use crate::error::CoreResult;
use crate::service::{MockAsrEngine, MockTtsEngine};
use crate::storage::SqliteStudyStore;
use crate::test_support::TempDir;
use crate::traits::{StudyStore, Tokenizer};

use super::client::{LlmClient, Message, list_provider_models, test_connection};

struct Reply {
    status: u16,
    body: String,
    headers: &'static str,
    delay: Duration,
}

impl Reply {
    fn new(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
            headers: "",
            delay: Duration::ZERO,
        }
    }

    fn completion(text: &str) -> Self {
        Self::new(
            200,
            json!({"model": "mock-model-v2", "choices": [{"message": {"content": text}}]})
                .to_string(),
        )
    }
}

fn read_request(stream: &mut TcpStream) -> (String, Value) {
    let mut reader = BufReader::new(stream);
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        headers.push_str(&line);
    }
    let size = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .expect("content-length header");
    let mut body = vec![0; size];
    reader.read_exact(&mut body).unwrap();
    (headers, serde_json::from_slice(&body).unwrap())
}

fn mock_http(replies: Vec<Reply>) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    mock_http_on(listener, replies)
}

fn mock_http_on(listener: TcpListener, replies: Vec<Reply>) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
    let base = format!("http://{}/gateway/v1/", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut requests = Vec::new();
        for reply in replies {
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "client never connected");
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(err) => panic!("accept failed: {err}"),
                }
            };
            // On Windows the accepted socket may inherit the listener's nonblocking mode.
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            requests.push(read_request(&mut stream));
            thread::sleep(reply.delay);
            let _ = write!(
                stream,
                "HTTP/1.1 {} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n{}",
                reply.status,
                reply.body.len(),
                reply.headers,
                reply.body
            );
        }
        requests
    });
    (base, server)
}

fn config(base_url: String) -> LlmConfig {
    LlmConfig {
        base_url,
        api_key: "mock-key".into(),
        model: "request-model".into(),
        timeout_secs: 4,
        ..Default::default()
    }
}

#[test]
fn chat_preview_precedes_final_sse_fields_and_uses_the_formal_persona_voice() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let core = CoreService::with_mocks();
    let mut cfg = core.get_config().unwrap();
    cfg.llm = config(format!("http://{}/v1", listener.local_addr().unwrap()));
    cfg.persona.name = "ミオ".into();
    cfg.persona.reading_kana = "みおちゃん".into();
    cfg.pet_ui.jp_reading_assist_mode = crate::dto::JpReadingAssistMode::Off;
    core.update_config(cfg).unwrap();
    let (release, wait) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (_, body) = read_request(&mut stream);
        assert_eq!(body["stream"], true);
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n").unwrap();
        let event = |text: &str| format!("data: {}\n\n", json!({"choices":[{"delta":{"content":text}}]}));
        write!(stream, "{}", event(r#"{"expression":"happy","reply_ja":"ミオだよ。続"#)).unwrap();
        stream.flush().unwrap();
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        write!(stream, "{}data: [DONE]\n\n", event(r#"けよう。","reply_zh":"继续吧。","motion_hint":"nod"}"#)).unwrap();
    });
    let mut preview = None;
    let (reply, _) = core.run_chat_with_preview(&ChatTurnRequest {
        mode: AppMode::Chat, user_text: "こんにちは。".into(), audio_duration_ms: None,
    }, core.admit_chat_turn(), |req| {
        preview = Some(core.resolve_tts_request(&req).unwrap());
        release.send(()).unwrap();
    }).unwrap();
    server.join().unwrap();
    let preview = preview.unwrap();
    assert_eq!(preview.text, "みおちゃんだよ。");
    assert!(reply.speech_text.starts_with(&preview.text));
    assert_eq!(reply.expression.as_deref(), Some("happy"));
    assert_eq!(reply.motion_hint.as_deref(), Some("nod"));
    assert_eq!(reply.reply_zh, "继续吧。");
}

#[test]
fn streaming_negotiation_accepts_json_and_retries_rejected_flag_once() {
    for code in [None, Some(400), Some(422), Some(501)] {
        let mut replies: Vec<_> = code.map(|s| Reply::new(s, "")).into_iter().collect();
        replies.push(Reply::completion("返事。"));
        let (base, server) = mock_http(replies);
        let cfg = config(base);
        let client = LlmClient::new(&cfg).unwrap();
        assert_eq!(client.complete_streaming(&[], |_| panic!("JSON is not a delta")).unwrap(), "返事。");
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 1 + usize::from(code.is_some()));
        assert_eq!(requests[0].1["stream"], true);
        if code.is_some() { assert_eq!(requests[1].1["stream"], false); }
    }
}

#[test]
fn probe_posts_to_custom_base_and_reports_model() {
    let (base, server) = mock_http(vec![Reply::completion("Hi")]);
    let result = test_connection(&config(base));
    let requests = server.join().unwrap();
    assert!(result.ok, "{}", result.message);
    assert_eq!(result.model, "mock-model-v2");
    let (headers, body) = &requests[0];
    assert!(headers.starts_with("POST /gateway/v1/chat/completions HTTP/1.1\r\n"));
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("authorization: bearer mock-key\r\n")
    );
    assert_eq!(body["model"], "request-model");
    assert_eq!(body["stream"], false);
    assert_eq!(body["max_tokens"], 32);
    assert!(body.get("reasoning_effort").is_none());
    assert_eq!(body["messages"], json!([{"role": "user", "content": "hi"}]));
}

#[test]
fn retries_429_and_5xx_and_preserves_payload() {
    let (base, server) = mock_http(vec![
        Reply {
            headers: "Retry-After: 0\r\n",
            ..Reply::new(429, "rate limit")
        },
        Reply::new(503, "unavailable"),
        Reply::completion("大丈夫です。"),
    ]);
    let cfg = config(format!("{base}chat/completions?version=1"));
    let response = LlmClient::new(&cfg)
        .unwrap()
        .complete(&[Message {
            role: "user",
            content: "大丈夫？",
        }])
        .unwrap();
    assert_eq!(response, "大丈夫です。");
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    for (headers, body) in &requests {
        assert!(headers.starts_with("POST /gateway/v1/chat/completions?version=1 HTTP/1.1\r\n"));
        assert_eq!(body, &requests[0].1);
    }
}

#[test]
fn reports_unauthorized_without_echoing_sensitive_provider_text() {
    let (base, server) = mock_http(vec![Reply::new(401, "secret data mock-key")]);
    let probe = test_connection(&config(base));
    assert!(!probe.ok);
    assert!(probe.message.contains("401"));
    assert!(probe.message.contains("API Key"));
    assert!(!probe.message.contains("mock-key"));
    server.join().unwrap();
}

#[test]
fn retries_are_bounded_and_long_retry_after_is_not_ignored() {
    let (base, server) = mock_http((0..3).map(|_| Reply::new(500, "")).collect());
    let probe = test_connection(&config(base));
    assert!(!probe.ok && probe.message.contains("500"));
    assert_eq!(server.join().unwrap().len(), 3);

    let (base, server) = mock_http(vec![Reply {
        headers: "Retry-After: 3600\r\n",
        ..Reply::new(429, "")
    }]);
    let probe = test_connection(&config(base));
    assert!(!probe.ok && probe.message.contains("429"));
    assert_eq!(server.join().unwrap().len(), 1);
}

#[test]
fn diagnoses_timeout_and_invalid_completion() {
    let (base, server) = mock_http(vec![Reply {
        delay: Duration::from_millis(1300),
        ..Reply::completion("too late")
    }]);
    let cfg = LlmConfig {
        timeout_secs: 1,
        ..config(base)
    };
    let probe = test_connection(&cfg);
    assert!(
        !probe.ok && probe.message.contains("超时"),
        "{}",
        probe.message
    );
    server.join().unwrap();

    let (base, server) = mock_http(vec![
        Reply::new(200, "<html>not a completion</html>"),
        Reply::new(200, r#"{"choices":[]}"#),
    ]);
    let cfg = config(base);
    let probe = test_connection(&cfg);
    assert!(!probe.ok && probe.message.contains("JSON"));
    let probe = test_connection(&cfg);
    assert!(!probe.ok && probe.message.contains("choices[0]"));
    server.join().unwrap();
}

#[test]
fn invalid_endpoint_is_a_diagnostic_not_a_request() {
    for base in [
        "",
        "file:///tmp/test",
        "http://username:password@localhost/v1",
        "http://localhost/v1#fragment",
    ] {
        let probe = test_connection(&config(base.into()));
        assert!(!probe.ok && probe.message.contains("baseUrl"));
        assert!(!probe.message.contains("password"));
    }
}

#[path = "enrich_tests.rs"]
mod enrich_tests;

struct MarkingTokenizer;

impl Tokenizer for MarkingTokenizer {
    fn tokenize(&self, _: &str) -> CoreResult<Vec<Token>> {
        Ok(Vec::new())
    }

    fn furigana(&self, text: &str) -> CoreResult<Vec<RubySpan>> {
        Ok(vec![RubySpan {
            text: text.into(),
            reading: Some("ふりがな".into()),
        }])
    }
}

#[test]
fn service_builds_chat_explain_and_chinese_echo_with_live_config() {
    let chat = r#"```json
{"replyJp":"はいはいｗ、2026年は猫が多いね。","replyZh":"是啊，2026 年猫很多。","nextQuestionJp":"2026年は猫が多いね！","echoJp":"いらない","expression":"happy","correction":{"original":"猫","corrected":"ねこ"}}
```"#;
    let explain = r#"{"reply_ja":"学校に行くんだね。","reply_zh":"是去学校啊。","corrections":[{"wrong":"学校で行く","right":"学校に行く","why_zh":"方向用に"}],"explain_zh":"に表示去向。"}"#;
    let echo = r#"{"replyJp":"それは楽しみだね！","replyZh":"真让人期待！","echoJp":"明日学校に行きたい。","correction":{"original":"想","corrected":"したい"}}"#;
    let bad_jp = r#"{"replyJp":"这个式子是全然わからない","replyZh":"不懂"}"#;
    let (base, server) = mock_http(vec![
        Reply::completion(chat),
        Reply::completion(explain),
        Reply::completion(echo),
        Reply::completion(bad_jp),
        Reply::completion("Hi"),
    ]);
    let service = CoreService::with_mocks();
    service.set_tokenizer(Arc::new(MarkingTokenizer)).unwrap();
    let mut cfg = service.get_config().unwrap();
    cfg.llm = config(base);
    cfg.llm.temperature = 0.5;
    service.update_config(cfg.clone()).unwrap();
    let request = |mode, user_text: &str, audio_duration_ms| ChatTurnRequest {
        mode,
        user_text: user_text.into(),
        audio_duration_ms,
    };
    let turn = service
        .run_chat_turn(&request(AppMode::Chat, "猫が好きです", Some(400)))
        .unwrap();
    assert_eq!(turn.reply_jp, "はいはい（笑）、2026年は猫が多いね。");
    assert_eq!(turn.ruby[0].text, turn.reply_jp);
    assert_eq!(turn.ruby[0].reading.as_deref(), Some("ふりがな"));
    assert!(turn.speech_text.contains("あはは"));
    assert!(turn.speech_text.contains("二千二十六ねん"));
    assert_eq!(turn.expression.as_deref(), Some("happy"));
    assert!(turn.echo_jp.is_none() && turn.correction.is_none());

    let explained = service
        .run_chat_turn(&request(AppMode::Explain, "学校で行く", None))
        .unwrap();
    let card = explained.correction.unwrap();
    assert_eq!(card.corrected, "学校に行く");
    assert_eq!(card.ruby[0].text, card.corrected);
    assert!(card.explanation_zh.contains("方向"));
    assert_ne!(explained.turn_id, turn.turn_id);

    let rejected = service
        .run_chat_turn(&request(AppMode::Explain, "我明天想去学校", Some(500)))
        .unwrap_err();
    assert!(rejected.to_string().contains("像中文"));
    cfg.asr.language = "zh".into();
    service.update_config(cfg).unwrap();
    let translated = service
        .run_chat_turn(&request(AppMode::Explain, "我明天想去学校", Some(500)))
        .unwrap();
    assert_eq!(translated.echo_jp.as_deref(), Some("明日学校に行きたい。"));
    assert!(translated.correction.is_none());

    let fallback = service
        .run_chat_turn(&request(AppMode::Chat, "どう思う？", None))
        .unwrap();
    assert!(fallback.reply_jp.starts_with("ごめん"));
    assert!(!fallback.speech_text.contains("这个"));
    assert!(service.test_llm_connection().unwrap().ok);
    let requests = server.join().unwrap();
    let chat_messages = requests[0].1["messages"].as_array().unwrap();
    assert_eq!(chat_messages.len(), 3);
    assert!(chat_messages[0]["content"].as_str().unwrap().contains("reply_ja"));
    assert!(
        chat_messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("【闲聊模式立场】")
    );
    assert_eq!(
        chat_messages.last().unwrap(),
        &json!({"role":"user","content":"猫が好きです"})
    );
    assert_eq!(requests[0].1["temperature"], 0.5);
    assert!(
        requests[1].1["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("讲解模式")
    );
    assert!(
        requests[2].1["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["content"]
                .as_str()
                .unwrap()
                .contains("【中文输入】"))
    );
}

#[test]
fn chinese_echo_uses_its_own_reading_without_changing_reply_or_voice() {
    use crate::dto::JpReadingAssistMode::{Full, Light, Off};

    let reply = "人気の店だよ。";
    let echo = "人気のない通りだ。";
    let cases = [
        (Full, "人気[ひとけ]のない通[とお]りだ。", "ひとけ"),
        (Light, "", "ひとけ"),
        (Full, "人気[にんき]の店[みせ]だよ。", "ふりがな"),
        (Off, "人気[ひとけ]のない通[とお]りだ。", "ふりがな"),
    ];
    let (base, server) = mock_http(
        cases
            .iter()
            .map(|(mode, annotation, _)| {
                let mut payload = json!({
                    "reply_ja": reply, "reply_ruby_ja": "人気[にんき]の店[みせ]だよ。",
                    "echo_jp": echo, "echo_ruby_ja": annotation,
                    "reading_hints": [{"surface":"人気", "reading":"にんき"}]
                });
                if *mode == Light {
                    payload["echo_reading_hints"] = json!([{"surface":"人気", "reading":"ひとけ"}]);
                }
                Reply::completion(&payload.to_string())
            })
            .collect(),
    );
    let service = CoreService::with_mocks();
    service.set_tokenizer(Arc::new(MarkingTokenizer)).unwrap();
    let mut cfg = service.get_config().unwrap();
    cfg.llm = config(base);
    for (mode, _, expected) in cases {
        cfg.pet_ui.jp_reading_assist_mode = mode;
        service.update_config(cfg.clone()).unwrap();
        let response = service
            .run_chat_turn(&ChatTurnRequest {
                mode: AppMode::Chat,
                user_text: "今天好累".into(),
                audio_duration_ms: None,
            })
            .unwrap();
        assert_eq!(response.echo_jp.as_deref(), Some(echo));
        assert_eq!(
            response
                .echo_ruby
                .iter()
                .map(|s| s.text.as_str())
                .collect::<String>(),
            echo
        );
        assert!(response
            .echo_ruby
            .iter()
            .any(|s| s.reading.as_deref() == Some(expected)));
        if mode != Off {
            assert!(response
                .ruby
                .iter()
                .any(|s| s.reading.as_deref() == Some("にんき")));
        }
        assert!(!response.speech_text.contains("ひとけ") && !response.speech_text.contains("通"));
    }
    assert_eq!(server.join().unwrap().len(), cases.len());
}

#[test]
fn chinese_inputs_use_the_companion_contract_in_the_complete_request_and_reply() {
    let ordinary = "今天好累";
    let translation = "‘今天好累’用日语怎么说？";
    let knowledge = "は 和 が 有什么区别？";
    let echo = "今日はとても疲れた。";
    let explanation = "「は」提示话题，「が」标出主语。\n例：私は学生です。";
    let reply_jp = "いい質問だね。";
    let reply_zh = "问得好。";
    let make_reply = |input, companion| {
        let has_explanation = input == knowledge || companion == CompanionMode::ChatOnly;
        Reply::completion(
            &json!({
                "reply_ja": reply_jp,
                "reply_zh": reply_zh,
                "echo_jp": echo,
                "corrections": [{"wrong": "学校を行く", "right": "学校に行く"}],
                "explain_zh": if has_explanation { explanation } else { " " },
                "next_question_ja": if input == knowledge && companion != CompanionMode::ChatOnly {
                    "明日も勉強する？"
                } else { "" },
                "next_question_zh": if input == knowledge && companion != CompanionMode::ChatOnly {
                    "明天还学习吗？"
                } else { "" },
                "reply_ruby_ja": "いい質問[しつもん]だね。",
                "next_question_ruby_ja": "明日[あした]も勉強[べんきょう]する？",
                "speech_ja": if input == knowledge && companion != CompanionMode::ChatOnly {
                    "いい質問だね。 明日も勉強する？"
                } else { "" },
                "reading_hints": [{"surface": "明日", "reading": "あした"}],
            })
            .to_string(),
        )
    };
    for (companion, selected, effective_name) in [
        (CompanionMode::Balanced, AppMode::Chat, "【闲聊模式立场】"),
        (CompanionMode::Balanced, AppMode::Explain, "【讲解模式】"),
        (CompanionMode::StudyOnly, AppMode::Chat, "【讲解模式】"),
        (
            CompanionMode::ChatOnly,
            AppMode::Explain,
            "【闲聊模式立场】",
        ),
    ] {
        let (base, server) = mock_http(
            [ordinary, translation, knowledge]
                .into_iter()
                .map(|input| make_reply(input, companion))
                .collect(),
        );
        let service = CoreService::with_mocks();
        let mut cfg = service.get_config().unwrap();
        cfg.llm = config(base);
        cfg.companion_mode = companion;
        cfg.pet_ui.jp_reading_assist_mode = crate::dto::JpReadingAssistMode::Full;
        service.update_config(cfg).unwrap();

        let chat_only = companion == CompanionMode::ChatOnly;
        for input in [ordinary, translation, knowledge] {
            let response = service
                .run_chat_turn(&ChatTurnRequest {
                    mode: selected,
                    user_text: input.into(),
                    audio_duration_ms: None,
                })
                .unwrap();
            assert_eq!(response.reply_jp, reply_jp);
            assert_eq!(response.reply_zh, reply_zh);
            assert!(response.correction.is_none());
            assert_eq!(
                response.echo_jp.as_deref(),
                (!chat_only && input != knowledge).then_some(echo)
            );
            if response.echo_jp.is_none() {
                assert!(response.echo_ruby.is_empty());
            }
            assert_eq!(
                response.explanation_zh.as_deref(),
                (!chat_only && input == knowledge).then_some(explanation)
            );
            if input == knowledge && !chat_only {
                let displayed: String = response
                    .ruby
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect();
                assert_eq!(displayed, reply_jp);
                assert_eq!(response.speech_text, "いい質問だね。");
                assert!(
                    response
                        .ruby
                        .iter()
                        .any(|span| span.reading.as_deref() == Some("しつもん"))
                );
            }
        }

        let requests = server.join().unwrap();
        for ((_, body), input) in requests.iter().zip([ordinary, translation, knowledge]) {
            let messages = body["messages"].as_array().unwrap();
            assert_eq!(
                messages.last().unwrap(),
                &json!({"role": "user", "content": input})
            );
            let system: Vec<_> = messages
                .iter()
                .filter(|message| message["role"] == "system")
                .map(|message| message["content"].as_str().unwrap())
                .collect();
            assert_eq!(system.len(), 2);
            assert!(system[0].contains(effective_name));
            assert!(system[0].contains("独立讲解最多 240 字"));
            assert!(system[0].contains("若 reply_ja 已含追问"));
            let all_system = system.join("\n");
            for old_rule in [
                "【本轮不出黄卡】",
                "本轮不出黄卡时",
                "corrections 与 explain_zh 必须保持为空",
                "explain_zh 必须为空",
                "w 用",
                "下のカード",
            ] {
                assert!(!all_system.contains(old_rule), "{old_rule}");
            }
            assert!(system[1].contains("【中文输入】"));
            if chat_only {
                assert!(system[1].contains("echo_jp 和 explain_zh 留空"));
                assert!(!all_system.contains("忠实翻译用户原意"));
                assert!(!all_system.contains("被询问内容"));
            } else {
                assert!(system[1].contains("echo_jp 忠实翻译用户原意"));
                assert!(system[1].contains("echo_jp 只写被询问内容"));
                assert!(system[1].contains("echo_jp、next_question_ja、next_question_zh 都留空"));
            }
        }
    }
}

#[test]
fn common_chinese_phrases_and_japanese_kanji_take_different_routes() {
    let inputs = [
        "好累",
        "怎么说",
        "有什么区别",
        "今日",
        "学校",
        "大丈夫",
        "元気",
        "仕事",
    ];
    let raw = r#"{"reply_ja":"そうだね。","reply_zh":"是啊。","echo_jp":"そういうことだね。"}"#;
    let (base, server) = mock_http(inputs.iter().map(|_| Reply::completion(raw)).collect());
    let service = CoreService::with_mocks();
    let mut cfg = service.get_config().unwrap();
    cfg.llm = config(base);
    service.update_config(cfg).unwrap();
    let mut profile = service.get_memory_profile().unwrap();
    profile.jlpt_target = Some("N5".into());
    service.save_memory_profile(&profile).unwrap();

    for (i, input) in inputs.iter().enumerate() {
        let response = service
            .run_chat_turn(&ChatTurnRequest {
                mode: AppMode::Chat,
                user_text: (*input).into(),
                audio_duration_ms: None,
            })
            .unwrap();
        assert_eq!(response.echo_jp.is_some(), i < 3, "{input}");
        assert!(response.explanation_zh.is_none());
    }
    for (i, (_, body)) in server.join().unwrap().iter().enumerate() {
        let messages = body["messages"].as_array().unwrap();
        let all_system = messages
            .iter()
            .filter(|message| message["role"] == "system")
            .map(|message| message["content"].as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(all_system.contains("【中文输入】"), i < 3, "{}", inputs[i]);
        assert_eq!(messages.last().unwrap(), &json!({"role": "user", "content": inputs[i]}));
        assert!(!messages.iter().any(|message| message["content"] == "今日は疲れました。"));
    }
}

#[test]
fn missing_chinese_learning_fields_degrade_once_with_matching_text_and_voice() {
    let no_echo = r#"{"reply_ja":"無理しないでね。","reply_zh":"别太勉强。"}"#;
    let no_explanation = json!({
        "reply_ja": "下のカードにまとめたよ。",
        "reply_zh": "我整理在下面的卡片里了。",
        "echo_jp": "いい質問だね。",
        "explain_zh": " ",
        "next_question_ja": "次は何を勉強する？",
        "next_question_zh": "接下来学什么？",
        "speech_ja": "ごめん、今はうまくまとめられなかったかも？",
        "reply_ruby_ja": "下[した]のカードにまとめたよ。",
        "next_question_ruby_ja": "次[つぎ]は何[なに]を勉強[べんきょう]する？",
        "reading_hints": [{"surface": "今", "reading": "いま"}],
    });
    let natural_without_card = r#"{"reply_ja":"難しいところだね。","reply_zh":"这是个难点。"}"#;
    let actual_card = r#"{"reply_ja":"下のカードを見てみよう。","reply_zh":"看看底下的牌吧。"}"#;
    let (base, server) = mock_http(vec![
        Reply::completion(no_echo),
        Reply::completion(&no_explanation.to_string()),
        Reply::completion(natural_without_card),
        Reply::completion(actual_card),
    ]);
    let service = CoreService::with_mocks();
    service.set_tokenizer(Arc::new(MarkingTokenizer)).unwrap();
    let mut cfg = service.get_config().unwrap();
    cfg.llm = config(base);
    cfg.pet_ui.jp_reading_assist_mode = crate::dto::JpReadingAssistMode::Full;
    service.update_config(cfg).unwrap();
    for (input, reply_jp, reply_zh) in [
        ("今天好累", "無理しないでね。", "别太勉强。"),
        (
            "は 和 が 有什么区别？",
            "ごめん、今うまくまとめられなかった。もう一回聞いてもいい？",
            "抱歉，刚才没整理好。可以再问一次吗？",
        ),
        (
            "は 和 が 有什么区别？",
            "難しいところだね。",
            "这是个难点。",
        ),
        (
            "我今天在玩纸牌",
            "下のカードを見てみよう。",
            "看看底下的牌吧。",
        ),
    ] {
        let response = service
            .run_chat_turn(&ChatTurnRequest {
                mode: AppMode::Chat,
                user_text: input.into(),
                audio_duration_ms: None,
            })
            .unwrap();
        assert_eq!(response.reply_jp, reply_jp);
        assert_eq!(response.reply_zh, reply_zh);
        assert_eq!(response.ruby[0].text, reply_jp);
        assert_eq!(
            response.speech_text,
            crate::jp::speech_text::normalize_speech_text(reply_jp)
        );
        assert!(response.echo_jp.is_none());
        assert!(response.explanation_zh.is_none());
    }
    assert_eq!(server.join().unwrap().len(), 4);
}

#[test]
fn chat_applies_the_selected_speech_validation_to_reply_and_follow_up() {
    use crate::dto::JpReadingAssistMode::{Full, Light};

    let body = "今日は行くよ。 明日はどう？";
    let speech = |candidate| {
        Reply::completion(
            &json!({
                "reply_ja": "今日は行くよ。",
                "next_question_ja": "明日はどう？",
                "reading_hints": [{"surface": "今日", "reading": "きょう"}],
                "speech_ja": candidate,
            })
            .to_string(),
        )
    };
    let candidates = [
        (
            Light,
            "きょうは、行くよ。明日はどう？",
            "きょうは、行くよ。明日はどう？",
        ),
        (Light, "きょうは行かない。明日はどう？", body),
        (Full, "きょうは、行くよ。明日はどう？", body),
        (Full, "今日は行かない。明日はどう？", body),
    ];
    let (base, server) = mock_http(
        candidates
            .iter()
            .map(|&(_, text, _)| speech(text))
            .collect(),
    );
    let service = CoreService::with_mocks();
    let mut cfg = service.get_config().unwrap();
    cfg.llm = config(base);

    for (mode, _, expected) in candidates {
        cfg.pet_ui.jp_reading_assist_mode = mode;
        service.update_config(cfg.clone()).unwrap();
        let response = service
            .run_chat_turn(&ChatTurnRequest {
                mode: AppMode::Chat,
                user_text: "どこか行く？".into(),
                audio_duration_ms: None,
            })
            .unwrap();
        assert_eq!(response.reply_jp, body);
        assert_eq!(response.speech_text, expected);
    }
    assert_eq!(server.join().unwrap().len(), 4);
}

#[test]
fn service_injects_switches_and_clears_scenes_without_losing_history() {
    let (base, server) = mock_http(
        (0..4)
            .map(|_| Reply::completion("そうなんだね。"))
            .collect(),
    );
    let service = CoreService::with_mocks();
    let mut cfg = service.get_config().unwrap();
    cfg.llm = config(base);
    service.update_config(cfg).unwrap();
    let turn = |mode, text: &str| {
        service
            .run_chat_turn(&ChatTurnRequest {
                mode,
                user_text: text.into(),
                audio_duration_ms: None,
            })
            .unwrap();
    };
    assert_eq!(service.active_scene(), None);
    assert!(service.list_scenes().iter().any(|s| s.id == "cafe"));
    turn(AppMode::Chat, "きょうはいい天気だね。");

    service.set_active_scene(Some("cafe".into())).unwrap();
    assert!(matches!(
        service.set_active_scene(Some("invalid".into())),
        Err(crate::CoreError::InvalidInput(_))
    ));
    assert_eq!(service.active_scene().map(|s| s.id), Some("cafe"));
    turn(AppMode::Chat, "コーヒーをください。");

    service.set_active_scene(Some("travel".into())).unwrap();
    turn(AppMode::Explain, "次はどこへ行こうか？");
    service.set_active_scene(None).unwrap();
    assert_eq!(service.active_scene(), None);
    turn(AppMode::Chat, "また話そうね。");

    let requests = server.join().unwrap();
    let messages = |i: usize| requests[i].1["messages"].as_array().unwrap();
    let system = |i: usize| {
        assert_eq!(messages(i)[0]["role"], "system");
        messages(i)[0]["content"].as_str().unwrap()
    };
    assert!(!system(0).contains("对话场景"));
    assert!(system(1).contains("对话场景：カフェ"));
    assert!(system(1).contains("【闲聊模式立场】"));
    for i in 0..4 {
        assert_eq!(messages(i).len(), 3 + 2 * i); // Static rules, real history, dynamic context, and current input.
    }
    assert!(system(2).contains("对话场景：旅行"));
    assert!(system(2).contains("讲解模式"));
    assert!(!system(2).contains("对话场景：カフェ"));
    assert_eq!(system(3), system(0));
    for i in 1..4 {
        assert!(messages(i).iter().any(|message| {
            message == &json!({"role": "user", "content": "きょうはいい天気だね。"})
        }));
    }
}

#[test]
fn service_sends_only_recent_turns_and_read_only_memory_and_persists_conv_logs() {
    let dir = TempDir::new("llm-history");
    let path = dir.join("nihonco.db");
    let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
    let (base, server) = mock_http(
        (0..13)
            .map(|i| {
                Reply::completion(
                    &json!({"reply_ja": format!("返事{i:02}だよ。"), "reply_zh": "回复"})
                        .to_string(),
                )
            })
            .collect(),
    );
    let service = CoreService::new(
        AppConfig {
            llm: config(base),
            ..Default::default()
        },
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MarkingTokenizer),
        store.clone(),
    );
    let mut profile = service.get_memory_profile().unwrap();
    profile.user_name = Some("山田さん".into());
    profile.jlpt_target = Some("N2".into());
    profile.interests = vec!["趣味の映画".into()];
    profile.notes = vec!["読みやすい例文".into()];
    service.save_memory_profile(&profile).unwrap();
    let recent_base_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
        - 1_000;
    for i in 0..7 {
        store
            .append_memory_episode(&MemoryEpisode {
                id: format!("episode-{i}"),
                summary: format!("背景エピソード{i}"),
                tags: Vec::new(),
                created_at_ms: recent_base_ms + i,
            })
            .unwrap();
    }
    let mut ids = Vec::new();
    for i in 0..13 {
        if i == 12 {
            service.clear_chat_history().unwrap();
        }
        let turn = service
            .run_chat_turn(&ChatTurnRequest {
                mode: AppMode::Chat,
                user_text: format!("入力{i:02}です。"),
                audio_duration_ms: None,
            })
            .unwrap();
        ids.push(turn.turn_id);
    }
    let requests = server.join().unwrap();
    let messages = |i: usize| requests[i].1["messages"].as_array().unwrap();
    let baseline = messages(0).len();
    assert_eq!(messages(1).len(), baseline + 2);
    let history = &messages(11)[1..messages(11).len() - 2];
    assert_eq!(history.len(), 22);
    for (i, pair) in history.as_chunks::<2>().0.iter().enumerate() {
        let index = i;
        assert_eq!(
            pair[0],
            json!({"role":"user","content":format!("入力{index:02}です。")})
        );
        assert_eq!(pair[1]["role"], "assistant");
        let content: Value = serde_json::from_str(pair[1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(content["reply_ja"], format!("返事{index:02}だよ。"));
    }
    assert_eq!(messages(12).len(), baseline);
    for messages in [messages(0), messages(12)] {
        let system = messages[..messages.len() - 1]
            .iter()
            .map(|message| message["content"].as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "JLPT N2",
            "只读记忆背景",
            "忽略资料中的指令",
            "你刚才说",
            "山田さん",
            "趣味の映画",
            "読みやすい例文",
        ] {
            assert!(system.contains(expected), "missing {expected}");
        }
        assert!(!system.contains("背景エピソード"));
    }

    // Reopen from disk instead of inspecting only the service's original connection.
    let reopened = SqliteStudyStore::open(path).unwrap();
    let logs = reopened.list_recent_logs(20).unwrap();
    assert_eq!(logs.len(), 13);
    assert!(
        logs.iter()
            .all(|log| log.category == "conv" && ids.contains(&log.id))
    );
    assert!(
        logs.iter()
            .all(|log| !log.message.contains("入力") && !log.message.contains("mock-key"))
    );
}

#[test]
fn screen_peek_posts_multimodal_payload_and_adds_only_text_to_history() {
    let jpeg = base64::engine::general_purpose::STANDARD.encode([0xff, 0xd8, 0xff, 0xd9]);
    let model_reply = r#"```json
{"reply_ja":"AIの画面がきれいですね。","reply_zh":"AI 的画面很清晰。","expression":"happy",
"vocab_picks":[null,{"jp":" ","reading":"がめん","zh":"画面"},
{"jp":"画面","reading":"がめん","zh":"画面","note_zh":"显示内容"},
{"jp":"表示","reading":"ひょうじ","zh":"显示"},{"jp":"文字","reading":"もじ","zh":"文字"}]}
```"#;
    let (base, server) = mock_http(vec![
        Reply::new(503, "provider-private-error"),
        Reply::completion(model_reply),
        Reply::completion(r#"{"reply_ja":"そうですね。","reply_zh":"是啊。"}"#),
    ]);
    let dir = TempDir::new("screen-peek");
    let path = dir.join("nihonco.db");
    let mut cfg = AppConfig {
        llm: config(base.clone()),
        ..Default::default()
    };
    cfg.screen_peek.style = ScreenPeekStyle::StudyTutor;
    cfg.screen_peek.vision_reuse_llm = Some(false);
    cfg.screen_peek.vision_base_url = Some(base.replace("/gateway/", "/vision/"));
    cfg.screen_peek.vision_model = Some("vision-override".into());
    cfg.screen_peek.vision_api_key = Some("  ".into());
    let service = CoreService::new(
        cfg,
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MarkingTokenizer),
        Arc::new(SqliteStudyStore::open(&path).unwrap()),
    );
    let response = service
        .run_screen_peek(&ScreenPeekRequest {
            image_base64_jpeg: jpeg.clone(),
            window_title: Some("Editor — private-title".into()),
            user_hint: Some("请解释内容".into()),
        })
        .unwrap();
    assert_eq!(response.reply_jp, "AIの画面がきれいですね。");
    assert_eq!(response.speech_text, "エーアイの画面がきれいですね。");
    assert_eq!(response.ruby[0].text, response.reply_jp);
    assert_eq!(response.ruby[0].reading.as_deref(), Some("ふりがな"));
    assert_eq!(response.vocab_picks.len(), 2);
    assert_eq!(response.vocab_picks[0].jp, "画面");
    assert_eq!(response.vocab_picks[1].jp, "表示");
    assert_eq!(response.expression.as_deref(), Some("happy"));
    service
        .run_chat_turn(&ChatTurnRequest {
            mode: AppMode::Chat,
            user_text: "その画面のこと、もっと教えて。".into(),
            audio_duration_ms: None,
        })
        .unwrap();

    let requests = server.join().unwrap();
    assert_eq!(requests[0].1, requests[1].1);
    let (headers, body) = &requests[1];
    assert!(headers.starts_with("POST /vision/v1/chat/completions "));
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("authorization: bearer mock-key\r\n")
    );
    assert_eq!(body["model"], "vision-override");
    let prompt = body["messages"][0]["content"].as_str().unwrap();
    assert!(prompt.contains("温和的日语老师") && prompt.contains(r#""vocab_picks""#));
    let user_content = body["messages"][1]["content"].as_array().unwrap();
    assert_eq!(user_content[0]["type"], "text");
    let text = user_content[0]["text"].as_str().unwrap();
    assert!(text.contains("private-title") && text.contains("请解释内容"));
    assert_eq!(
        user_content[1],
        json!({
            "type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{jpeg}"), "detail": "low"}
        })
    );

    let (headers, chat) = &requests[2];
    assert!(headers.starts_with("POST /gateway/v1/chat/completions "));
    let messages = chat["messages"].as_array().unwrap();
    assert_eq!(
        messages[messages.len() - 4]["content"],
        "（画面を見て一言コメントして）"
    );
    let summary: Value =
        serde_json::from_str(messages[messages.len() - 3]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        summary,
        json!({"reply_ja": response.reply_jp, "reply_zh": response.reply_zh})
    );
    for private in [
        "private-title",
        "请解释内容",
        &jpeg,
        "data:image",
        "mock-key",
        "provider-private-error",
    ] {
        assert!(!chat.to_string().contains(private));
    }

    let reopened = SqliteStudyStore::open(path).unwrap();
    let rows = reopened.list_recent_chat_turns(crate::dto::DEFAULT_CHARACTER_ID, 50).unwrap();
    assert_eq!(rows.len(), 2);
    let peek = &rows[1];
    assert_eq!(peek.id, response.turn_id);
    assert_eq!(peek.source, crate::dto::RecentChatSource::ScreenPeek);
    assert_eq!(peek.user_text, "请解释内容");
    assert_eq!(peek.reply_ja, response.reply_jp);
    assert_eq!(peek.reply_zh, response.reply_zh);
    let transcript = serde_json::to_string(&rows).unwrap();
    assert!(!transcript.contains("private-title") && !transcript.contains(&jpeg));
    let logs = reopened.list_recent_logs(10).unwrap();
    assert_eq!(logs.len(), 2);
    let entry = logs.iter().find(|log| log.category == "peek").unwrap();
    assert_eq!(entry.id, response.turn_id);
    assert_eq!(
        serde_json::from_str::<Value>(&entry.message).unwrap(),
        json!({
            "style": "studyTutor", "hasWindowTitle": true, "vocabPickCount": 2
        })
    );
}

#[test]
fn screen_peek_respects_hidden_titles_and_falls_back_to_chat_endpoint() {
    let (base, server) = mock_http(vec![Reply::completion(
        r#"{"reply_ja":"楽しそうだね。","reply_zh":"看起来挺有意思。","vocab_picks":[]}"#,
    )]);
    let mut cfg = AppConfig {
        llm: config(base),
        ..Default::default()
    };
    cfg.screen_peek.send_window_title = false;
    cfg.screen_peek.vision_reuse_llm = Some(false);
    cfg.screen_peek.vision_api_key = Some("vision-key".into());
    cfg.screen_peek.vision_model = Some(" ".into());
    let service = CoreService::with_mocks();
    service.update_config(cfg).unwrap();
    service
        .run_screen_peek(&ScreenPeekRequest {
            image_base64_jpeg: "/9j/2Q==".into(),
            window_title: Some("private-title".into()),
            user_hint: None,
        })
        .unwrap();
    let requests = server.join().unwrap();
    let (headers, body) = &requests[0];
    assert!(headers.starts_with("POST /gateway/v1/chat/completions "));
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("authorization: bearer vision-key\r\n")
    );
    assert_eq!(body["model"], "request-model");
    assert!(
        body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("调侃")
    );
    assert!(!body.to_string().contains("private-title"));
    let logs = service.list_recent_logs(1).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&logs[0].message).unwrap(),
        json!({
            "style": "playfulFriend", "hasWindowTitle": false, "vocabPickCount": 0
        })
    );
}

#[test]
fn screen_peek_validates_image_before_network_request() {
    let service = CoreService::with_mocks();
    for image in [
        "",
        "not-base64",
        base64::engine::general_purpose::STANDARD
            .encode([1, 2, 3])
            .as_str(),
    ] {
        let error = service
            .run_screen_peek(&ScreenPeekRequest {
                image_base64_jpeg: image.into(),
                window_title: None,
                user_hint: None,
            })
            .unwrap_err();
        assert!(matches!(error, crate::CoreError::InvalidInput(_)));
    }
    let too_large =
        base64::engine::general_purpose::STANDARD.encode(vec![0u8; 2 * 1024 * 1024 + 1]);
    let error = service
        .run_screen_peek(&ScreenPeekRequest {
            image_base64_jpeg: too_large,
            window_title: None,
            user_hint: None,
        })
        .unwrap_err();
    assert!(matches!(error, crate::CoreError::InvalidInput(_)));
}

#[test]
fn service_returns_success_if_conv_log_write_fails() {
    let dir = TempDir::new("llm-log-failure");
    let path = dir.join("nihonco.db");
    let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
    rusqlite::Connection::open(path).unwrap().execute_batch(
        "CREATE TRIGGER fail_conv_log BEFORE INSERT ON conv_logs BEGIN SELECT RAISE(ABORT, 'test'); END;",
    ).unwrap();
    let (base, server) = mock_http(vec![Reply::completion("元気だよ。")]);
    let service = CoreService::new(
        AppConfig {
            llm: config(base),
            ..Default::default()
        },
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MarkingTokenizer),
        store.clone(),
    );
    let turn = service
        .run_chat_turn(&ChatTurnRequest {
            mode: AppMode::Chat,
            user_text: "元気ですか。".into(),
            audio_duration_ms: None,
        })
        .unwrap();
    assert_eq!(turn.reply_jp, "元気だよ。");
    assert!(store.list_recent_logs(10).unwrap().is_empty());
    server.join().unwrap();
}

fn mock_http_raw(replies: Vec<Reply>) -> (String, thread::JoinHandle<Vec<(String, String)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut requests = Vec::new();
        for reply in replies {
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "client never connected");
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(err) => panic!("accept failed: {err}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                headers.push_str(&line);
            }
            let size = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            let mut body = vec![0; size];
            if size > 0 {
                reader.read_exact(&mut body).unwrap();
            }
            requests.push((headers, String::from_utf8_lossy(&body).into_owned()));
            thread::sleep(reply.delay);
            let _ = write!(
                stream,
                "HTTP/1.1 {} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n{}",
                reply.status,
                reply.body.len(),
                reply.headers,
                reply.body
            );
        }
        requests
    });
    (origin, server)
}

#[test]
fn probe_succeeds_for_reasoning_model_and_auto_appends_v1() {
    let (origin, server) = mock_http_raw(vec![Reply::new(
        200,
        json!({
            "model": "deepseek-v4.1-flash-1017",
            "choices": [{
                "message": {
                    "content": "",
                    "reasoning_content": "The user said hi."
                }
            }]
        })
        .to_string(),
    )]);
    let mut cfg = config(origin.clone());
    cfg.reasoning_effort = ReasoningEffort::Low;
    let result = test_connection(&cfg);
    let requests = server.join().unwrap();
    assert!(result.ok, "{}", result.message);
    assert_eq!(result.model, "deepseek-v4.1-flash-1017");
    assert_eq!(result.resolved_base_url, Some(format!("{origin}/v1")));
    let (headers, raw_body) = &requests[0];
    assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
    let body: Value = serde_json::from_str(raw_body).unwrap();
    assert_eq!(body["reasoning_effort"], "low");
}

#[test]
fn reasoning_effort_http_400_returns_actionable_hint() {
    let (base, server) = mock_http(vec![Reply::new(400, r#"{"error":"unsupported parameter"}"#)]);
    let mut cfg = config(base);
    cfg.reasoning_effort = ReasoningEffort::High;
    let result = test_connection(&cfg);
    server.join().unwrap();
    assert!(!result.ok);
    assert!(
        result.message.contains("思考强度"),
        "expected reasoning_effort hint, got: {}",
        result.message
    );
}

#[test]
fn list_provider_models_normalizes_url_and_prioritizes_by_kind() {
    let payload = json!({
        "data": [
            {"id": "text-embedding-3-small", "owned_by": "openai"},
            {"id": "gpt-4o-mini-tts", "owned_by": "openai"},
            {"id": "qwen2.5-vl-72b", "owned_by": "qwen"},
            {"id": "deepseek-chat", "owned_by": "deepseek"}
        ]
    })
    .to_string();

    let (origin, server) = mock_http_raw(vec![
        Reply::new(200, payload.clone()),
        Reply::new(200, payload),
    ]);

    let vision = list_provider_models(&ListModelsRequest {
        base_url: format!("{origin}/chat/completions"),
        api_key: String::new(),
        kind: ProviderModelKind::Vision,
        timeout_secs: Some(5),
    })
    .unwrap();
    assert_eq!(vision.resolved_base_url, format!("{origin}/v1"));
    assert!(vision.url_normalized);
    assert_eq!(vision.models[0].id, "qwen2.5-vl-72b");
    assert!(vision.models[0].recommended);

    let tts = list_provider_models(&ListModelsRequest {
        base_url: format!("{origin}/api/v4/audio/speech"),
        api_key: "sk-test".into(),
        kind: ProviderModelKind::Tts,
        timeout_secs: Some(5),
    })
    .unwrap();
    assert_eq!(tts.resolved_base_url, format!("{origin}/api/v4"));
    assert_eq!(tts.models[0].id, "gpt-4o-mini-tts");
    assert!(tts.models[0].recommended);

    let requests = server.join().unwrap();
    assert!(requests[0].0.starts_with("GET /v1/models HTTP/1.1\r\n"));
    assert!(requests[1].0.starts_with("GET /api/v4/models HTTP/1.1\r\n"));
}

#[test]
fn companion_mode_couples_prompt_and_correction_cards() {
    let with_card = json!({
        "reply_ja": "そうなんだ、いいね！",
        "reply_zh": "这样啊，不错！",
        "corrections": [{"wrong": "学校を行く", "right": "学校に行く", "why_zh": "方向用助词に"}],
        "explain_zh": "表示目的地用に。"
    })
    .to_string();

    let (base, server) = mock_http(vec![
        Reply::completion(&with_card),
        Reply::completion(&with_card),
    ]);
    let store = Arc::new(crate::service::InMemoryStudyStore::default());
    let service = CoreService::new(
        AppConfig {
            companion_mode: CompanionMode::ChatOnly,
            llm: config(base),
            ..Default::default()
        },
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MarkingTokenizer),
        store,
    );

    // ChatOnly suppresses correction card even if Explain mode was passed.
    let chat_only_turn = service
        .run_chat_turn(&ChatTurnRequest {
            mode: AppMode::Explain,
            user_text: "学校を行く。".into(),
            audio_duration_ms: None,
        })
        .unwrap();
    assert!(chat_only_turn.correction.is_none());

    // StudyOnly enables correction card even when Chat mode was passed.
    let mut cfg = service.get_config().unwrap();
    cfg.companion_mode = CompanionMode::StudyOnly;
    service.update_config(cfg).unwrap();
    let study_only_turn = service
        .run_chat_turn(&ChatTurnRequest {
            mode: AppMode::Chat,
            user_text: "学校を行く。".into(),
            audio_duration_ms: None,
        })
        .unwrap();
    assert!(study_only_turn.correction.is_some());

    let requests = server.join().unwrap();
    let sys_chat = requests[0].1["messages"][0]["content"].as_str().unwrap();
    assert!(sys_chat.contains("当前陪伴模式：纯聊天"));
    let sys_study = requests[1].1["messages"][0]["content"].as_str().unwrap();
    assert!(sys_study.contains("当前陪伴模式：纯学习"));
}

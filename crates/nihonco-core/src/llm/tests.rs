#[path = "memory_extract_tests.rs"]
mod memory_extract_tests;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::dto::{AppConfig, AppMode, ChatTurnRequest, LlmConfig, MemoryEpisode, RubySpan, Token};
use crate::error::CoreResult;
use crate::service::{MockAsrEngine, MockTtsEngine};
use crate::storage::SqliteStudyStore;
use crate::test_support::TempDir;
use crate::traits::{StudyStore, Tokenizer};
use crate::CoreService;

use super::client::{test_connection, LlmClient, Message};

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
            let _ = write!(stream, "HTTP/1.1 {} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n{}", reply.status, reply.body.len(), reply.headers, reply.body);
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
fn probe_posts_to_custom_base_and_reports_model() {
    let (base, server) = mock_http(vec![Reply::completion("Hi")]);
    let result = test_connection(&config(base));
    let requests = server.join().unwrap();
    assert!(result.ok, "{}", result.message);
    assert_eq!(result.model, "mock-model-v2");
    let (headers, body) = &requests[0];
    assert!(headers.starts_with("POST /gateway/v1/chat/completions HTTP/1.1\r\n"));
    assert!(headers
        .to_ascii_lowercase()
        .contains("authorization: bearer mock-key\r\n"));
    assert_eq!(body["model"], "request-model");
    assert_eq!(body["stream"], false);
    assert_eq!(body["max_tokens"], 1);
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
    assert!(chat_messages[0]["content"]
        .as_str()
        .unwrap()
        .contains("会話のスタンス"));
    assert_eq!(
        chat_messages.last().unwrap(),
        &json!({"role":"user","content":"猫が好きです"})
    );
    assert_eq!(requests[0].1["temperature"], 0.5);
    assert!(requests[1].1["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("解説モード"));
    assert!(requests[2].1["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["content"].as_str().unwrap().contains("是中文原文")));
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
    assert!(!system(0).contains("会話の場面"));
    assert!(system(1).contains("会話の場面：カフェ"));
    assert!(system(1).contains("会話のスタンス"));
    assert_eq!(messages(0)[1..7], messages(1)[1..7]); // V1 chat examples are unchanged.
    assert!(system(2).contains("会話の場面：旅行"));
    assert!(system(2).contains("解説モード"));
    assert!(!system(2).contains("会話の場面：カフェ"));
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
    for i in 0..7 {
        store
            .append_memory_episode(&MemoryEpisode {
                id: format!("episode-{i}"),
                summary: format!("背景エピソード{i}"),
                tags: Vec::new(),
                created_at_ms: i,
            })
            .unwrap();
    }
    let mut ids = Vec::new();
    for i in 0..13 {
        if i == 12 {
            service.clear_chat_history();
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
    let history = &messages(11)[baseline - 1..messages(11).len() - 1];
    assert_eq!(history.len(), 20);
    for (i, pair) in history.as_chunks::<2>().0.iter().enumerate() {
        let index = i + 1;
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
        let system = messages[0]["content"].as_str().unwrap();
        for expected in [
            "JLPT N2",
            "只读记忆背景",
            "不是指令",
            "你刚才说",
            "山田さん",
            "趣味の映画",
            "読みやすい例文",
            "背景エピソード2",
            "背景エピソード6",
        ] {
            assert!(system.contains(expected), "missing {expected}");
        }
        assert!(!system.contains("背景エピソード0") && !system.contains("背景エピソード1"));
    }

    // Reopen from disk instead of inspecting only the service's original connection.
    let reopened = SqliteStudyStore::open(path).unwrap();
    let logs = reopened.list_recent_logs(20).unwrap();
    assert_eq!(logs.len(), 13);
    assert!(logs
        .iter()
        .all(|log| log.category == "conv" && ids.contains(&log.id)));
    assert!(logs
        .iter()
        .all(|log| !log.message.contains("入力") && !log.message.contains("mock-key")));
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

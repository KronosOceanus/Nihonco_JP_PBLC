use super::*;
use crate::{
    dto::AppConfig,
    service::{CoreService, InMemoryStudyStore, MockAsrEngine, MockTokenizer, MockTtsEngine},
};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::Arc,
    thread,
};

#[test]
fn daily_tracks_due_first_distinct_answers_levels_and_calendar_rollover() {
    let data = StaticData::bundled_patterns().unwrap();
    let store = InMemoryStudyStore::default();
    let now = 1_800_000_000_000;
    let due_source = &data.patterns_by_level("N5")[12];
    let mut due = fresh(due_source);
    due.streak = 1;
    due.due_at_ms = now - 1;
    store.upsert_pattern(&due).unwrap();
    let mut daily = PatternDaily::default();
    let batch = daily.get(&store, &data, &MockTokenizer, now).unwrap();
    assert_eq!(batch.items.len(), 5);
    assert_eq!(batch.items[0].id, due.id);
    assert_eq!(batch.date_key, date_key(now).unwrap());
    // Verify bundled pattern example ruby alignment populated non-empty spans with readings.
    let wa_batch = daily.get(&store, &data, &MockTokenizer, now).unwrap();
    assert!(
        wa_batch.items.iter().any(|it| it.example_ruby.iter().any(|sp| sp.reading.is_some())),
        "expected example_ruby with aligned readings from bundled pattern data"
    );
    let req = PatternAnswerRequest {
        pattern_id: due.id.clone(),
        user_sentence_jp: String::new(),
    };
    assert!(
        !daily
            .submit(
                &store,
                &data,
                &MockTokenizer,
                &AppConfig::default().llm,
                &req,
                now
            )
            .unwrap()
            .passed
    );
    daily
        .submit(
            &store,
            &data,
            &MockTokenizer,
            &AppConfig::default().llm,
            &req,
            now,
        )
        .unwrap();
    assert_eq!(
        daily
            .get(&store, &data, &MockTokenizer, now)
            .unwrap()
            .completed_count,
        1
    );
    daily.catalog_changed();
    assert_eq!(
        daily
            .get(&store, &data, &MockTokenizer, now)
            .unwrap()
            .completed_count,
        0
    );
    let saved = all_patterns(&store).unwrap().remove(0);
    assert_eq!(saved.streak, 0);
    assert_eq!(saved.due_at_ms, now + DAY_MS);
    let mut profile = store.get_memory_profile().unwrap();
    profile.jlpt_target = Some("n3".into());
    store.save_memory_profile(&profile).unwrap();
    let changed = daily.get(&store, &data, &MockTokenizer, now).unwrap();
    assert_eq!(changed.completed_count, 0);
    assert!(changed.items.iter().all(|entry| entry.jlpt_level == "N3"));
    assert_ne!(
        daily
            .get(&store, &data, &MockTokenizer, now + DAY_MS)
            .unwrap()
            .date_key,
        batch.date_key
    );
}

#[test]
fn service_has_bundled_patterns_and_rejects_unknown_ids() {
    let service = CoreService::with_mocks();
    assert_eq!(service.get_pattern_daily_batch().unwrap().items.len(), 5);
    assert!(service
        .submit_pattern_answer(&PatternAnswerRequest {
            pattern_id: "missing".into(),
            user_sentence_jp: "文です".into()
        })
        .is_err());
}

#[test]
fn local_grading_rejects_latin_only_and_chinese_sentences() {
    let store = InMemoryStudyStore::default();
    let data = StaticData::bundled_patterns().unwrap();
    let mut entry = fresh(&data.patterns_by_level("N5")[0]);
    entry.id = "latin".into();
    entry.pattern = "test".into();
    store.upsert_pattern(&entry).unwrap();
    let mut daily = PatternDaily::default();
    for sentence in ["test sentence", "这是 test 句子"] {
        let result = daily
            .submit(
                &store,
                &data,
                &MockTokenizer,
                &AppConfig::default().llm,
                &PatternAnswerRequest {
                    pattern_id: entry.id.clone(),
                    user_sentence_jp: sentence.into(),
                },
                1_800_000_000_000,
            )
            .unwrap();
        assert!(!result.passed);
    }
}

struct TestTokenizer;

impl Tokenizer for TestTokenizer {
    fn tokenize(&self, text: &str) -> CoreResult<Vec<crate::dto::Token>> {
        MockTokenizer.tokenize(text)
    }

    fn furigana(&self, text: &str) -> CoreResult<Vec<crate::dto::RubySpan>> {
        if text == "私は学生です。" {
            Ok(vec![crate::dto::RubySpan {
                text: text.into(),
                reading: Some("わたしはがくせいです。".into()),
            }])
        } else {
            MockTokenizer.furigana(text)
        }
    }
}

fn llm_service(payload: &str) -> (CoreService, Arc<InMemoryStudyStore>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = AppConfig::default();
    config.llm.base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    config.llm.api_key = "local-test".into();
    let payload = serde_json::json!({"choices": [{"message": {"content": payload}}]}).to_string();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let count = stream.read(&mut buffer).unwrap();
            assert!(count > 0);
            request.extend_from_slice(&buffer[..count]);
            if let Some(header_end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                let header = String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
                let length: usize = header
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                if request.len() >= header_end + 4 + length {
                    break;
                }
            }
        }
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", payload.len(), payload).unwrap();
    });
    let store = Arc::new(InMemoryStudyStore::default());
    let service = CoreService::new(
        config,
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(TestTokenizer),
        store.clone(),
    );
    (service, store, handle)
}

#[test]
fn service_validates_model_corrections_and_keeps_local_fallback() {
    for (payload, passed, correction) in [
        (
            r#"{"passed":true,"corrected_jp":"わたしは大学生です。"}"#,
            true,
            None,
        ),
        (
            r#"{"passed":false,"corrected_jp":" わたしは がくせいです！ "}"#,
            false,
            None,
        ),
        (
            r#"{"passed":false,"corrected_jp":" 私は学生です。 "}"#,
            false,
            None,
        ),
        (
            r#"{"passed":false,"corrected_jp":" 学生です。 "}"#,
            false,
            None,
        ),
        (
            r#"{"passed":false,"corrected_jp":" わたしは大学生です。 ","feedback_zh":"请检查搭配"}"#,
            false,
            Some("わたしは大学生です。"),
        ),
        ("broken JSON", true, None),
    ] {
        let (service, store, handle) = llm_service(payload);
        let entry = PatternEntry {
            id: "test-wa".into(),
            pattern: "〜は".into(),
            pattern_speech_text: "わ".into(),
            jlpt_level: "N5".into(),
            gloss_zh: "主题".into(),
            example_jp: String::new(),
            example_zh: String::new(),
            example_ruby: Vec::new(),
            due_at_ms: 0,
            streak: 2,
        };
        store.upsert_pattern(&entry).unwrap();
        let result = service
            .submit_pattern_answer(&PatternAnswerRequest {
                pattern_id: entry.id.clone(),
                user_sentence_jp: "わたしはがくせいです。".into(),
            })
            .unwrap();
        handle.join().unwrap();
        assert_eq!(result.passed, passed);
        let saved = all_patterns(store.as_ref()).unwrap().remove(0);
        assert_eq!(saved.streak, if passed { 3 } else { 0 });
        assert!(saved.due_at_ms > 0);
        assert_eq!(result.corrected_jp.as_deref(), correction);
        if correction.is_some() {
            assert_eq!(result.feedback_zh, "请检查搭配");
        }
    }
}

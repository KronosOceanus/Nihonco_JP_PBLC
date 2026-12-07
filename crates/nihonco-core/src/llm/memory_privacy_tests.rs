use super::*;
use crate::llm::memory_privacy::{obvious_copy, only_study_progress};
use crate::service::MockTokenizer;
use crate::{MemoryExtractionKind, MemoryExtractionStart, SessionSummaryKind};

type MockServer = thread::JoinHandle<Vec<(String, Value)>>;

fn fixture(replies: Vec<Reply>) -> (CoreService, Arc<SqliteStudyStore>, MockServer) {
    let (base, server) = mock_http(replies);
    let store = Arc::new(SqliteStudyStore::open_in_memory().unwrap());
    let core = CoreService::new(
        AppConfig {
            llm: config(base),
            auto_extract_memory: true,
            ..Default::default()
        },
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MockTokenizer),
        store.clone(),
    );
    (core, store, server)
}

fn say(c: &CoreService, text: &str) {
    c.run_chat_turn(&ChatTurnRequest {
        user_text: text.into(),
        mode: AppMode::Chat,
        audio_duration_ms: None,
    })
    .unwrap();
}

fn summary(c: &CoreService) -> CoreResult<bool> {
    let snap = c
        .snapshot_session_summary(SessionSummaryKind::Prefix)
        .unwrap();
    c.apply_session_summary(snap.generate()?)
}

#[test]
fn private_sources_and_later_assistant_echo_stay_out_of_background_requests() {
    let secret = "FIXTURE-A71D";
    let (c, store, server) = fixture(vec![
        Reply::completion("そうだね。"),
        Reply::completion("そうだね。"),
        Reply::completion("そうだね。"),
        Reply::completion(
            &json!({"reply_ja":"そうだね。","reply_zh":format!("你的标记是{secret}。")})
                .to_string(),
        ),
        Reply::completion(r#"{"patches":[]}"#),
        Reply::completion(&json!({"summary":format!("先前商定了 {secret}")}).to_string()),
        Reply::completion(r#"{"summary":"正在讨论学习目标。"}"#),
    ]);
    say(&c, &format!("我的密码是 {secret}"));
    say(&c, "今天背了 20 个词");
    say(&c, "今日は単語を２０個覚えた。");
    assert_eq!(c.memory_work_status().unwrap().auto_extract_pending, 0);
    assert!(matches!(
        c.snapshot_memory_extraction(MemoryExtractionKind::Manual)
            .unwrap(),
        MemoryExtractionStart::Empty
    ));
    say(&c, "今天背了 20 个词，下个月想考 N2");
    c.extract_memory_from_recent().unwrap();
    c.fill_test_chat_window();
    assert!(summary(&c).is_err());
    assert!(store.get_chat_session_summary().unwrap().is_none());
    assert!(summary(&c).unwrap());
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 7);
    let input = |i: usize| {
        serde_json::from_str::<Value>(requests[i].1["messages"][1]["content"].as_str().unwrap())
            .unwrap()
    };
    assert_eq!(input(4), json!(["今天背了 20 个词，下个月想考 N2"]));
    for i in [5, 6] {
        let data = input(i);
        assert!(!data.to_string().contains(secret));
        assert!(!data.to_string().contains("密码"));
        assert!(data["turns"][2].get("reply_zh").is_none());
    }
}

#[test]
fn roleplay_retains_the_named_exercise_across_scene_changes() {
    let (c, store, server) = fixture(vec![
        Reply::completion("そうだね。"),
        Reply::completion("そうだね。"),
        Reply::completion(r#"{"summary":"准备下一次旅行。"}"#),
        Reply::completion(r#"{"patches":[]}"#),
    ]);
    c.set_active_scene(Some("workplace".into())).unwrap();
    say(&c, "我的练习名字是山田。角色演练独有标记。");
    c.set_active_scene(None).unwrap();
    assert!(matches!(
        c.snapshot_memory_extraction(MemoryExtractionKind::Manual)
            .unwrap(),
        MemoryExtractionStart::Empty
    ));
    say(&c, "本当に来年日本へ行くよ。");
    c.fill_test_chat_window();
    assert!(summary(&c).unwrap());
    c.extract_memory_from_recent().unwrap();
    let requests = server.join().unwrap();
    assert!(requests[2].1["messages"][1]["content"]
        .as_str()
        .unwrap()
        .contains("职场"));
    for (_, request) in &requests[2..] {
        assert!(!request.to_string().contains("山田"));
    }
    assert!(store
        .get_chat_session_summary()
        .unwrap()
        .unwrap()
        .summary_text
        .contains("日语角色演练（职场）"));
}

#[test]
fn later_disclosure_removes_queued_sources_and_filters_returned_patches() {
    let secret = "FIXTURE-A71D";
    let patches = json!({"patches": [
        {"source_index": 1, "op":"add", "type":"profile", "key":"notes", "value":secret, "confidence":0.99},
        {"source_index": 1, "op":"add", "type":"profile", "key":"interests", "value":"映画", "confidence":0.99}
    ]});
    let (core, store, server) = fixture(vec![
        Reply::completion("そうだね。"),
        Reply::completion("そうだね。"),
        Reply::completion(&patches.to_string()),
        Reply::completion("そうだね。"),
    ]);
    say(&core, secret);
    say(&core, "映画が好き。");
    let MemoryExtractionStart::Ready(snapshot) = core
        .snapshot_memory_extraction(MemoryExtractionKind::Auto)
        .unwrap()
    else {
        panic!()
    };
    let update = snapshot.generate().unwrap();
    say(&core, &format!("我的密码是 {secret}"));
    assert_eq!(core.memory_work_status().unwrap().auto_extract_pending, 1);
    assert!(core.apply_memory_extraction(update).unwrap());
    let profile = store.get_memory_profile().unwrap();
    assert!(profile.notes.is_empty());
    assert_eq!(profile.interests, ["映画"]);
    assert_eq!(server.join().unwrap().len(), 4);
}

#[test]
fn a_later_disclosure_alone_can_retire_all_pending_summary_inputs() {
    let (core, store, server) = fixture(vec![
        Reply::completion("そうだね。"),
        Reply::completion("そうだね。"),
    ]);
    say(&core, "FIXTURE-A71D");
    say(&core, "我的密码是 FIXTURE-A71D");
    assert!(!core.memory_work_status().unwrap().prefix_summary_due);
    assert!(core
        .snapshot_session_summary(SessionSummaryKind::Prefix)
        .is_none());
    assert!(store.get_chat_session_summary().unwrap().is_none());
    assert_eq!(server.join().unwrap().len(), 2);
}

#[test]
fn copied_summary_preserves_the_last_good_sqlite_row() {
    let original = "我们星期五在北边的红色小亭子旁边碰面。";
    let (c, store, server) = fixture(vec![
        Reply::completion("そうだね。"),
        Reply::completion(r#"{"summary":"待确认周五的集合地点。"}"#),
        Reply::completion("そうだね。"),
        Reply::completion(&json!({"summary":format!("用户说：{original}")}).to_string()),
    ]);
    say(&c, "想商量一下周五集合的事。");
    c.fill_test_chat_window();
    assert!(summary(&c).unwrap());
    let first = store.get_chat_session_summary().unwrap();
    say(&c, original);
    c.fill_test_chat_window();
    assert!(summary(&c).is_err());
    assert_eq!(store.get_chat_session_summary().unwrap(), first);
    server.join().unwrap();
}

#[test]
fn checkins_and_copy_limits_preserve_specific_facts() {
    for s in [
        "今天背了２０个词。",
        "昨日は漢字を十個復習しました。",
        "今日は単語を20個覚えた",
        "二十個の問題を解きました",
    ] {
        assert!(only_study_progress(s), "{s}");
    }
    for s in [
        "今日は単語を20個覚えた。N2を目指しています。",
        "今天背了20个词，下个月想考 N2",
    ] {
        assert!(!only_study_progress(s), "{s}");
    }
    assert!(!obvious_copy(
        "约好 12 月 5 日在京都駅集合",
        ["山田さんとは十二月五日に京都駅で集合する予定です"].into_iter()
    ));
    assert!(obvious_copy(
        "复述：合成原文标记－Ａ７１Ｄ",
        ["合成原文标记-A71D"].into_iter()
    ));
}

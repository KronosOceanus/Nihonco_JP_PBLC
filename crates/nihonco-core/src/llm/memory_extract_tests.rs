#[path = "memory_edit_priority_tests.rs"]
mod memory_edit_priority_tests;

use std::sync::mpsc;

use super::*;
use crate::service::MockTokenizer;
use crate::{MemoryExtractionKind, MemoryExtractionSnapshot, MemoryExtractionStart};

fn service(base: String) -> (Arc<CoreService>, Arc<SqliteStudyStore>) {
    let store = Arc::new(SqliteStudyStore::open_in_memory().unwrap());
    (service_with_store(base, store.clone()), store)
}

fn service_with_store(base: String, store: Arc<SqliteStudyStore>) -> Arc<CoreService> {
    Arc::new(CoreService::new(
        AppConfig {
            llm: config(base),
            ..Default::default()
        },
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MockTokenizer),
        store,
    ))
}

fn chat(core: &CoreService, mode: AppMode, text: &str) {
    core.run_chat_turn(&ChatTurnRequest {
        mode,
        user_text: text.to_owned(),
        audio_duration_ms: None,
    })
    .unwrap();
}

fn extracted_input(request: &Value) -> Value {
    let messages = request["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[1]["role"], "user");
    serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap()
}

fn patches_one() -> Reply {
    Reply::completion(
        r#"{"patches":[
        {"op":"update","type":"profile","key":"level","value":"27岁","confidence":0.99},
        {"op":"add","type":"profile","key":"notes","value":"密码123","confidence":0.99},
        {"op":"add","type":"episode","data":{"summary":"  "},"confidence":0.99},
        {"op":"add","type":"profile","key":"notes","value":"不确定","confidence":0.69},
        {"source_index":0,"op":"add","type":"profile","key":"interests","value":"  映画  ","confidence":0.7},
        {"source_index":0,"op":"add","type":"episode","data":{"summary":"友達と映画を見た。","tags":["映画","映画！","映画鑑賞"]},"confidence":0.9},
        {"op":"add","type":"profile","key":"notes","value":"超过两条","confidence":1}
    ]}"#,
    )
}

fn patches_two() -> Reply {
    Reply::completion(
        r#"{"patches":[
        {"source_index":0,"op":"add","type":"profile","key":"notes","value":"短く話すのが好き","confidence":0.9},
        {"op":"update","type":"profile","key":"jlptTarget","value":" n3 ","confidence":0.9}
    ]}"#,
    )
}

#[test]
fn only_recent_user_turns_are_sent_and_merges_are_idempotent() {
    let chat_reply = || Reply::completion("これはアシスタントだけの返事です。");
    let mut replies: Vec<_> = (0..8).map(|_| chat_reply()).collect();
    for (index, patch) in [patches_one, patches_two, patches_one, patches_two]
        .into_iter()
        .enumerate()
    {
        if index > 0 {
            replies.push(chat_reply());
        }
        replies.push(patch());
    }
    let (base, server) = mock_http(replies);
    let (core, store) = service(base);
    let mut seeded = store.get_memory_profile().unwrap();
    seeded.jlpt_target = Some("N4".into());
    core.save_memory_profile(&seeded).unwrap();

    core.extract_memory_from_recent().unwrap(); // Empty history must not call the provider.
    for n in 0..7 {
        chat(&core, AppMode::Chat, &format!("会話ユーザー {n} の発言"));
    }
    chat(&core, AppMode::Explain, "解説ユーザーの発言");
    core.extract_memory_from_recent().unwrap();
    core.extract_memory_from_recent().unwrap(); // Processed history is not sent again.
    let profile = store.get_memory_profile().unwrap();
    assert_eq!(profile.interests, ["映画"]);
    assert_eq!(profile.jlpt_target.as_deref(), Some("N4"));
    assert!(profile.notes.is_empty());
    let episodes = store.list_memory_episodes(5).unwrap();
    assert_eq!(episodes.len(), 1);
    assert_eq!(episodes[0].summary, "友達と映画を見た。");
    assert_eq!(episodes[0].tags, ["映画", "映画鑑賞"]);

    for _ in 0..3 {
        chat(&core, AppMode::Chat, "JLPT N3を目指しています。");
        core.extract_memory_from_recent().unwrap();
    }
    let profile = store.get_memory_profile().unwrap();
    assert_eq!(profile.interests, ["映画"]);
    assert_eq!(profile.notes, ["短く話すのが好き"]);
    assert_eq!(profile.jlpt_target.as_deref(), Some("N3"));
    let repeated = store.list_memory_episodes(5).unwrap();
    assert_eq!(repeated.len(), 1);
    assert_eq!(episodes[0].id, repeated[0].id);
    assert_eq!(episodes[0].created_at_ms, repeated[0].created_at_ms);

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 15);
    let mut expected: Vec<_> = (2..7).map(|n| format!("会話ユーザー {n} の発言")).collect();
    expected.push("解説ユーザーの発言".into());
    assert_eq!(extracted_input(&requests[8].1), json!(expected));
    for index in [10, 12, 14] {
        assert_eq!(
            extracted_input(&requests[index].1),
            json!(["JLPT N3を目指しています。"])
        );
    }
}

#[test]
fn extraction_requires_a_matching_explicit_jlpt_goal_and_drops_daily_progress() {
    let level = |value| {
        Reply::completion(&json!({"patches": [
            {"op": "update", "type": "profile", "key": "level", "value": value, "confidence": 0.99}
        ]}).to_string())
    };
    let (base, server) = mock_http(vec![
        Reply::completion("すごいね。"),
        level("N3"),
        Reply::completion("そうなんだね。"),
        level("N3"),
        Reply::completion("応援するよ。"),
        level("N2"),
        Reply::completion("お疲れさま。"),
    ]);
    let (core, store) = service(base);

    for (user, expected) in [
        ("我过了 N3", None),
        ("我过了 N3，目标是 N2", None),
        ("我过了 N3，目标是 N2", Some("N2")),
        ("今天背了 20 个词", Some("N2")),
    ] {
        chat(&core, AppMode::Chat, user);
        core.extract_memory_from_recent().unwrap();
        let profile = store.get_memory_profile().unwrap();
        assert_eq!(profile.jlpt_target.as_deref(), expected, "{user}");
        assert!(profile.notes.is_empty());
    }
    assert!(store.list_memory_episodes(5).unwrap().is_empty());
    let requests = server.join().unwrap();
    assert_eq!(extracted_input(&requests[1].1), json!(["我过了 N3"]));
    assert_eq!(
        extracted_input(&requests[5].1),
        json!(["我过了 N3，目标是 N2"])
    );
    assert_eq!(requests.len(), 7); // Pure progress never starts an extraction request.
}

#[test]
fn batch_candidates_use_their_own_source_even_when_the_model_paraphrases() {
    let patches = json!({"patches": [
        {"source_index":0,"op":"update","type":"profile","key":"level","value":"N2","confidence":0.99},
        {"source_index":3,"op":"add","type":"episode","data":{"summary":"努力掌握词汇"},"confidence":0.99},
        {"source_index":1,"op":"update","type":"profile","key":"level","value":"N3","confidence":0.99},
        {"source_index":2,"op":"add","type":"episode","data":{"summary":"和朋友一起去了京都"},"confidence":0.99}
    ]});
    let users = [
        "我过了 N2",
        "我想考 N3，也准备考 N2",
        "今天背了 20 个词",
        "我和朋友一起去了京都",
    ];
    let mut replies: Vec<_> = users
        .iter()
        .map(|_| Reply::completion("そうなんだ。"))
        .collect();
    replies.push(Reply::completion(&patches.to_string()));
    let (base, server) = mock_http(replies);
    let (core, store) = service(base);
    for user in users {
        chat(&core, AppMode::Chat, user);
    }
    core.extract_memory_from_recent().unwrap();
    assert_eq!(
        store.get_memory_profile().unwrap().jlpt_target.as_deref(),
        Some("N3")
    );
    let episodes = store.list_memory_episodes(5).unwrap();
    assert_eq!(episodes.len(), 1);
    assert_eq!(episodes[0].summary, "和朋友一起去了京都");
    server.join().unwrap();
}

#[test]
fn extraction_can_fill_nickname_without_evicting_existing_facts() {
    let (base, server) = mock_http(vec![
        Reply::completion("いいですね。"),
        Reply::completion(
            r#"{"patches":[
          {"op":"add","type":"profile","key":"nickname","value":"  山田  ","confidence":0.9},
          {"op":"add","type":"profile","key":"interests","value":"映画","confidence":0.9}
        ]}"#,
        ),
    ]);
    let (core, store) = service(base);
    let mut profile = core.get_memory_profile().unwrap();
    profile.notes = (0..9).map(|n| format!("既存の事実 {n}")).collect();
    core.save_memory_profile(&profile).unwrap();
    chat(
        &core,
        AppMode::Chat,
        "山田と呼んでください。映画が好きです。",
    );
    core.extract_memory_from_recent().unwrap();
    let actual = store.get_memory_profile().unwrap();
    assert_eq!(actual.user_name.as_deref(), Some("山田"));
    assert!(actual.interests.is_empty());
    assert_eq!(actual.notes, profile.notes);
    assert_eq!(server.join().unwrap().len(), 2);
}

#[test]
fn extraction_failure_is_retryable_and_does_not_block_later_chat() {
    let (base, server) = mock_http(vec![
        Reply::completion("そうだね。"),
        Reply::new(401, "provider error"),
        Reply::completion("not patch JSON"),
        Reply::completion("また話そうね。"),
        patches_two(),
    ]);
    let (core, store) = service(base);
    chat(&core, AppMode::Chat, "最初の発言です。");
    assert!(core.extract_memory_from_recent().is_err());
    assert!(core.extract_memory_from_recent().is_err());
    assert!(store.get_memory_profile().unwrap().notes.is_empty());
    chat(&core, AppMode::Chat, "二番目の発言です。");
    core.extract_memory_from_recent().unwrap();
    assert_eq!(
        store.get_memory_profile().unwrap().notes,
        ["短く話すのが好き"]
    );
    let requests = server.join().unwrap();
    for index in [1, 2] {
        assert_eq!(
            extracted_input(&requests[index].1),
            json!(["最初の発言です。"])
        );
    }
    assert_eq!(
        extracted_input(&requests[4].1),
        json!(["最初の発言です。", "二番目の発言です。"])
    );
}

#[test]
fn clearing_history_discards_inflight_extraction() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1/", listener.local_addr().unwrap());
    let (request_seen_tx, request_seen_rx) = mpsc::channel();
    let (continue_tx, continue_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        for (i, reply) in [Reply::completion("そうだね。"), patches_two()]
            .into_iter()
            .enumerate()
        {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let (_, body) = read_request(&mut stream);
            if i == 1 {
                request_seen_tx.send(extracted_input(&body)).unwrap();
                continue_rx.recv_timeout(Duration::from_secs(4)).unwrap();
            }
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", reply.body.len(), reply.body).unwrap();
        }
    });
    let (core, store) = service(base);
    chat(&core, AppMode::Chat, "消す予定の発言です。");
    let extraction = {
        let core = core.clone();
        thread::spawn(move || core.extract_memory_from_recent())
    };
    assert_eq!(
        request_seen_rx
            .recv_timeout(Duration::from_secs(4))
            .unwrap(),
        json!(["消す予定の発言です。"])
    );
    core.clear_chat_history().unwrap();
    continue_tx.send(()).unwrap();
    extraction.join().unwrap().unwrap();
    server.join().unwrap();
    assert!(store.get_memory_profile().unwrap().notes.is_empty());
    core.extract_memory_from_recent().unwrap();
}

fn set_auto(core: &CoreService, enabled: bool) {
    let mut config = core.get_config().unwrap();
    config.auto_extract_memory = enabled;
    core.update_config(config).unwrap();
}

fn start(core: &CoreService, kind: MemoryExtractionKind) -> MemoryExtractionSnapshot {
    match core.snapshot_memory_extraction(kind).unwrap() {
        MemoryExtractionStart::Ready(snapshot) => snapshot,
        MemoryExtractionStart::Empty => panic!("extraction queue is empty"),
        MemoryExtractionStart::Busy => panic!("extraction is already running"),
    }
}

/// Reserve an extraction using a dedicated endpoint. Subsequent foreground calls go to the
/// original endpoint, so the test can keep the extraction blocked until all chat calls finish.
fn gated_extraction(
    core: &CoreService,
    kind: MemoryExtractionKind,
    reply: Reply,
) -> (
    MemoryExtractionSnapshot,
    mpsc::Receiver<Value>,
    mpsc::Sender<()>,
    thread::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1/", listener.local_addr().unwrap());
    let (seen_tx, seen_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let (_, request) = read_request(&mut stream);
        seen_tx.send(extracted_input(&request)).unwrap();
        release_rx.recv_timeout(Duration::from_secs(4)).unwrap();
        write!(stream, "HTTP/1.1 {} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", reply.status, reply.body.len(), reply.body).unwrap();
    });
    let original = core.get_config().unwrap();
    let mut extraction = original.clone();
    extraction.llm = config(base);
    core.update_config(extraction).unwrap();
    let snapshot = start(core, kind);
    core.update_config(original).unwrap();
    (snapshot, seen_rx, release_tx, server)
}

#[test]
fn waiting_manual_click_extracts_only_its_unconsumed_original_turns() {
    let mut replies = (0..6).map(|_| Reply::completion("了解です。")).collect::<Vec<_>>();
    replies.extend((0..2).map(|_| Reply::completion(r#"{"patches":[]}"#)));
    let (base, server) = mock_http(replies);
    let (core, _) = service(base);
    chat(&core, AppMode::Chat, "手動のみの以前の話。");
    set_auto(&core, true);
    for n in 1..=4 { chat(&core, AppMode::Chat, &format!("自動対象その{n}。")); }
    let automatic = start(&core, MemoryExtractionKind::Auto);
    let click = core.capture_manual_memory_batch();
    chat(&core, AppMode::Chat, "クリック後の話。");
    core.apply_memory_extraction(automatic.generate().unwrap()).unwrap();
    let MemoryExtractionStart::Ready(rest) = core.snapshot_manual_memory_batch(&click).unwrap() else { panic!("manual-only turn must remain") };
    core.apply_memory_extraction(rest.generate().unwrap()).unwrap();
    assert!(matches!(core.snapshot_manual_memory_batch(&click).unwrap(), MemoryExtractionStart::Empty));
    assert_eq!(core.memory_work_status().unwrap().auto_extract_pending, 1);
    core.clear_chat_history().unwrap();
    assert!(core.snapshot_manual_memory_batch(&click).is_err());
    let requests = server.join().unwrap();
    assert_eq!(extracted_input(&requests[6].1), json!(["自動対象その1。", "自動対象その2。", "自動対象その3。", "自動対象その4。"]));
    assert_eq!(extracted_input(&requests[7].1), json!(["手動のみの以前の話。"]));
}

#[test]
fn case_04_blocked_auto_extraction_preserves_chat_and_bounded_fifo() {
    let chat_reply = || Reply::completion("返事だけの診断用マーカー。 ");
    let count = 27;
    let mut replies = (0..count).map(|_| chat_reply()).collect::<Vec<_>>();
    replies.extend((0..4).map(|_| Reply::completion(r#"{"patches":[]}"#)));
    let (base, server) = mock_http(replies);
    let (core, store) = service(base);
    set_auto(&core, true);
    let users = (0..count)
        .map(|n| format!("原文マーカー {n}"))
        .collect::<Vec<_>>();
    for user in &users[..6] {
        chat(&core, AppMode::Chat, user);
    }
    let (snapshot, seen, release, extraction_server) = gated_extraction(
        &core,
        MemoryExtractionKind::Auto,
        Reply::completion(r#"{"patches":[]}"#),
    );
    assert_eq!(snapshot.batch_size(), 6);
    let pending = thread::spawn(move || snapshot.generate());
    assert_eq!(
        seen.recv_timeout(Duration::from_secs(4)).unwrap(),
        json!(users[..6])
    );
    for user in &users[6..] {
        chat(&core, AppMode::Chat, user);
    }
    assert!(matches!(
        core.snapshot_memory_extraction(MemoryExtractionKind::Manual)
            .unwrap(),
        MemoryExtractionStart::Busy
    ));
    core.extract_memory_from_recent().unwrap();
    let state = core.memory_work_status().unwrap();
    assert!(state.extraction_in_flight);
    assert!(state.prefix_summary_due && state.restart_summary_due);
    assert_eq!(state.auto_extract_pending, 24);
    assert_eq!(state.dropped_memory_turns, 3);
    store.checkpoint().unwrap();
    release.send(()).unwrap();
    assert!(
        core.apply_memory_extraction(pending.join().unwrap().unwrap())
            .unwrap()
    );
    extraction_server.join().unwrap();
    assert_eq!(core.memory_work_status().unwrap().auto_extract_pending, 21);
    for _ in 0..4 {
        let snapshot = start(&core, MemoryExtractionKind::Auto);
        assert!(
            core.apply_memory_extraction(snapshot.generate().unwrap())
                .unwrap()
        );
    }
    assert_eq!(core.memory_work_status().unwrap().auto_extract_pending, 0);
    let requests = server.join().unwrap();
    let tail = requests[count..]
        .iter()
        .flat_map(|(_, request)| extracted_input(request).as_array().unwrap().clone())
        .collect::<Vec<_>>();
    assert_eq!(json!(tail), json!(users[6..]));
    for log in core.list_recent_logs(50).unwrap() {
        assert!(!log.message.contains("マーカー"));
        assert!(!log.message.contains("mock-key"));
    }
}

#[test]
fn case_04_storage_failure_rolls_back_and_retries_same_turns() {
    let (base, server) = mock_http(vec![
        Reply::completion("そうだね。"),
        patches_one(),
        patches_one(),
    ]);
    let dir = TempDir::new("extract-atomic");
    let path = dir.path().join("nihonco.db");
    let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
    let core = service_with_store(base, store);
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch("CREATE TRIGGER deny_episode BEFORE INSERT ON memory_episodes BEGIN SELECT RAISE(ABORT, 'test storage failure'); END;").unwrap();
    set_auto(&core, true);
    chat(&core, AppMode::Chat, "映画について話した。");
    let candidate = start(&core, MemoryExtractionKind::Auto).generate().unwrap();
    assert!(core.apply_memory_extraction(candidate).is_err());
    assert!(core.get_memory_profile().unwrap().interests.is_empty());
    assert!(core.list_memory_episodes(10).unwrap().is_empty());
    let state = core.memory_work_status().unwrap();
    assert_eq!(state.auto_extract_pending, 1);
    assert!(!state.extraction_in_flight);
    db.execute_batch("DROP TRIGGER deny_episode;").unwrap();
    let candidate = start(&core, MemoryExtractionKind::Auto).generate().unwrap();
    assert!(core.apply_memory_extraction(candidate).unwrap());
    assert_eq!(core.get_memory_profile().unwrap().interests, ["映画"]);
    assert_eq!(core.list_memory_episodes(10).unwrap().len(), 1);
    assert_eq!(core.memory_work_status().unwrap().auto_extract_pending, 0);
    let requests = server.join().unwrap();
    assert_eq!(
        extracted_input(&requests[1].1),
        extracted_input(&requests[2].1)
    );
}

#[test]
fn case_05_mixed_batch_only_accepts_the_explicit_n2_goal() {
    let patches = json!({"patches": [
        {"source_index":0,"op":"update","type":"profile","key":"level","value":"N3","confidence":0.99},
        {"source_index":2,"op":"add","type":"episode","data":{"summary":"认真学习词汇"},"confidence":0.99},
        {"source_index":2,"op":"add","type":"profile","key":"notes","value":"喜欢积累词汇","confidence":0.99},
        {"source_index":2,"op":"add","type":"profile","key":"nickname","value":"小词","confidence":0.99},
        {"source_index":1,"op":"update","type":"profile","key":"level","value":"N2","confidence":0.99}
    ]});
    let users = ["我过了 N3", "我过了 N3，目标是 N2", "今天背了 20 个词"];
    let mut replies = users
        .iter()
        .map(|_| Reply::completion("そうだね。"))
        .collect::<Vec<_>>();
    replies.push(Reply::completion(&patches.to_string()));
    let (base, server) = mock_http(replies);
    let (core, _) = service(base);
    set_auto(&core, true);
    for user in users {
        chat(&core, AppMode::Chat, user);
    }
    assert!(
        core.apply_memory_extraction(start(&core, MemoryExtractionKind::Auto).generate().unwrap())
            .unwrap()
    );
    let profile = core.get_memory_profile().unwrap();
    assert_eq!(profile.jlpt_target.as_deref(), Some("N2"));
    assert!(profile.notes.is_empty());
    assert!(profile.user_name.is_none());
    assert!(core.list_memory_episodes(10).unwrap().is_empty());
    assert_eq!(extracted_input(&server.join().unwrap()[3].1), json!(&users[..2]));
}

#[test]
fn case_07_default_off_manual_works_and_enabling_skips_disabled_turns() {
    let chat_reply = || Reply::completion("そうだね。");
    let (base, server) = mock_http(vec![
        chat_reply(),
        chat_reply(),
        patches_two(),
        chat_reply(),
        chat_reply(),
        patches_one(),
    ]);
    let (core, _) = service(base);
    assert!(!core.get_config().unwrap().auto_extract_memory);
    chat(&core, AppMode::Chat, "旧発言１");
    chat(&core, AppMode::Chat, "旧発言２");
    assert!(matches!(
        core.snapshot_memory_extraction(MemoryExtractionKind::Auto)
            .unwrap(),
        MemoryExtractionStart::Empty
    ));
    core.extract_memory_from_recent().unwrap();
    assert_eq!(
        core.get_memory_profile().unwrap().notes,
        ["短く話すのが好き"]
    );
    chat(&core, AppMode::Chat, "自動化しない発言");
    set_auto(&core, true);
    assert_eq!(core.memory_work_status().unwrap().auto_extract_pending, 0);
    chat(&core, AppMode::Chat, "自動化後の発言");
    let snapshot = start(&core, MemoryExtractionKind::Auto);
    assert!(
        core.apply_memory_extraction(snapshot.generate().unwrap())
            .unwrap()
    );
    assert_eq!(core.list_memory_episodes(10).unwrap().len(), 1);
    assert_eq!(
        extracted_input(&server.join().unwrap()[5].1),
        json!(["自動化後の発言"])
    );
}

#[test]
fn case_07_disable_revokes_inflight_auto_but_does_not_revoke_manual() {
    for kind in [MemoryExtractionKind::Auto, MemoryExtractionKind::Manual] {
        let (base, server) = mock_http(vec![Reply::completion("うん。")]);
        let (core, _) = service(base);
        set_auto(&core, true);
        chat(&core, AppMode::Chat, "映画を見た。");
        let (snapshot, seen, release, extraction_server) =
            gated_extraction(&core, kind, patches_one());
        let task = thread::spawn(move || snapshot.generate());
        seen.recv_timeout(Duration::from_secs(4)).unwrap();
        let epoch = core.memory_work_status().unwrap().auto_extract_epoch;
        set_auto(&core, false);
        assert_ne!(core.memory_work_status().unwrap().auto_extract_epoch, epoch);
        set_auto(&core, true);
        assert_eq!(core.memory_work_status().unwrap().auto_extract_pending, 0);
        release.send(()).unwrap();
        let committed = core
            .apply_memory_extraction(task.join().unwrap().unwrap())
            .unwrap();
        assert_eq!(committed, kind == MemoryExtractionKind::Manual);
        assert_eq!(
            core.list_memory_episodes(10).unwrap().len(),
            usize::from(committed)
        );
        extraction_server.join().unwrap();
        server.join().unwrap();
    }
}

#[test]
fn case_07_inflight_auto_preserves_profile_edits_and_episode_deletion() {
    for delete in [false, true] {
        let (base, server) = mock_http(vec![Reply::completion("もちろん。")]);
        let (core, store) = service(base);
        set_auto(&core, true);
        store
            .append_memory_episode(&MemoryEpisode {
                id: "legacy-episode".into(),
                summary: "友達と映画を見た！".into(),
                tags: Vec::new(),
                created_at_ms: 0,
            })
            .unwrap();
        chat(&core, AppMode::Chat, "映画を見に行きました。");
        let (snapshot, seen, release, extraction_server) =
            gated_extraction(&core, MemoryExtractionKind::Auto, patches_one());
        let task = thread::spawn(move || snapshot.generate());
        seen.recv_timeout(Duration::from_secs(4)).unwrap();
        if delete {
            assert!(core.delete_memory_episode("legacy-episode").unwrap());
            assert!(!core.delete_memory_episode("legacy-episode").unwrap());
        } else {
            // Deliberately retain the old timestamp to require the core's version check.
            let mut profile = core.get_memory_profile().unwrap();
            profile.interests = vec!["手工修改".into()];
            core.save_memory_profile(&profile).unwrap();
        }
        release.send(()).unwrap();
        assert!(
            core.apply_memory_extraction(task.join().unwrap().unwrap())
                .unwrap()
        );
        let profile = core.get_memory_profile().unwrap();
        let episodes = core.list_memory_episodes(10).unwrap();
        if delete {
            assert!(episodes.is_empty());
            assert_eq!(profile.interests, ["映画"]);
        } else {
            assert_eq!(profile.interests, ["手工修改"]);
            assert_eq!(episodes.len(), 1);
            assert_eq!(episodes[0].id, "legacy-episode");
        }
        assert_eq!(core.memory_work_status().unwrap().auto_extract_pending, 0);
        extraction_server.join().unwrap();
        server.join().unwrap();
    }
}

#[test]
fn case_08_old_episodes_page_and_delete_without_prompt_injection() {
    let (base, server) = mock_http(vec![Reply::completion("うん。"), Reply::completion("うん。")]);
    let (core, store) = service(base);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let day = 24 * 60 * 60 * 1_000;
    for number in 1..=32 {
        store
            .append_memory_episode(&MemoryEpisode {
                id: format!("episode-{number:02}"),
                summary: format!("老经历标记-{number:02}"),
                tags: Vec::new(),
                created_at_ms: now - 91 * day - number,
            })
            .unwrap();
    }
    store
        .append_memory_episode(&MemoryEpisode {
            id: "recent".into(),
            summary: "近期经历标记".into(),
            tags: Vec::new(),
            created_at_ms: now - 89 * day,
        })
        .unwrap();

    chat(&core, AppMode::Chat, "你好呀");
    let page = core.list_memory_episodes_page(30, 30).unwrap();
    assert_eq!(page.total, 33);
    assert_eq!(page.items.len(), 3);
    assert_eq!(page.items[0].id, "episode-30");
    assert!(core.delete_memory_episode(&page.items[0].id).unwrap());
    assert!(!core.delete_memory_episode(&page.items[0].id).unwrap());
    let page = core.list_memory_episodes_page(30, 30).unwrap();
    assert_eq!(page.total, 32);
    assert_eq!(page.items[0].id, "episode-31");
    assert!(core.delete_memory_episode("recent").unwrap());
    chat(&core, AppMode::Chat, "今天好吗");

    let requests = server.join().unwrap();
    let first = requests[0].1["messages"][0]["content"].as_str().unwrap();
    let after_delete = requests[1].1["messages"][0]["content"].as_str().unwrap();
    assert!(first.contains("近期经历标记"));
    assert!(!first.contains("老经历标记"));
    assert!(!after_delete.contains("近期经历标记"));
    assert!(!after_delete.contains("老经历标记"));
}

#[test]
fn case_08_delete_invalidates_rephrased_inflight_episode() {
    let (base, server) = mock_http(vec![Reply::completion("うん。")]);
    let (core, store) = service(base);
    set_auto(&core, true);
    let deleted = MemoryEpisode {
        id: "legacy-trip".into(),
        summary: "周六和小林去了京都".into(),
        tags: Vec::new(),
        created_at_ms: 0,
    };
    store.append_memory_episode(&deleted).unwrap();
    chat(&core, AppMode::Chat, "星期六跟小林去京都玩");
    let reply = Reply::completion(r#"{"patches":[{"source_index":0,"op":"add","type":"episode","data":{"summary":"星期六跟小林去京都玩"},"confidence":0.99}]}"#);
    let (snapshot, seen, release, extraction_server) =
        gated_extraction(&core, MemoryExtractionKind::Auto, reply);
    let task = thread::spawn(move || snapshot.generate());
    seen.recv_timeout(Duration::from_secs(4)).unwrap();
    assert!(core.delete_memory_episode(&deleted.id).unwrap());
    release.send(()).unwrap();
    assert!(core.apply_memory_extraction(task.join().unwrap().unwrap()).unwrap());
    assert_eq!(core.list_memory_episodes_page(1, 0).unwrap().total, 0);
    extraction_server.join().unwrap();
    server.join().unwrap();
}

#[test]
fn case_08_stale_profile_draft_cannot_erase_extracted_interests() {
    let (base, server) = mock_http(vec![Reply::completion("うん。"), patches_one()]);
    let (core, _) = service(base);
    let mut draft = core.get_memory_profile().unwrap();
    draft.user_name = Some("小林".into());
    chat(&core, AppMode::Chat, "映画が好きです。");
    core.extract_memory_from_recent().unwrap();

    let conflict = core.save_memory_profile_if_current(&draft, draft.updated_at_ms);
    assert!(matches!(conflict, Err(crate::CoreError::MemoryProfileConflict)));
    let mut latest = core.get_memory_profile().unwrap();
    assert_eq!(latest.interests, ["映画"]);
    latest.user_name = draft.user_name;
    core.save_memory_profile_if_current(&latest, latest.updated_at_ms).unwrap();
    let saved = core.get_memory_profile().unwrap();
    assert_eq!(saved.interests, ["映画"]);
    assert_eq!(saved.user_name.as_deref(), Some("小林"));
    assert!(saved.updated_at_ms > latest.updated_at_ms);
    server.join().unwrap();
}

#[test]
fn manual_click_only_sends_its_remaining_turns_after_an_auto_flight() {
    for old_count in [0, 2, 6] { // full, partial, and disjoint windows
        let old: Vec<_> = (0..old_count).map(|i| format!("手動の発言{i}")).collect();
        let new: Vec<_> = (0..4).map(|i| format!("自動の発言{i}")).collect();
        let after = "クリック後の発言";
        let mut replies: Vec<_> = (0..old.len() + new.len() + 1)
            .map(|_| Reply::completion("そうですね。"))
            .collect();
        let empty = || Reply::completion(r#"{"patches":[]}"#);
        if !old.is_empty() {
            replies.push(empty());
        }
        replies.push(empty()); // the next click can still extract the later turn
        let (base, server) = mock_http(replies);
        let (core, _) = service(base);
        for text in &old { chat(&core, AppMode::Chat, text); }
        set_auto(&core, true);
        for text in &new { chat(&core, AppMode::Chat, text); }
        let (automatic, seen, release, auto_server) =
            gated_extraction(&core, MemoryExtractionKind::Auto, empty());
        let task = thread::spawn(move || automatic.generate().unwrap());
        assert_eq!(seen.recv_timeout(Duration::from_secs(4)).unwrap(), json!(new));
        let clicked = core.capture_manual_memory_batch();
        assert!(matches!(core.snapshot_manual_memory_batch(&clicked).unwrap(), MemoryExtractionStart::Busy));
        chat(&core, AppMode::Chat, after);
        release.send(()).unwrap();
        assert!(core.apply_memory_extraction(task.join().unwrap()).unwrap());
        auto_server.join().unwrap();
        match core.snapshot_manual_memory_batch(&clicked).unwrap() {
            MemoryExtractionStart::Empty => assert!(old.is_empty()),
            MemoryExtractionStart::Ready(batch) => {
                assert_eq!(batch.batch_size(), old.len());
                assert!(core.apply_memory_extraction(batch.generate().unwrap()).unwrap());
            }
            MemoryExtractionStart::Busy => panic!("finished automatic batch still holds its lease"),
        }
        assert!(matches!(core.snapshot_manual_memory_batch(&clicked).unwrap(), MemoryExtractionStart::Empty));
        core.extract_memory_from_recent().unwrap();
        let requests = server.join().unwrap();
        let requests = &requests[old.len() + new.len() + 1..];
        if !old.is_empty() { assert_eq!(extracted_input(&requests[0].1), json!(old)); }
        assert_eq!(extracted_input(&requests.last().unwrap().1), json!([after]));
    }
}

#[test]
fn manual_click_rejects_a_cleared_generation_even_with_new_pending_turns() {
    let (base, server) = mock_http(vec![Reply::completion("うん。"), Reply::completion("うん。")]);
    let (core, _) = service(base);
    chat(&core, AppMode::Chat, "旧会話");
    let clicked = core.capture_manual_memory_batch();
    core.clear_chat_history().unwrap();
    chat(&core, AppMode::Chat, "新会話");
    assert!(core.snapshot_manual_memory_batch(&clicked).is_err());
    assert_eq!(start(&core, MemoryExtractionKind::Manual).batch_size(), 1);
    assert_eq!(server.join().unwrap().len(), 2);
}

#[test]
fn abandoned_extraction_reservation_is_released_without_consuming_turns() {
    let (base, server) = mock_http(vec![Reply::completion("うん。")]);
    let (core, _) = service(base);
    chat(&core, AppMode::Chat, "もう一度。");
    let first = start(&core, MemoryExtractionKind::Manual);
    assert!(matches!(
        core.snapshot_memory_extraction(MemoryExtractionKind::Manual)
            .unwrap(),
        MemoryExtractionStart::Busy
    ));
    drop(first);
    assert_eq!(start(&core, MemoryExtractionKind::Manual).batch_size(), 1);
    assert!(!core.memory_work_status().unwrap().extraction_in_flight);
    server.join().unwrap();
}

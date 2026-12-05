use std::sync::mpsc;

use super::*;
use crate::service::MockTokenizer;

fn service(base: String) -> (Arc<CoreService>, Arc<SqliteStudyStore>) {
    let store = Arc::new(SqliteStudyStore::open_in_memory().unwrap());
    let core = CoreService::new(
        AppConfig {
            llm: config(base),
            ..Default::default()
        },
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MockTokenizer),
        store.clone(),
    );
    (Arc::new(core), store)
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
        Reply::completion(
            r#"{"patches":[
            {"op":"add","type":"episode","data":{"summary":"今天背了 20 个词","tags":["打卡"]},"confidence":0.99},
            {"op":"add","type":"profile","key":"notes","value":"今天背了 20 个词","confidence":0.99}
        ]}"#,
        ),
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
    assert_eq!(extracted_input(&requests[7].1), json!(["今天背了 20 个词"]));
}

#[test]
fn batch_candidates_use_their_own_source_even_when_the_model_paraphrases() {
    let patches = json!({"patches": [
        {"source_index":0,"op":"update","type":"profile","key":"level","value":"N2","confidence":0.99},
        {"source_index":2,"op":"add","type":"episode","data":{"summary":"努力掌握词汇"},"confidence":0.99},
        {"source_index":1,"op":"update","type":"profile","key":"level","value":"N3","confidence":0.99},
        {"source_index":3,"op":"add","type":"episode","data":{"summary":"和朋友一起去了京都"},"confidence":0.99}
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

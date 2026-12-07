use super::*;

/// Exercise snapshot, actual HTTP payload, and the SQLite commit. Return the observed input
/// so tests can check the exact source rows on which the stored coverage is based.
fn capture_save(core: &CoreService, kind: SessionSummaryKind, summary: &str) -> (usize, Value) {
    let snap = core.snapshot_session_summary(kind).expect("work due");
    let (base, server) = mock_http(vec![Reply::completion(
        &json!({"summary":summary}).to_string(),
    )]);
    let update = snap.generate_with_config(config(base)).unwrap();
    let requests = server.join().unwrap();
    let encoded = requests[0].1["messages"][1]["content"].as_str().unwrap();
    let chars = encoded.chars().count();
    assert!(chars <= 8_000, "summary input had {chars} Unicode scalars");
    assert!(core.apply_session_summary(update).unwrap());
    (chars, serde_json::from_str(encoded).unwrap())
}

#[test]
fn saved_fact_survives_eviction_prefix_recovery_and_real_database_reopen() {
    const FIRST: &str = "集合地点は赤い灯台にしよう。";
    const SAVED: &str = "集合場所は赤灯台。";
    const RECOVERED: &str = "赤灯台で集合する予定。交通手段を検討中。";
    let dir = TempDir::new("prefix-resume-after-eviction");
    let path = dir.join("chat.db");
    let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
    let (base, chat_server) = mock_http((0..55).map(|_| Reply::completion(REPLY)).collect());
    let core = service(base.clone(), store.clone());
    chat(&core, FIRST);
    for n in 2..=13 {
        chat(&core, &format!("交通の相談、第{n}回。"));
    }
    capture_save(&core, SessionSummaryKind::Prefix, SAVED);
    for n in 14..=53 {
        chat(&core, &format!("交通の相談、第{n}回。"));
    }
    assert_eq!(core.dropped_chat_history_turns(), 2);
    let (_, actual) = capture_save(&core, SessionSummaryKind::Prefix, RECOVERED);
    assert_eq!(actual["previous_summary"], SAVED);
    let turns = actual["turns"].as_array().unwrap();
    let users: Vec<_> = turns.iter().map(|t| t["user"].as_str().unwrap()).collect();
    let expected: Vec<_> = (4..=41).map(|n| format!("交通の相談、第{n}回。")).collect();
    assert_eq!(users, expected);
    assert_eq!(
        store
            .get_chat_session_summary()
            .unwrap()
            .unwrap()
            .covered_turn_seq,
        41
    );

    chat(&core, "直近の計画を確認しよう。");
    drop(core);
    drop(store);
    let restarted = service(base, Arc::new(SqliteStudyStore::open(&path).unwrap()));
    chat(&restarted, "集合はどこだった？");
    let requests = chat_server.join().unwrap();
    let live = requests[53].1["messages"].as_array().unwrap();
    let start = live
        .iter()
        .position(|m| m["content"].as_str().unwrap().contains(RECOVERED))
        .unwrap()
        + 1;
    let recent: Vec<_> = live[start..live.len() - 1]
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(
        recent,
        (42..=53)
            .map(|n| format!("交通の相談、第{n}回。"))
            .collect::<Vec<_>>()
    );
    let last = requests.last().unwrap().1["messages"].to_string();
    assert!(last.contains(RECOVERED));
    assert!(!last.contains(FIRST));
}

#[test]
fn six_long_turns_save_in_bounded_ordered_requests_and_resume_after_one_fails() {
    let store = Arc::new(SqliteStudyStore::open_in_memory().unwrap());
    let (base, chat_server) = mock_http((0..6).map(|_| Reply::completion(REPLY)).collect());
    let core = service(base, store.clone());
    // Include characters escaped in JSON and astral characters. Two whole turns cannot fit.
    let texts: Vec<_> = (1..=6)
        .map(|n| format!("相談その{n}。{}末尾。", "鳥🦅\"\\\n".repeat(800)))
        .collect();
    for text in &texts {
        chat(&core, text);
    }
    chat_server.join().unwrap();
    core.fill_test_chat_window();
    let mut previous: Option<String> = None;
    let mut sizes = Vec::new();
    for (i, text) in texts.iter().enumerate() {
        if i == 1 {
            let before = store.get_chat_session_summary().unwrap();
            assert!(generate(
                &core,
                SessionSummaryKind::Prefix,
                Reply::new(503, "unavailable")
            )
            .is_err());
            assert_eq!(store.get_chat_session_summary().unwrap(), before);
        }
        let next = format!("確認した旅行の計画、進捗{}。", i + 1);
        let (size, input) = capture_save(&core, SessionSummaryKind::Prefix, &next);
        sizes.push(size);
        assert_eq!(input["previous_summary"], json!(previous));
        let turns = input["turns"].as_array().unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0]["user"], text.as_str());
        assert_eq!(
            store
                .get_chat_session_summary()
                .unwrap()
                .unwrap()
                .covered_turn_seq,
            (i + 1) as u64
        );
        previous = Some(next);
    }
    assert!(!core.memory_work_status().unwrap().prefix_summary_due);
    println!("six-turn summary input sizes (Unicode scalars): {sizes:?}");
}

use super::*;
use crate::storage::SqliteStudyStore;

fn chat(history: &mut ChatHistory, text: &str) {
    history.push_turn(TurnSource::Chat, text, "はい。", "好的。", false);
}

fn apply(
    history: &mut ChatHistory,
    store: &dyn StudyStore,
    snapshot: SessionSummarySnapshot,
    text: &str,
) -> bool {
    history
        .apply(
            SessionSummaryUpdate {
                coverage: snapshot.coverage,
                summary: text.into(),
            },
            store,
            42,
        )
        .unwrap()
}

#[test]
fn durable_summary_ahead_of_prefix_stays_out_of_live_context() {
    let store = SqliteStudyStore::open_in_memory().unwrap();
    let mut h = ChatHistory::new(None, false, None);
    for n in 1..=10 {
        chat(&mut h, &format!("月曜日の話{n}"));
    }
    let restart = h.snapshot(SessionSummaryKind::Restart, &Default::default()).unwrap();
    assert!(apply(&mut h, &store, restart, "第十輪までの確定事項。"));
    let prefix = h.snapshot(SessionSummaryKind::Prefix, &Default::default()).unwrap();
    assert!(prefix.chunk.previous.is_none());
    assert_eq!(prefix.coverage.covered_turn_seq, 4);
    assert!(apply(&mut h, &store, prefix, "第四輪までの話。"));
    assert!(!h.prompt_context().0.unwrap().contains("第十輪"));
    assert_eq!(h.prompt_context().1.len(), RECENT_TURNS);
    for _ in 11..=16 {
        chat(&mut h, "新しい発言。");
    }
    // The allowed prefix now ends exactly at the durable row. Promote it locally.
    let adopt = h.snapshot(SessionSummaryKind::Prefix, &Default::default()).unwrap();
    assert_eq!(adopt.batch_size(), 0);
    assert_eq!(adopt.coverage.covered_turn_seq, 10);
    assert!(
        h.apply(adopt.generate().unwrap(), &store, 43)
            .unwrap()
    );
    assert!(h.prompt_context().0.unwrap().contains("第十輪"));
    assert_eq!(h.prompt_context().1.len(), RECENT_TURNS);
}

#[test]
fn stale_live_candidate_cannot_advance_disk_past_an_intervening_restart_save() {
    let store = SqliteStudyStore::open_in_memory().unwrap();
    let mut h = ChatHistory::new(None, false, None);
    chat(&mut h, "最初の合意。");
    let restart = h.snapshot(SessionSummaryKind::Restart, &Default::default()).unwrap();
    for _ in 2..=10 {
        chat(&mut h, "後の話題。");
    }
    let stale_prefix = h.snapshot(SessionSummaryKind::Prefix, &Default::default()).unwrap();
    assert_eq!(stale_prefix.coverage.covered_turn_seq, 4);
    assert!(apply(&mut h, &store, restart, "保管した固有の合意。"));
    assert!(!apply(&mut h, &store, stale_prefix, "古い候補。"));
    assert_eq!(
        store
            .get_chat_session_summary()
            .unwrap()
            .unwrap()
            .covered_turn_seq,
        1
    );
    let fresh = h.snapshot(SessionSummaryKind::Prefix, &Default::default()).unwrap();
    assert_eq!(
        fresh.chunk.previous.as_deref(),
        Some("保管した固有の合意。")
    );
    assert_eq!(fresh.chunk.turns.len(), 3);
}

#[test]
fn partial_oversize_prefix_finishes_its_original_target_below_trigger() {
    let mut h = ChatHistory::new(None, false, None);
    let store = SqliteStudyStore::open_in_memory().unwrap();
    let big = "🦅\u{0000}\\\"".repeat(1300);
    h.push_turn(TurnSource::Chat, &big, &big, &big, false);
    for n in 2..=10 {
        chat(&mut h, &format!("続き{n}"));
    }
    let first = h.snapshot(SessionSummaryKind::Prefix, &Default::default()).unwrap();
    let input = first.chunk.to_json();
    assert!(input.chars().count() <= HISTORY_CHARS);
    assert!(input.chars().count() > HISTORY_CHARS - 30);
    let sent = &first.chunk.turns[0];
    assert_eq!(sent.user, sent.reply_ja.as_deref().unwrap());
    assert_eq!(sent.user, sent.reply_zh.as_deref().unwrap());
    assert!(big.starts_with(&sent.user));
    assert!(sent.user.len() < big.len());
    assert_eq!(first.coverage.covered_turn_seq, 1);
    assert!(apply(&mut h, &store, first, "早期の話題。"));
    let rest = h.snapshot(SessionSummaryKind::Prefix, &Default::default()).unwrap();
    assert_eq!(rest.chunk.turns.len(), 3);
    assert_eq!(rest.coverage.covered_turn_seq, 4);
    assert!(apply(&mut h, &store, rest, "第4輪までの話題。"));
    assert!(!h.summary_due(SessionSummaryKind::Prefix));
    assert_eq!(h.prompt_context().1.len(), RECENT_TURNS);
}

#[test]
fn exact_json_scalar_boundary_includes_previous_and_array_separators() {
    let turn = |s: String| SummaryTurn {
        user: s,
        practice_scene: None,
        reply_ja: None,
        reply_zh: Some("\u{0007}\r".into()),
    };
    let previous = Some("\u{0000}🦅\\\"".repeat(120));
    let body = |text: String| {
        let mut c = SerializedChunk::new(previous.clone());
        assert!(c.push(turn("前文".into())));
        (c.push(turn(text)), c)
    };
    let overhead = body(String::new()).1.to_json().chars().count();
    let fill = "猫".repeat(HISTORY_CHARS - overhead);
    let (fits, c) = body(fill.clone());
    assert!(fits);
    assert_eq!(c.turns.len(), 2);
    assert_eq!(c.to_json().chars().count(), HISTORY_CHARS);
    let (fits, c) = body(format!("{fill}鳥"));
    assert!(!fits);
    assert_eq!(c.turns.len(), 1);
}

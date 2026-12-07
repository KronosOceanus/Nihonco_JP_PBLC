use super::*;
use crate::storage::SqliteStudyStore;

fn chat(history: &mut ChatHistory, store: &dyn StudyStore, text: &str, reply: &str) {
    history
        .push_turn(
            RecentChatTurn {
                id: format!("turn-{}", history.next_seq),
                character_id: history.character_id.clone(),
                turn_seq: history.next_seq,
                source: RecentChatSource::Chat,
                scene_title: None,
                user_text: text.into(),
                reply_ja: reply.into(),
                reply_zh: reply.into(),
                created_at_ms: 42,
                receiver_origin: None,
                screen_context: false,
            },
            store,
        )
        .unwrap();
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
fn partial_oversize_prefix_finishes_its_original_target_below_trigger() {
    let mut h = ChatHistory::empty("default", false, None);
    let store = SqliteStudyStore::open_in_memory().unwrap();
    let big = "🦅\u{0000}\\\"".repeat(1300);
    chat(&mut h, &store, &big, &big);
    for n in 2..=16 {
        chat(&mut h, &store, &format!("続き{n}"), "はい。");
    }
    let first = h.snapshot(&Default::default()).unwrap();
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
    let rest = h.snapshot(&Default::default()).unwrap();
    assert_eq!(rest.chunk.turns.len(), 3);
    assert_eq!(rest.coverage.covered_turn_seq, 4);
    assert!(apply(&mut h, &store, rest, "第4輪までの話題。"));
    assert!(!h.summary_due());
    assert_eq!(h.prompt_context().1.len(), HISTORY_TURNS);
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


#[test]
fn inactivity_resets_at_six_hours_inclusively() {
    let store = SqliteStudyStore::open_in_memory().unwrap();
    let mut history = ChatHistory::empty("char_a", false, None);
    chat(&mut history, &store, "日曜日の話。", "いいね。");
    let row = ChatSessionSummary {
        session_id: history.session_id.clone(),
        summary_text: "日曜日の相談。".into(),
        covered_turn_seq: 1,
        updated_at_ms: 42,
    };
    store.save_character_summary("char_a", &row).unwrap();
    history.summary = Some(row);
    history.begin_conversation(42 + NEW_SESSION_MS - 1, &store).unwrap();
    assert!(history.active_context().is_some());
    assert!(history.time_anchor().is_none());
    history.begin_conversation(42 + NEW_SESSION_MS, &store).unwrap();
    assert!(history.active_context().is_none());
    assert!(store.get_character_summary("char_a").unwrap().is_none());
    assert!(history.time_anchor().unwrap().contains("约 6 小时"));
}

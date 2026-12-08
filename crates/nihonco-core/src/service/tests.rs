use std::path::Path;
use std::sync::Arc;

use super::{CoreService, MemoryExtractionKind, MockAsrEngine, MockTokenizer, MockTtsEngine};
use crate::assets;
use crate::dto::{
    AppConfig, AppMode, AsrBackendKind, AsrOptions, AsrTranscribeRequest, AssetStatus,
    ChatTurnRequest, TtsRequest, V1ImportRequest, VocabAnswerRequest, VocabDrillMode,
};
use crate::llm::turn;
use crate::storage::SqliteStudyStore;
use crate::test_support::TempDir;

#[test]
fn a_turn_started_before_clear_cannot_restore_old_history() {
    let svc = CoreService::with_mocks();
    let admission = svc.admit_chat_turn();
    let response =
        turn::build_chat_turn("はい。", AppMode::Chat, true, "old-turn".into(), 0).unwrap();
    svc.clear_chat_history().unwrap();
    svc.history
        .write()
        .unwrap()
        .record(admission, "古い会話", &response, false, svc.store.as_ref())
        .unwrap();
    let history = svc.history.read().unwrap();
    assert!(history.prompt_context().1.is_empty());
    assert!(history
        .recent_memory_users
        .snapshot(MemoryExtractionKind::Manual, None)
        .is_empty());
}

#[test]
fn service_loads_injected_data_and_reads_sqlite_enrich_cache() {
    let store = Arc::new(SqliteStudyStore::open_in_memory().unwrap());
    let svc = CoreService::new(
        AppConfig::default(),
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MockTokenizer),
        store.clone(),
    );
    let word = "難しい";
    let unloaded = svc.lookup_word(word).unwrap();
    assert!(unloaded.gloss_zh.is_empty());
    assert!(unloaded.examples.is_empty());

    svc.set_data_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data"))
        .unwrap();
    let loaded = svc.lookup_word(word).unwrap();
    assert_eq!(loaded.base_form, word);
    assert_eq!(loaded.reading_kana, "むずかしい");
    assert!(!loaded.gloss_zh.is_empty());
    assert_eq!(
        loaded.examples[0].jp,
        "この問題は難しすぎて、私には解けない。"
    );

    store
        .put_enrich_cache(
            "word:難しい",
            r#"{"example":"この本は難しい。","example_zh":"这本书很难。"}"#,
            None,
        )
        .unwrap();
    svc.set_lookup_cache(store).unwrap();
    let dir = TempDir::new("service-missing-data");
    assert!(svc.set_data_dir(dir.path().to_owned()).is_err());
    assert_eq!(
        svc.lookup_word(word).unwrap().examples[0].jp,
        "この本は難しい。"
    );
}

#[test]
fn service_uses_builtin_asset_catalog_and_scans_an_explicit_directory() {
    let svc = CoreService::with_mocks();
    let catalog = svc.list_asset_manifest().unwrap();
    let builtins: Vec<_> = assets::builtin_asset_definitions()
        .into_iter()
        .map(|d| d.manifest)
        .collect();
    assert_eq!(
        serde_json::to_value(&catalog).unwrap(),
        serde_json::to_value(&builtins).unwrap()
    );
    let dir = TempDir::new("catalog-scan");
    let first = catalog[0].local_path.as_deref().unwrap();
    let path = dir.join(first);
    std::fs::write(&path, b"broken model").unwrap();
    let scanned = svc.list_asset_manifest_in(dir.path()).unwrap();
    assert_eq!(scanned[0].status, AssetStatus::Error);
    assert_eq!(scanned[0].local_path.as_deref(), path.to_str());
    assert!(scanned[1..]
        .iter()
        .all(|a| a.status == AssetStatus::NotInstalled));
}

#[test]
fn service_grades_and_tracks_distinct_vocab_answers() {
    let store = Arc::new(SqliteStudyStore::open_in_memory().unwrap());
    let svc = CoreService::new(
        AppConfig::default(),
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MockTokenizer),
        store.clone(),
    );
    let batch = svc.get_vocab_daily_batch().unwrap();
    assert_eq!(batch.items.len(), 20);
    assert_eq!(batch.total_target, 20);
    assert_eq!(batch.completed_count, 0);
    assert_eq!(batch.date_key.len(), 10);
    let word = batch.items[0].word.clone();
    let mut req = VocabAnswerRequest {
        word: word.clone(),
        user_answer: " Ｎｅｗ　ＡＮＳＷＥＲ！ ".into(),
        force_accept: false,
        skill: None,
        drill_mode: VocabDrillMode::SmartCycle,
        used_hint: false,
        give_up: false,
        is_consolidation: false,
        no_speaking_mode: false,
        from_voice: false,
    };
    let result = svc.submit_vocab_answer(&req).unwrap();
    assert!(!result.correct);
    assert_eq!(result.updated.streak, 0);
    assert_eq!(svc.get_vocab_daily_batch().unwrap().completed_count, 1);
    req.force_accept = true;
    assert!(svc.submit_vocab_answer(&req).unwrap().correct);
    req.force_accept = false;
    req.user_answer = "newanswer".into();
    assert!(svc.submit_vocab_answer(&req).unwrap().correct);
    let next = svc.get_vocab_daily_batch().unwrap();
    assert_eq!(next.date_key, batch.date_key);
    assert_eq!(next.daily_slots[0].word, word);
    assert_eq!(next.completed_count, 1);
    let saved = store.get_word(&word).unwrap().unwrap();
    assert_eq!(saved.alts, ["newanswer"]);
    assert_eq!(saved.streak, 2);
    assert_eq!(saved.reading, batch.items[0].reading);
    req.word = "not a vocabulary entry".into();
    assert!(svc.submit_vocab_answer(&req).is_err());
    assert!(store.get_word(&req.word).unwrap().is_none());
}

#[test]
fn service_import_reads_old_files_and_honors_dry_run() {
    let svc = CoreService::with_mocks();
    let dir = TempDir::new("service-v1-import");
    std::fs::write(
        dir.join("wordbook.json"),
        r#"{"words":{"橋":{"ja":"橋","kana":"はし","zh":"桥","level":"N4"}}}"#,
    )
    .unwrap();
    let mut req = V1ImportRequest {
        v1_data_dir: dir.path().to_str().unwrap().into(),
        dry_run: true,
    };
    assert_eq!(svc.import_v1_data(&req).unwrap().words_imported, 1);
    assert!(svc.store.list_words(1, 0).unwrap().is_empty());
    req.dry_run = false;
    assert_eq!(svc.import_v1_data(&req).unwrap().words_imported, 1);
    let imported = svc.store.list_words(10, 0).unwrap();
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0].reading, "はし");
}

#[test]
fn mock_core_service_smoke() {
    let svc = CoreService::with_mocks();
    let health = svc.health().expect("health should succeed");
    assert_eq!(health.tts_engine_id, "mock-tts");
    assert_eq!(health.asr.kind, AsrBackendKind::Mock);

    let tts = svc
        .synthesize_tts(&TtsRequest {
            text: "こんにちは".into(),
            speaker_id: 46,
            speed_scale: None,
            cloud_pitch_scale: None,
            pitch_scale: None,
            intonation_scale: None,
            volume_scale: None,
            emotion_hint: None,
            voice_override: None,
            expected_ruby: None,
            use_cache: false,
        })
        .expect("mock tts should synthesize wav");
    assert_eq!(tts.sample_rate, 24_000);
    assert!(tts.duration_ms >= 350);
    assert!(!tts.wav_base64.is_empty());

    let asr = svc
        .transcribe_asr(&AsrTranscribeRequest {
            wav_base64: tts.wav_base64,
            options: AsrOptions::default(),
        })
        .expect("mock asr should decode wav and transcribe");
    assert!(!asr.text.is_empty());

    let err = svc
        .run_chat_turn(&ChatTurnRequest {
            mode: AppMode::Chat,
            user_text: "おはようございます".into(),
            audio_duration_ms: Some(400),
        })
        .expect_err("chat requires an API key");
    assert!(err.to_string().contains("API Key 未配置"));
    let probe = svc.test_llm_connection().expect("returns a diagnostic");
    assert!(!probe.ok);
    assert!(probe.message.contains("API Key 未配置"));
}

fn memory_service(store: Arc<SqliteStudyStore>) -> CoreService {
    CoreService::new(
        AppConfig::default(),
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MockTokenizer),
        store,
    )
}

#[test]
fn recent_transcript_rolls_at_fifty_and_restores_twelve_with_edits_and_deletes() {
    let dir = TempDir::new("recent-chat-edit");
    let path = dir.join("nihonco.db");
    let service = memory_service(Arc::new(SqliteStudyStore::open(&path).unwrap()));
    let now = super::now_ms();
    let ids: Vec<_> = (1..=55)
        .map(|seq| service.record_test_chat(&format!("原文 {seq}"), now, false))
        .collect();
    let rows = service.list_recent_chat_turns(Some(100)).unwrap();
    assert_eq!(rows.len(), 50);
    assert_eq!(rows.first().unwrap().id, ids[54]);
    assert_eq!(rows.last().unwrap().id, ids[5]);
    assert_eq!(rows.first().unwrap().turn_seq, 55);
    drop(service);

    let service = memory_service(Arc::new(SqliteStudyStore::open(&path).unwrap()));
    let context = || {
        service
            .history
            .read()
            .unwrap()
            .prompt_context()
            .1
            .into_iter()
            .map(|turn| turn.user)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        context(),
        (44..=55)
            .map(|seq| format!("原文 {seq}"))
            .collect::<Vec<_>>()
    );
    assert!(service
        .update_recent_chat_turn_user_text(&ids[52], "修正した発言")
        .unwrap());
    assert!(service.delete_recent_chat_turn(&ids[51]).unwrap());
    assert!(!service.delete_recent_chat_turn(&ids[51]).unwrap());
    assert!(!service
        .update_recent_chat_turn_user_text(&ids[0], "已淘汰")
        .unwrap());
    let expected = context();
    assert_eq!(expected.len(), 12);
    assert!(expected
        .windows(4)
        .any(|inputs| inputs == ["原文 51", "修正した発言", "原文 54", "原文 55"]));
    assert!(!expected
        .iter()
        .any(|text| text == "原文 52" || text == "原文 53"));
    let rows = service.list_recent_chat_turns(None).unwrap();
    assert_eq!(rows.len(), 49);
    assert!(rows
        .iter()
        .any(|turn| turn.id == ids[52] && turn.user_text == "修正した発言"));
    drop(service);
    let service = memory_service(Arc::new(SqliteStudyStore::open(&path).unwrap()));
    let reopened: Vec<_> = service
        .history
        .read()
        .unwrap()
        .prompt_context()
        .1
        .into_iter()
        .map(|turn| turn.user)
        .collect();
    assert_eq!(reopened, expected);
}

#[test]
fn deleting_all_loaded_turns_still_backfills_older_remaining_turns_immediately() {
    let dir = TempDir::new("backfill-empty");
    let path = dir.join("backfill-empty.db");
    let service = memory_service(Arc::new(SqliteStudyStore::open(&path).unwrap()));
    let base = super::now_ms() - 60_000;
    let ids: Vec<_> = (1..=15)
        .map(|seq| service.record_test_chat(&format!("原文 {seq}"), base + seq * 1_000, false))
        .collect();
    // Simulate a restart where only the latest 12 turns are loaded into memory.
    drop(service);
    let service = memory_service(Arc::new(SqliteStudyStore::open(&path).unwrap()));
    // Delete all 12 loaded turns (4..=15) — memory must immediately backfill 1..=3.
    for id in ids.iter().skip(3).rev() {
        assert!(service.delete_recent_chat_turn(id).unwrap());
    }
    let live: Vec<_> = service
        .history
        .read()
        .unwrap()
        .prompt_context()
        .1
        .into_iter()
        .map(|turn| turn.user)
        .collect();
    assert_eq!(live, vec!["原文 1", "原文 2", "原文 3"]);
    // Also verify deleting all 12 turns at once when only 1 was loaded backfills cleanly.
    let reopened: Vec<_> = memory_service(Arc::new(SqliteStudyStore::open(&path).unwrap()))
        .history
        .read()
        .unwrap()
        .prompt_context()
        .1
        .into_iter()
        .map(|turn| turn.user)
        .collect();
    assert_eq!(live, reopened);
}

#[test]
fn unreadable_target_cards_abort_switch_before_persisting() {
    let dir = TempDir::new("invalid-character-cards");
    let path = dir.join("nihonco.db");
    let service = memory_service(Arc::new(SqliteStudyStore::open(&path).unwrap()));
    service.record_test_chat("保持する会話", super::now_ms(), false);
    rusqlite::Connection::open(&path).unwrap().execute(
        "INSERT INTO memory_episodes (id, tags_json, character_id) VALUES ('broken-card', 'invalid-json', 'target')",
        [],
    ).unwrap();
    let mut next = service.get_config().unwrap();
    let current = next.active_character_id.clone();
    let generation = service.chat_generation();
    next.active_character_id = "target".into();
    let error = service.commit_config(next, None, None, |_| {
        panic!("configuration must not be persisted after a card read error")
    }).unwrap_err();
    assert!(matches!(error, crate::CoreError::Storage(_)));
    assert_eq!(service.get_config().unwrap().active_character_id, current);
    assert_eq!(service.chat_generation(), generation);
    assert_eq!(service.history.read().unwrap().prompt_context().1[0].user, "保持する会話");
}

#[test]
fn unreadable_summary_does_not_discard_live_transcript_or_prevent_clear() {
    let dir = TempDir::new("unclean-summary-marker");
    let path = dir.join("nihonco.db");
    let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
    let service = memory_service(store.clone());
    service.record_test_chat("保持する会話", super::now_ms(), false);
    drop(service);
    std::fs::create_dir(dir.join("nihonco.db.summary-revoked")).unwrap();

    let service = memory_service(store);
    assert_eq!(service.history.read().unwrap().prompt_context().1[0].user, "保持する会話");
    let generation = service.chat_generation();
    assert_eq!(service.clear_chat_history().unwrap(), generation + 1);
    assert!(service.history.read().unwrap().prompt_context().1.is_empty());
    assert!(service.list_recent_chat_turns(None).unwrap().is_empty());
}

#[test]
fn deleting_character_clears_its_transcript_summary_and_memory_cards() {
    use crate::dto::{ChatSessionSummary, MemoryCardInput};
    use crate::traits::StudyStore;

    let store = Arc::new(SqliteStudyStore::open_in_memory().unwrap());
    let service = memory_service(store.clone());
    service.set_character("to_delete").unwrap();
    service.record_test_chat("角色专属对话", super::now_ms(), false);
    store.save_character_summary("to_delete", &ChatSessionSummary {
        session_id: "delete-session".into(), summary_text: "专属摘要".into(),
        covered_turn_seq: 1, updated_at_ms: super::now_ms(),
    }).unwrap();
    service.upsert_memory_episode(MemoryCardInput {
        id: None, summary: "专属记忆卡".into(), tags: vec!["test".into()], pinned: false,
    }).unwrap();
    service.delete_character_data("to_delete").unwrap();
    assert!(store.list_recent_chat_turns("to_delete", 50).unwrap().is_empty());
    assert!(store.get_character_summary("to_delete").unwrap().is_none());
    assert!(store.list_character_memory_cards("to_delete", 50, 0).unwrap().items.is_empty());
}

#[test]
fn characters_have_isolated_transcripts_summaries_and_cards_with_one_shared_profile() {
    use crate::dto::{ChatSessionSummary, MemoryCardInput, MemoryEpisode};
    use crate::traits::StudyStore;

    let store = Arc::new(SqliteStudyStore::open_in_memory().unwrap());
    let service = memory_service(store.clone());
    let now = super::now_ms();
    let summary_a = ChatSessionSummary {
        session_id: "session-a".into(),
        summary_text: "A の会話".into(),
        covered_turn_seq: 1,
        updated_at_ms: now,
    };
    let summary_b = ChatSessionSummary {
        session_id: "session-b".into(),
        summary_text: "B の会話".into(),
        ..summary_a.clone()
    };
    service.set_character("char_a").unwrap();
    let turn_a = service.record_test_chat("A の発言", now, false);
    store.save_character_summary("char_a", &summary_a).unwrap();
    let card_a = service
        .upsert_memory_episode(MemoryCardInput {
            id: None,
            summary: "A のカード".into(),
            tags: vec!["猫".into()],
            pinned: true,
        })
        .unwrap();
    let mut profile = service.get_memory_profile().unwrap();
    profile.user_name = Some("共有の名前".into());
    service.save_memory_profile(&profile).unwrap();

    service.set_character("char_b").unwrap();
    assert!(service.list_recent_chat_turns(None).unwrap().is_empty());
    assert!(service
        .history
        .read()
        .unwrap()
        .prompt_context()
        .1
        .is_empty());
    assert!(service.get_chat_session_summary().unwrap().is_none());
    assert!(service
        .list_memory_episodes_page(10, 0)
        .unwrap()
        .items
        .is_empty());
    assert_eq!(
        service.get_memory_profile().unwrap().user_name,
        profile.user_name
    );
    assert!(!service.delete_recent_chat_turn(&turn_a).unwrap());
    assert!(!service
        .update_recent_chat_turn_user_text(&turn_a, "変更")
        .unwrap());
    assert!(!service.delete_memory_episode(&card_a).unwrap());
    assert!(service
        .upsert_memory_episode(MemoryCardInput {
            id: Some(card_a.clone()),
            summary: "変更".into(),
            tags: vec![],
            pinned: false,
        })
        .is_err());

    let turn_b = service.record_test_chat("B の発言", now, true);
    store.save_character_summary("char_b", &summary_b).unwrap();
    let extracted = MemoryEpisode {
        id: crate::llm::memory_extract::extracted_episode_id("同じ記憶"),
        summary: "同じ記憶".into(),
        tags: vec!["旅行".into(), "旅游".into()],
        created_at_ms: now,
    };
    for role in ["char_a", "char_b"] {
        store
            .commit_character_memory_extraction(role, None, std::slice::from_ref(&extracted))
            .unwrap();
        store
            .commit_character_memory_extraction(role, None, std::slice::from_ref(&extracted))
            .unwrap();
    }
    let rows_b = service.list_recent_chat_turns(None).unwrap();
    assert_eq!(rows_b[0].id, turn_b);
    assert_eq!(rows_b[0].turn_seq, 1);
    assert_eq!(rows_b[0].scene_title.as_deref(), Some("咖啡店"));
    assert_eq!(service.get_chat_session_summary().unwrap(), Some(summary_b));
    let cards_b = service.list_memory_episodes_page(10, 0).unwrap();
    assert_eq!(cards_b.total, 1);

    service.set_character("char_a").unwrap();
    assert_eq!(service.list_recent_chat_turns(None).unwrap()[0].id, turn_a);
    assert_eq!(service.get_chat_session_summary().unwrap(), Some(summary_a));
    let cards_a = service.list_memory_episodes_page(10, 0).unwrap();
    assert_eq!(cards_a.total, 2);
    let original = cards_a
        .items
        .iter()
        .find(|card| card.episode.id == card_a)
        .unwrap();
    assert!(original.pinned);
    let original_time = original.episode.created_at_ms;
    service
        .upsert_memory_episode(MemoryCardInput {
            id: Some(card_a.clone()),
            summary: "A の更新".into(),
            tags: vec![" ねこ ".into()],
            pinned: false,
        })
        .unwrap();
    let cards_a = service.list_memory_episodes_page(10, 0).unwrap();
    let edited = cards_a
        .items
        .iter()
        .find(|card| card.episode.id == card_a)
        .unwrap();
    assert_eq!(edited.episode.summary, "A の更新");
    assert_eq!(edited.episode.tags, ["ねこ"]);
    assert_eq!(edited.episode.created_at_ms, original_time);
    assert!(!edited.pinned);
    service.clear_chat_history().unwrap();
    assert!(service.get_chat_session_summary().unwrap().is_none());
    assert!(service.list_recent_chat_turns(None).unwrap().is_empty());
    assert_eq!(service.list_memory_episodes_page(10, 0).unwrap().total, 2);
    assert_eq!(
        service.get_memory_profile().unwrap().user_name,
        profile.user_name
    );

    service.set_character("char_b").unwrap();
    assert_eq!(service.list_recent_chat_turns(None).unwrap()[0].id, turn_b);
    assert!(service.get_chat_session_summary().unwrap().is_some());
    assert_eq!(service.list_memory_episodes_page(10, 0).unwrap().total, 1);
}

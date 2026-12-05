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
        .record(admission, "古い会話", &response, false);
    let history = svc.history.read().unwrap();
    assert!(history.prompt_context().1.is_empty());
    assert!(
        history
            .recent_memory_users
            .snapshot(MemoryExtractionKind::Manual, None)
            .is_empty()
    );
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

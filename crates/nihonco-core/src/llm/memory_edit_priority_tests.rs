use super::*;

const OLD_TRIP: &str = "昨天和小林去了京都";
const SAME_TRIP: &str = "昨日跟小林去京都玩";
const OTHER_TRIP: &str = "昨天和小林去了奈良";

fn episode(index: usize, summary: &str) -> Value {
    json!({"source_index":index,"op":"add","type":"episode","data":{"summary":summary},"confidence":0.95})
}

fn level(index: usize, target: &str) -> Value {
    json!({"source_index":index,"op":"update","type":"profile","key":"level","value":target,"confidence":0.95})
}

fn extraction(changes: Vec<Value>) -> Reply {
    Reply::completion(&json!({"patches": changes}).to_string())
}

fn set_target(core: &CoreService, value: &str) {
    let mut profile = core.get_memory_profile().unwrap();
    profile.jlpt_target = Some(value.into());
    core.save_memory_profile_if_current(&profile, profile.updated_at_ms)
        .unwrap();
}

fn register_trip(store: &SqliteStudyStore) {
    store
        .append_memory_episode(&MemoryEpisode {
            id: "fixture-trip".into(),
            summary: OLD_TRIP.into(),
            tags: vec![],
            created_at_ms: 0,
        })
        .unwrap();
}

#[test]
fn queued_admitted_and_new_turns_in_one_batch_use_their_own_edit_revisions() {
    let (base, server) = mock_http(vec![
        Reply::completion("はい。"),
        Reply::completion("はい。"),
        extraction(vec![level(1, "N3"), level(0, "N2")]),
    ]);
    let (core, _) = service(base);
    set_auto(&core, true);
    // Chat was accepted before the edit, but its worker only starts afterwards.
    let old = core.admit_chat_turn();
    set_target(&core, "N1");
    core.run_admitted_chat_turn(
        &ChatTurnRequest {
            mode: AppMode::Chat,
            user_text: "我的目标是 N2".into(),
            audio_duration_ms: None,
        },
        old,
    )
    .unwrap();
    chat(&core, AppMode::Chat, "我的目标是 N3");
    let candidate = start(&core, MemoryExtractionKind::Auto).generate().unwrap();
    assert!(core.apply_memory_extraction(candidate).unwrap());
    assert_eq!(
        core.get_memory_profile().unwrap().jlpt_target.as_deref(),
        Some("N3")
    );
    server.join().unwrap();
}

#[test]
fn inflight_profile_edit_protects_only_the_changed_field() {
    let (base, server) = mock_http(vec![
        Reply::completion("はい。"),
        extraction(vec![
            level(0, "N2"),
            json!({"source_index":0,"op":"add","type":"profile","key":"interests","value":"音乐","confidence":0.9}),
        ]),
    ]);
    let (core, _) = service(base);
    chat(&core, AppMode::Chat, "我的目标是 N2，也喜欢音乐");
    let result = start(&core, MemoryExtractionKind::Manual)
        .generate()
        .unwrap();
    set_target(&core, "N1");
    core.apply_memory_extraction(result).unwrap();
    let profile = core.get_memory_profile().unwrap();
    assert_eq!(profile.jlpt_target.as_deref(), Some("N1"));
    assert_eq!(profile.interests, ["音乐"]);
    server.join().unwrap();
}

#[test]
fn retry_after_rollback_protects_target_but_keeps_unrelated_episode() {
    let reply = || extraction(vec![level(0, "N2"), episode(0, OTHER_TRIP)]);
    let (base, server) = mock_http(vec![Reply::completion("はい。"), reply(), reply()]);
    let dir = TempDir::new("priority-rollback");
    let path = dir.join("priority.db");
    let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
    let core = service_with_store(base, store.clone());
    set_auto(&core, true);
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch("CREATE TRIGGER deny BEFORE INSERT ON memory_episodes BEGIN SELECT RAISE(ABORT,'fixture'); END").unwrap();
    chat(&core, AppMode::Chat, "我的目标是 N2，昨天和小林去了奈良");
    let request = || start(&core, MemoryExtractionKind::Auto).generate().unwrap();
    assert!(core.apply_memory_extraction(request()).is_err());
    set_target(&core, "N1");
    db.execute_batch("DROP TRIGGER deny").unwrap();
    core.apply_memory_extraction(request()).unwrap();
    assert_eq!(
        core.get_memory_profile().unwrap().jlpt_target.as_deref(),
        Some("N1")
    );
    assert_eq!(core.list_memory_episodes(1).unwrap()[0].summary, OTHER_TRIP);
    assert_eq!(core.memory_work_status().unwrap().auto_extract_pending, 0);
    server.join().unwrap();
}

#[test]
fn deletion_before_snapshot_or_during_generation_keeps_the_unrelated_candidate_and_later_retelling()
{
    for delete_first in [true, false] {
        let (base, server) = mock_http(vec![
            Reply::completion("はい。"),
            Reply::completion("はい。"),
            extraction(vec![episode(0, SAME_TRIP), episode(1, OTHER_TRIP)]),
            Reply::completion("はい。"),
            extraction(vec![episode(0, SAME_TRIP)]),
        ]);
        let (core, store) = service(base);
        set_auto(&core, true);
        register_trip(&store);
        chat(&core, AppMode::Chat, SAME_TRIP);
        chat(&core, AppMode::Chat, OTHER_TRIP);
        if delete_first {
            assert!(core.delete_memory_episode("fixture-trip").unwrap());
        }
        let result = start(&core, MemoryExtractionKind::Auto).generate().unwrap();
        if !delete_first {
            assert!(core.delete_memory_episode("fixture-trip").unwrap());
        }
        core.apply_memory_extraction(result).unwrap();
        let remaining = core.list_memory_episodes(10).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].summary, OTHER_TRIP);
        chat(&core, AppMode::Chat, SAME_TRIP);
        core.extract_memory_from_recent().unwrap();
        assert_eq!(core.list_memory_episodes_page(10, 0).unwrap().total, 2);
        server.join().unwrap();
    }
}

#[test]
fn deleted_episode_protection_survives_rollback_and_mixes_with_new_sources() {
    let (base, server) = mock_http(vec![
        Reply::completion("はい。"),
        extraction(vec![episode(0, "旧措辞的京都行程")]),
        Reply::completion("はい。"),
        extraction(vec![episode(0, "重新措辞的京都行程"), episode(1, OTHER_TRIP)]),
    ]);
    let dir = TempDir::new("delete-priority-rollback");
    let path = dir.join("priority.db");
    let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
    let core = service_with_store(base, store.clone());
    register_trip(&store);
    set_auto(&core, true);
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch("CREATE TRIGGER deny BEFORE INSERT ON memory_episodes BEGIN SELECT RAISE(ABORT,'fixture'); END").unwrap();
    chat(&core, AppMode::Chat, SAME_TRIP);
    let request = || start(&core, MemoryExtractionKind::Auto).generate().unwrap();
    assert!(core.apply_memory_extraction(request()).is_err());
    assert!(core.delete_memory_episode("fixture-trip").unwrap());
    db.execute_batch("DROP TRIGGER deny").unwrap();
    chat(&core, AppMode::Chat, OTHER_TRIP);
    core.apply_memory_extraction(request()).unwrap();
    let episodes = core.list_memory_episodes(10).unwrap();
    assert_eq!(episodes.len(), 1);
    assert_eq!(episodes[0].summary, OTHER_TRIP);
    server.join().unwrap();
}

#[test]
fn changed_v1_import_invalidates_old_draft_and_old_target_but_noop_import_preserves_revision() {
    let (base, server) = mock_http(vec![
        Reply::completion("はい。"),
        extraction(vec![level(0, "N2")]),
    ]);
    let (core, _) = service(base);
    chat(&core, AppMode::Chat, "我的目标是 N2");
    let mut stale = core.get_memory_profile().unwrap();
    let dir = TempDir::new("priority-v1");
    std::fs::write(
        dir.join("persona.json"),
        r#"{"profile":{"level":"N1","interests":["音乐"]}}"#,
    )
    .unwrap();
    let mut request = crate::dto::V1ImportRequest {
        v1_data_dir: dir.path().to_string_lossy().into(),
        dry_run: true,
    };
    core.import_v1_data(&request).unwrap();
    assert_eq!(
        core.get_memory_profile().unwrap().updated_at_ms,
        stale.updated_at_ms
    );
    request.dry_run = false;
    core.import_v1_data(&request).unwrap();
    let version = core.get_memory_profile().unwrap().updated_at_ms;
    assert!(version > stale.updated_at_ms);
    core.import_v1_data(&request).unwrap();
    assert_eq!(core.get_memory_profile().unwrap().updated_at_ms, version);
    stale.user_name = Some("小明".into());
    assert!(matches!(
        core.save_memory_profile_if_current(&stale, stale.updated_at_ms),
        Err(crate::CoreError::MemoryProfileConflict)
    ));
    core.extract_memory_from_recent().unwrap();
    assert_eq!(
        core.get_memory_profile().unwrap().jlpt_target.as_deref(),
        Some("N1")
    );
    assert_eq!(core.get_memory_profile().unwrap().interests, ["音乐"]);
    server.join().unwrap();
}

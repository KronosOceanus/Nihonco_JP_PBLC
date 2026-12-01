use super::{config, mock_http, AppConfig, CoreService, MarkingTokenizer, Reply};
use crate::error::CoreError;
use crate::jp::lookup::LookupCache;
use crate::service::{MockAsrEngine, MockTtsEngine};
use crate::storage::SqliteStudyStore;
use crate::test_support::TempDir;
use std::{path::Path, sync::Arc};

fn load_words(svc: &CoreService) {
    svc.set_data_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data"))
        .unwrap();
}

fn service(config: AppConfig, store: Arc<SqliteStudyStore>) -> CoreService {
    let svc = CoreService::new(
        config,
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MarkingTokenizer),
        store,
    );
    load_words(&svc);
    svc
}

#[test]
fn creates_refreshes_and_reads_durable_sqlite_examples_offline() {
    let (base, server) = mock_http(vec![
        Reply::completion(r#"{"example":"公園で遊ぶ。","example_zh":"在公园玩。"}"#),
        Reply::completion("```json\n{\"example\":\" 映画を見る。 \",\"example_zh\":\" 看电影。 \",\"level\":\"N1\"}\n```"),
        Reply::completion(r#"{"example":"午後は映画を見ます。","example_zh":"下午看电影。"}"#),
    ]);
    let directory = TempDir::new("enrich");
    let path = directory.join("nihonco.db");
    let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
    let svc = service(
        AppConfig {
            llm: config(base),
            ..Default::default()
        },
        store.clone(),
    );
    svc.set_lookup_cache(store.clone()).unwrap();

    assert!(svc.lookup_word("映画").unwrap().examples.is_empty());
    let first = svc.enrich_word(" 映画 ").unwrap();
    assert_eq!(first.base_form, "映画");
    assert_eq!(first.examples.len(), 1);
    assert_eq!(first.examples[0].jp, "映画を見る。");
    assert_eq!(first.examples[0].zh, "看电影。");
    assert_eq!(
        first.examples[0].ruby[0].reading.as_deref(),
        Some("ふりがな")
    );
    assert_eq!(
        svc.lookup_word("映画").unwrap().examples[0].jp,
        "映画を見る。"
    );
    assert_eq!(
        svc.enrich_word("映画").unwrap().examples[0].jp,
        "午後は映画を見ます。"
    );

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    let first_user = requests[0].1["messages"][1]["content"].as_str().unwrap();
    let target: serde_json::Value = serde_json::from_str(first_user).unwrap();
    assert_eq!(target["word"], "映画");
    assert_eq!(target["jlpt_level"], first.jlpt_level.as_deref().unwrap());
    assert!(requests[1].1["messages"][1]["content"]
        .as_str()
        .unwrap()
        .contains("请重写"));
    assert_eq!(requests[2].1["messages"][1]["content"], first_user);

    let read_now = |now| store.get_enrich_cache("word:映画", now).unwrap();
    let payload: serde_json::Value = serde_json::from_str(&read_now(0).unwrap()).unwrap();
    assert_eq!(payload["level"], target["jlpt_level"]);
    assert_eq!(payload["example_zh"], "下午看电影。");
    assert!(read_now(i64::MAX).is_none(), "the cache row should expire");
    drop(svc);
    drop(store);

    let store = Arc::new(SqliteStudyStore::open(path).unwrap());
    let offline = service(AppConfig::default(), store.clone());
    offline.set_lookup_cache(store).unwrap();
    assert_eq!(
        offline.lookup_word("映画").unwrap().examples[0].jp,
        "午後は映画を見ます。"
    );
}

#[test]
fn rejects_invalid_generation_without_writing_then_preserves_valid_cache_on_failed_refresh() {
    let (base, server) = mock_http(vec![
        Reply::completion("not json"),
        Reply::completion(r#"{"example":"公園で遊ぶ。","example_zh":"在公园玩。"}"#),
        Reply::completion(r#"{"example":"映画を見る。","example_zh":"看电影。"}"#),
        Reply::completion(r#"{"example":"映画を見る。","example_zh":" "}"#),
        Reply::completion(r#"{"example":"这个映画很有趣。","example_zh":"这部电影很有意思。"}"#),
    ]);
    let store = Arc::new(SqliteStudyStore::open_in_memory().unwrap());
    let svc = service(
        AppConfig {
            llm: config(base),
            ..Default::default()
        },
        store.clone(),
    );
    svc.set_lookup_cache(store.clone()).unwrap();
    assert!(matches!(svc.enrich_word("映画"), Err(CoreError::Llm(_))));
    assert!(store.get_enrich_cache("word:映画", 0).unwrap().is_none());
    assert!(svc.lookup_word("映画").unwrap().examples.is_empty());

    svc.enrich_word("映画").unwrap();
    let previous = store.get_enrich_cache("word:映画", 0).unwrap().unwrap();
    assert!(matches!(svc.enrich_word("映画"), Err(CoreError::Llm(_))));
    assert_eq!(
        store.get_enrich_cache("word:映画", 0).unwrap(),
        Some(previous)
    );
    assert_eq!(
        svc.lookup_word("映画").unwrap().examples[0].jp,
        "映画を見る。"
    );
    assert_eq!(server.join().unwrap().len(), 5);
}

#[test]
fn rejects_unknown_words_before_llm_and_allows_read_only_cache() {
    struct ReadOnly;
    impl LookupCache for ReadOnly {
        fn get_enrich_cache(&self, _: &str, _: i64) -> crate::error::CoreResult<Option<String>> {
            Ok(None)
        }
    }

    let svc = CoreService::with_mocks();
    assert!(matches!(svc.enrich_word("映画"), Err(CoreError::Config(_))));
    load_words(&svc);
    assert!(matches!(
        svc.enrich_word("架空語ほげ"),
        Err(CoreError::NotFound(_))
    ));
    let (base, server) = mock_http(vec![Reply::completion(
        r#"{"example":"映画を見る。","example_zh":"看电影。"}"#,
    )]);
    svc.set_lookup_cache(Arc::new(ReadOnly)).unwrap();
    svc.update_config(AppConfig {
        llm: config(base),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        svc.enrich_word("映画").unwrap().examples[0].jp,
        "映画を見る。"
    );
    assert!(svc.lookup_word("映画").unwrap().examples.is_empty());
    assert_eq!(server.join().unwrap().len(), 1);
}

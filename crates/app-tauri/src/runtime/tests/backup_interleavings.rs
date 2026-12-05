use super::*;
use crate::runtime::backup::probe::{self, Phase};
use crate::test_http::Receiver;
use nihonco_core::dto::{ScreenPeekRequest, V1ImportRequest};
use std::sync::mpsc;

fn inspect(path: &Path, expected_peeks: usize) {
    let store = SqliteStudyStore::open(path).unwrap();
    store.integrity_check().unwrap();
    assert_eq!(store.count_words().unwrap(), 1);
    let word = store.get_word("猫").unwrap().unwrap();
    assert_eq!(word.streak, 42);
    assert_eq!(word.gloss_zh, "x".repeat(256 * 1024));
    let patterns = store.list_patterns(10, 0).unwrap();
    assert_eq!(patterns.len(), 1);
    assert_eq!((&*patterns[0].id, patterns[0].streak), ("p1", 7));
    let episodes = store.list_memory_episodes(10).unwrap();
    assert_eq!(episodes.len(), 1);
    assert_eq!(episodes[0].id, "v1:e1");
    assert_eq!(episodes[0].summary, "fixture episode");
    assert_eq!(
        store.get_memory_profile().unwrap().user_name.as_deref(),
        Some("fixture profile")
    );
    let logs = store.list_recent_logs(10).unwrap();
    assert_eq!(logs.len(), expected_peeks);
    for log in logs {
        assert_eq!(log.category, "peek");
        let data: serde_json::Value = serde_json::from_str(&log.message).unwrap();
        assert_eq!(data["hasWindowTitle"], false);
        assert!(data["vocabPickCount"].is_number());
    }
}

#[test]
fn desktop_backup_with_real_peek_writes_at_four_copy_phases() {
    for (case, at) in [
        ("normal", None),
        ("before-checkpoint", Some(Phase::BeforeCheckpoint)),
        ("mid-copy", Some(Phase::Copying)),
        ("before-second-check", Some(Phase::BeforeWalRecheck)),
    ] {
        let dir = TestDir::new();
        let state = app_state(&dir.0);
        let endpoint = Receiver::new();
        let mut cfg = state.core.get_config().unwrap();
        cfg.llm.base_url = endpoint.address.clone();
        cfg.llm.api_key = "synthetic-main".into();
        state.core.update_config(cfg).unwrap();
        fs::write(dir.0.join("wordbook.json"), r#"{"words":{}}"#).unwrap();
        fs::write(
            dir.0.join("patternbook.json"),
            r#"{"words":{"p1":{"pattern":"〜です","streak":7}}}"#,
        )
        .unwrap();
        fs::write(dir.0.join("persona.json"), r#"{"profile":{"nickname":"fixture profile"},"episodes":[{"id":"e1","summary":"fixture episode"}]}"#).unwrap();
        state
            .core
            .import_v1_data(&V1ImportRequest {
                v1_data_dir: dir.0.to_string_lossy().into_owned(),
                dry_run: false,
            })
            .unwrap();
        let mut entry = word("猫");
        entry.streak = 42;
        entry.gloss_zh = "x".repeat(256 * 1024);
        state.store.upsert_word(&entry).unwrap();

        let dest = dir.0.join("exports");
        let prior = state.export_data_backup(&dest).unwrap();
        let prior_db = prior.join("nihonco.db");
        let prior_bytes = fs::read(&prior_db).unwrap();
        let source = dir.0.join("nihonco.db");
        let length = fs::metadata(&source).unwrap().len();
        let (start, wait) = mpsc::channel();
        let (completed, done) = mpsc::channel();
        let core = state.core.clone();
        let writer = thread::spawn(move || {
            if at.is_some() {
                wait.recv_timeout(Duration::from_secs(10)).unwrap();
                let response = core
                    .run_screen_peek(&ScreenPeekRequest {
                        image_base64_jpeg: "/9j/".into(),
                        window_title: None,
                        user_hint: None,
                    })
                    .unwrap();
                let logs = core.list_recent_logs(10).unwrap();
                assert_eq!(logs[0].id, response.turn_id);
                completed.send(()).unwrap();
            }
        });
        let candidate = dir.0.join("candidate.db");
        let save_copy = candidate.clone();
        let mut triggered = false;
        probe::set(Some(Box::new(move |phase, path| {
            if !triggered && Some(phase) == at {
                if phase == Phase::Copying {
                    let copied = fs::metadata(path).unwrap().len();
                    assert!(copied > 0 && copied < length);
                    println!("mid-copy bytes={copied}/{length}");
                }
                start.send(()).unwrap();
                done.recv_timeout(Duration::from_secs(10)).unwrap();
                triggered = true;
            }
            if phase == Phase::BeforeWalRecheck {
                fs::copy(path, &save_copy).unwrap();
            }
        })));
        let result = state.export_data_backup(&dest);
        probe::set(None);
        writer.join().unwrap();
        let writes = usize::from(at.is_some());
        assert_eq!(endpoint.finish().len(), writes);
        let published = matches!(at, None | Some(Phase::BeforeCheckpoint));
        let copied_peeks = usize::from(at == Some(Phase::BeforeCheckpoint));
        if published {
            let published_dir = result.as_ref().unwrap();
            assert_eq!(fs::read_dir(published_dir).unwrap().count(), 2);
            assert_eq!(
                fs::read(published_dir.join("nihonco.db")).unwrap(),
                fs::read(&candidate).unwrap()
            );
            inspect(&published_dir.join("nihonco.db"), copied_peeks);
        } else {
            assert!(result.unwrap_err().to_string().contains("待落盘"));
        }
        let dirs: Vec<_> = fs::read_dir(&dest)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(dirs.len(), 1 + usize::from(published));
        assert!(dirs
            .iter()
            .all(|n| !n.to_string_lossy().ends_with(".incomplete")));
        assert_eq!(fs::read(&prior_db).unwrap(), prior_bytes);
        drop(state);
        inspect(&source, writes);
        inspect(&prior_db, 0);
        inspect(&candidate, copied_peeks);
        if let Some(root) = std::env::var_os("NIHONCO_BACKUP_EVIDENCE_DIR") {
            let evidence = Path::new(&root).join(case);
            fs::create_dir(&evidence).unwrap();
            for (db, name) in [
                (&source, "source.db"),
                (&prior_db, "prior.db"),
                (&candidate, "candidate.db"),
            ] {
                fs::copy(db, evidence.join(name)).unwrap();
            }
            if published {
                let current = fs::read_dir(dest)
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .find(|p| p != &prior)
                    .unwrap();
                fs::copy(current.join("nihonco.db"), evidence.join("published.db")).unwrap();
            }
        }
        println!("{case}: published={published} dirs={} incomplete=0 source/candidate/prior quick_check=ok peeks={writes}/{copied_peeks}/0; words/patterns/episodes/profile=1/1/1/1 streak=42/7 prior bytes equal", dirs.len());
    }
}

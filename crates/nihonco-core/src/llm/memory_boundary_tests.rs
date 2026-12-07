use super::*;
use crate::service::MockTokenizer;
use crate::{MemoryExtractionKind, MemoryExtractionStart, SessionSummaryKind};

fn service(cfg: &AppConfig, store: Arc<SqliteStudyStore>) -> CoreService {
    CoreService::new(
        cfg.clone(),
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MockTokenizer),
        store,
    )
}

fn say(core: &CoreService, text: &str) -> CoreResult<()> {
    core.run_chat_turn(&ChatTurnRequest {
        mode: AppMode::Chat,
        user_text: text.into(),
        audio_duration_ms: None,
    })
    .map(|_| ())
}

fn summary(core: &CoreService) -> crate::SessionSummarySnapshot {
    core.snapshot_session_summary(SessionSummaryKind::Prefix)
        .unwrap()
}

#[test]
fn receiver_switch_isolates_idle_summaries_and_extraction_backlogs() {
    for old in ["local", "cloud-a"] {
        for auto in [false, true] {
            let turns = if auto { 4 } else { 1 };
            let mut replies: Vec<_> = (0..turns)
                .map(|_| Reply::completion("了解です。"))
                .collect();
            replies.push(Reply::completion(r#"{"summary":"旧站续聊背景"}"#));
            replies.push(Reply::completion(r#"{"patches":[]}"#));
            replies.push(Reply::completion("はい。"));
            replies.push(Reply::completion(r#"{"summary":"旧任务迟到"}"#));
            let original = TcpListener::bind("127.0.0.1:0").unwrap();
            let (base, server) = mock_http_on(original.try_clone().unwrap(), replies);
            let target = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut cfg = AppConfig {
                llm: config(base),
                auto_extract_memory: auto,
                ..Default::default()
            };
            if old == "local" {
                cfg.llm.base_url = cfg.llm.base_url.replace("127.0.0.1", "localhost");
            }
            cfg.llm.model = old.into();
            let dir = TempDir::new("memory-receiver");
            let path = dir.join("chat.db");
            let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
            let core = service(&cfg, store.clone());
            for n in 0..turns {
                say(&core, &format!("旧站旅行计划第{n}次。")).unwrap();
            }
            let kind = if auto {
                MemoryExtractionKind::Auto
            } else {
                MemoryExtractionKind::Manual
            };
            let gen = core.chat_generation();
            cfg.llm.model = "another-model".into();
            core.update_config(cfg.clone()).unwrap();
            assert_eq!(gen, core.chat_generation());
            assert_eq!(
                core.memory_work_status().unwrap().auto_extract_pending,
                if auto { 4 } else { 0 }
            );
            core.fill_test_chat_window();
            let saved = summary(&core).generate().unwrap();
            let MemoryExtractionStart::Ready(batch) =
                core.snapshot_memory_extraction(kind).unwrap()
            else {
                panic!()
            };
            let late_extraction = batch.generate().unwrap();
            drop(late_extraction); // leave the original pending turns unconsumed
            let MemoryExtractionStart::Ready(unsent) =
                core.snapshot_memory_extraction(kind).unwrap()
            else {
                panic!()
            };
            assert!(core.apply_session_summary(saved).unwrap());
            say(&core, "旧站行程仍待安排。").unwrap();
            core.fill_test_chat_window();
            let pending = core.memory_work_status().unwrap();
            assert!(pending.prefix_summary_due);
            assert_eq!(pending.auto_extract_pending, if auto { 5 } else { 0 });
            let late = summary(&core);
            let stale_result = summary(&core).generate().unwrap();
            let sent = server.join().unwrap();
            for (_, req) in &sent[turns..turns + 2] {
                assert_eq!(req["model"], "another-model");
                assert!(req["messages"].to_string().contains("旧站旅行计划"));
            }
            let stored = store.get_chat_session_summary().unwrap().unwrap();
            cfg.llm = config(format!("http://{}/v1", target.local_addr().unwrap()));
            core.update_config(cfg.clone()).unwrap();
            assert!(!core.apply_session_summary(stale_result).unwrap());
            assert!(matches!(
                late.generate(),
                Err(crate::CoreError::InvalidInput(_))
            ));
            assert!(matches!(
                unsent.generate(),
                Err(crate::CoreError::InvalidInput(_))
            ));
            original.set_nonblocking(true).unwrap();
            assert_eq!(
                original.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            for check in [MemoryExtractionKind::Manual, MemoryExtractionKind::Auto] {
                assert!(matches!(
                    core.snapshot_memory_extraction(check).unwrap(),
                    MemoryExtractionStart::Empty
                ));
            }
            assert!(core
                .snapshot_session_summary(SessionSummaryKind::Prefix)
                .is_none());
            let status = core.memory_work_status().unwrap();
            assert!(!status.prefix_summary_due);
            assert_eq!(status.auto_extract_pending, 0);
            target.set_nonblocking(true).unwrap();
            assert_eq!(
                target.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            assert_eq!(store.get_chat_session_summary().unwrap(), Some(stored));
            let (_, probe) = mock_http_on(
                target,
                vec![
                    Reply::completion("はい。"),
                    Reply::completion("はい。"),
                    Reply::completion(r#"{"patches":[]}"#),
                ],
            );
            say(&core, "初めまして。").unwrap();
            drop(core);
            drop(store);
            let restarted = service(&cfg, Arc::new(SqliteStudyStore::open(&path).unwrap()));
            say(&restarted, "新しい相談です。").unwrap();
            assert!(restarted
                .snapshot_session_summary(SessionSummaryKind::Prefix)
                .is_none());
            let MemoryExtractionStart::Ready(fresh) =
                restarted.snapshot_memory_extraction(kind).unwrap()
            else {
                panic!()
            };
            assert!(restarted
                .apply_memory_extraction(fresh.generate().unwrap())
                .unwrap());
            let probe = probe.join().unwrap();
            assert_eq!(probe.len(), 3);
            assert!(probe
                .iter()
                .all(|(_, req)| !req["messages"].to_string().contains("旧站")));
            for (_, req) in &probe[2..] {
                assert!(req["messages"].to_string().contains("新しい相談"));
            }
            println!("{old}->cloud-b auto={auto} auto-pending={} same-site summary=2 extraction=1 revoked old/new sends=0/0 idle summary/extraction=0/0 new-site live+restart chat=2 summary/extraction=0/1 old markers=0", pending.auto_extract_pending);
        }
    }
}

#[test]
fn late_privacy_disclosure_survives_database_reopen_and_write_errors() {
    const SAVED: &str = "商定的代称是 ORCHID-741。";
    for case in ["hit", "miss", "delete-denied", "both-denied"] {
        let blocked = case == "both-denied";
        let hit = case != "miss";
        let dir = TempDir::new("memory-revocation");
        let path = dir.join("chat.db");
        let mut replies = vec![
            Reply::completion("はい。"),
            Reply::completion(&json!({"summary": SAVED}).to_string()),
            Reply::completion("はい。"),
            Reply::completion(r#"{"summary":"此前的安排待确认。"}"#),
        ];
        if !blocked {
            replies.push(Reply::completion("はい。"));
        }
        replies.extend([
            Reply::completion("はい。"),
            Reply::completion(r#"{"summary":"讨论新的行程。"}"#),
            Reply::completion(r#"{"patches":[]}"#),
        ]);
        let (base, server) = mock_http(replies);
        let cfg = AppConfig {
            llm: config(base),
            auto_extract_memory: true,
            ..Default::default()
        };
        let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
        let core = service(&cfg, store.clone());
        say(&core, "相談したい予定がある。").unwrap();
        core.fill_test_chat_window();
        assert!(core
            .apply_session_summary(summary(&core).generate().unwrap())
            .unwrap());
        assert_eq!(
            store
                .get_chat_session_summary()
                .unwrap()
                .unwrap()
                .summary_text,
            SAVED
        );
        drop(core);
        drop(store);
        let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
        let core = service(&cfg, store.clone());
        say(&core, "続きを相談しよう。").unwrap();
        core.fill_test_chat_window();
        let late = summary(&core).generate().unwrap();
        if case.ends_with("denied") {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TRIGGER deny_delete BEFORE DELETE ON chat_session_summary BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
            if blocked {
                conn.execute_batch("CREATE TRIGGER deny_update BEFORE UPDATE ON chat_session_summary BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
            }
        }
        let label = if hit {
            "我的密码是 ORCHID-741"
        } else {
            "我的密码是 UNRELATED-639"
        };
        assert_eq!(say(&core, label).is_err(), blocked);
        assert!(!core.apply_session_summary(late).unwrap());
        drop(core);
        drop(store);
        let reopened = Arc::new(SqliteStudyStore::open(&path).unwrap());
        let core = service(&cfg, reopened.clone());
        assert!(core
            .snapshot_session_summary(SessionSummaryKind::Prefix)
            .is_none());
        assert_eq!(
            reopened.verify_summary_revocation_flushed().is_err(),
            blocked
        );
        say(&core, "次の旅を相談しよう。").unwrap();
        core.fill_test_chat_window();
        let _ = summary(&core).generate().unwrap();
        core.extract_memory_from_recent().unwrap();
        let sent = server.join().unwrap();
        assert!(sent[2].1["messages"].to_string().contains(SAVED));
        let last = &sent[sent.len() - 3..];
        let messages = last[0].1["messages"].as_array().unwrap();
        let active = messages
            .iter()
            .filter(|m| {
                m["content"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("【本次会话摘要】"))
            })
            .count();
        assert_eq!(active, usize::from(!hit));
        let summary_input: Value =
            serde_json::from_str(last[1].1["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            summary_input["previous_summary"].as_str(),
            (!hit).then_some(SAVED)
        );
        for (_, req) in &last[..2] {
            assert_eq!(req["messages"].to_string().contains("ORCHID-741"), !hit);
        }
        assert!(!last[2].1["messages"].to_string().contains("ORCHID-741"));
        if blocked {
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute_batch("DROP TRIGGER deny_delete; DROP TRIGGER deny_update;")
                .unwrap();
        }
        let row = reopened.get_chat_session_summary().unwrap();
        assert_eq!(
            row.is_some_and(|s| s.summary_text.contains("ORCHID-741")),
            !hit
        );
        reopened.verify_summary_revocation_flushed().unwrap();
        println!(
            "{case}: requests={} late-apply=0 restart chat/summary marker={} extraction marker=0",
            sent.len(),
            u8::from(!hit)
        );
    }
}

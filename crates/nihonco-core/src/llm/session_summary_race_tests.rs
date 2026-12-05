#[path = "session_summary_recovery_tests.rs"]
mod recovery;

use std::net::TcpListener;
use std::sync::mpsc;

use super::*;
use crate::service::{MockTokenizer, SessionSummaryKind, SessionSummaryUpdate};

const REPLY: &str = r#"{"reply_ja":"了解です。","reply_zh":"知道了。"}"#;

fn service(base: String, store: Arc<SqliteStudyStore>) -> CoreService {
    CoreService::new(
        AppConfig {
            llm: config(base),
            ..Default::default()
        },
        Arc::new(MockTtsEngine),
        Arc::new(MockAsrEngine),
        Arc::new(MockTokenizer),
        store,
    )
}

fn chat(core: &CoreService, user: &str) {
    core.run_chat_turn(&ChatTurnRequest {
        mode: AppMode::Chat,
        user_text: user.into(),
        audio_duration_ms: None,
    })
    .unwrap();
}

#[test]
fn slow_restart_summary_keeps_new_turn_and_cannot_write_after_clear() {
    let dir = TempDir::new("session-summary-race");
    let path = dir.join("nihonco.db");
    let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
    let (base, chat_server) = mock_http((0..4).map(|_| Reply::completion(REPLY)).collect());
    let core = service(base.clone(), store.clone());
    chat(&core, "最初の相談です。");

    // Pause actual model responses. Appending and clearing must both complete
    // before the blocked response is released.
    for clear in [false, true] {
        let snapshot = core
            .snapshot_session_summary(SessionSummaryKind::Restart)
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut cfg = config(format!("http://{}/v1", listener.local_addr().unwrap()));
        cfg.timeout_secs = 10;
        let (received, started) = mpsc::channel();
        let (release, ready) = mpsc::channel();
        let model = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let request = read_request(&mut stream).1;
            received.send(request).unwrap();
            ready.recv_timeout(Duration::from_secs(5)).unwrap();
            let reply = Reply::completion(r#"{"summary":"早期の相談の概括"}"#);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply.body.len(),
                reply.body
            )
            .unwrap();
        });
        let request = thread::spawn(move || snapshot.generate_with_config(cfg));
        let received = started.recv_timeout(Duration::from_secs(5)).unwrap();
        let input = received["messages"][1]["content"].as_str().unwrap();
        if clear {
            assert!(input.contains("追加の予定"));
            core.clear_chat_history().unwrap();
        } else {
            assert!(!input.contains("追加の予定"));
            chat(&core, "追加の予定です。");
        }
        release.send(()).unwrap();
        let update = request.join().unwrap().unwrap();
        model.join().unwrap();
        assert_eq!(core.apply_session_summary(update).unwrap(), !clear);
        if !clear {
            assert_eq!(
                store
                    .get_chat_session_summary()
                    .unwrap()
                    .unwrap()
                    .covered_turn_seq,
                1
            );
            chat(&core, "続けましょう。");
        }
    }

    drop(core);
    drop(store);
    let reopened = Arc::new(SqliteStudyStore::open(path).unwrap());
    assert!(reopened.get_chat_session_summary().unwrap().is_none());
    chat(&service(base, reopened), "新しい相談です。");
    let requests = chat_server.join().unwrap();
    let retained = requests[2].1["messages"].to_string();
    assert!(retained.contains("追加の予定"));
    assert!(!retained.contains("早期の相談の概括"));
    assert_eq!(
        requests[0].1["messages"].as_array().unwrap().len(),
        requests[3].1["messages"].as_array().unwrap().len()
    );
}

fn generate(
    core: &CoreService,
    kind: SessionSummaryKind,
    reply: Reply,
) -> CoreResult<SessionSummaryUpdate> {
    let snapshot = core.snapshot_session_summary(kind).unwrap();
    let (base, server) = mock_http(vec![reply]);
    let result = snapshot.generate_with_config(config(base));
    server.join().unwrap();
    result
}

#[test]
fn same_cursor_rejects_stale_results_and_prefix_never_rewinds_restart() {
    let store = Arc::new(SqliteStudyStore::open_in_memory().unwrap());
    let (base, server) = mock_http((0..11).map(|_| Reply::completion(REPLY)).collect());
    let core = service(base, store.clone());
    for seq in 1..=10 {
        chat(&core, &format!("相談{seq:02}です。"));
    }
    let prefix = generate(
        &core,
        SessionSummaryKind::Prefix,
        Reply::completion(r#"{"summary":"前半の話題"}"#),
    )
    .unwrap();
    let old = generate(
        &core,
        SessionSummaryKind::Restart,
        Reply::completion(r#"{"summary":"古い保存案"}"#),
    )
    .unwrap();
    chat(&core, "十一番目の相談です。");
    let newest = generate(
        &core,
        SessionSummaryKind::Restart,
        Reply::completion(r#"{"summary":"最新の保存案"}"#),
    )
    .unwrap();
    assert!(core.apply_session_summary(newest).unwrap());
    assert!(!core.apply_session_summary(old).unwrap());
    assert!(core.apply_session_summary(prefix).unwrap());
    let persisted = store.get_chat_session_summary().unwrap().unwrap();
    assert_eq!(persisted.covered_turn_seq, 11);
    assert_eq!(persisted.summary_text, "最新の保存案");
    assert!(
        core.snapshot_session_summary(SessionSummaryKind::Restart)
            .is_none()
    );
    server.join().unwrap();
}

#[test]
fn failed_summaries_keep_valid_context_and_cap_the_backlog() {
    let store = Arc::new(SqliteStudyStore::open_in_memory().unwrap());
    let (base, server) = mock_http((0..29).map(|_| Reply::completion(REPLY)).collect());
    let core = service(base, store.clone());
    chat(&core, "話題の始まりです。");
    let saved = generate(
        &core,
        SessionSummaryKind::Restart,
        Reply::completion(r#"{"summary":"保存済みの背景"}"#),
    )
    .unwrap();
    assert!(core.apply_session_summary(saved).unwrap());
    let original = store.get_chat_session_summary().unwrap();
    chat(&core, "次の話題です。");
    for reply in [
        Reply::new(400, "PRIVATE_PROVIDER_ERROR"),
        Reply::completion("PRIVATE_INVALID_SUMMARY"),
        Reply::completion(r#"{"summary":"   "}"#),
    ] {
        let message = generate(&core, SessionSummaryKind::Restart, reply)
            .err()
            .unwrap()
            .to_string();
        assert!(!message.contains("PRIVATE_"));
        assert_eq!(store.get_chat_session_summary().unwrap(), original);
    }
    for seq in 3..=29 {
        chat(&core, &format!("話題{seq:02}です。"));
    }
    assert_eq!(core.dropped_chat_history_turns(), 5);
    let requests = server.join().unwrap();
    let latest = requests[28].1["messages"].to_string();
    assert!(latest.contains("話題28です。"));
    assert!(!latest.contains("話題03です。"));
    assert_eq!(store.get_chat_session_summary().unwrap(), original);
}

#[test]
fn failed_sqlite_write_does_not_advance_the_cursor_and_retry_succeeds() {
    let dir = TempDir::new("session-summary-write");
    let path = dir.join("nihonco.db");
    let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
    let external = rusqlite::Connection::open(&path).unwrap();
    external.execute_batch("CREATE TRIGGER reject_summary BEFORE INSERT ON chat_session_summary BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
    let (base, server) = mock_http((0..10).map(|_| Reply::completion(REPLY)).collect());
    let core = service(base, store.clone());
    for seq in 1..=10 {
        chat(&core, &format!("相談{seq:02}です。"));
    }
    let reply = || Reply::completion(r#"{"summary":"前半の話題"}"#);
    let update = generate(&core, SessionSummaryKind::Prefix, reply()).unwrap();
    assert!(core.apply_session_summary(update).is_err());
    assert!(store.get_chat_session_summary().unwrap().is_none());
    external
        .execute_batch("DROP TRIGGER reject_summary;")
        .unwrap();
    let update = generate(&core, SessionSummaryKind::Prefix, reply()).unwrap();
    assert!(core.apply_session_summary(update).unwrap());
    assert_eq!(
        store
            .get_chat_session_summary()
            .unwrap()
            .unwrap()
            .covered_turn_seq,
        4
    );
    assert!(
        core.snapshot_session_summary(SessionSummaryKind::Prefix)
            .is_none()
    );
    server.join().unwrap();
}

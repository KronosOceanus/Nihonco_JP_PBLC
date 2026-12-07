use super::*;
use crate::{MemoryExtractionKind, MemoryExtractionStart, SessionSummaryKind};
use std::net::TcpListener;

fn request(text: &str) -> ChatTurnRequest {
    ChatTurnRequest {
        mode: AppMode::Chat,
        user_text: text.into(),
        audio_duration_ms: None,
    }
}

#[test]
fn admission_before_enable_stays_manual_and_admission_before_clear_cannot_start() {
    let (base, server) = mock_http(vec![Reply::completion("了解です。")]);
    let core = CoreService::with_mocks();
    let mut cfg = core.get_config().unwrap();
    cfg.llm = config(base);
    core.update_config(cfg.clone()).unwrap();
    let manual_only = core.admit_chat_turn();
    cfg.auto_extract_memory = true;
    core.update_config(cfg).unwrap();
    core.run_admitted_chat_turn(&request("今日は散歩した。"), manual_only)
        .unwrap();
    assert_eq!(core.memory_work_status().unwrap().auto_extract_pending, 0);
    assert!(matches!(
        core.snapshot_memory_extraction(MemoryExtractionKind::Manual)
            .unwrap(),
        MemoryExtractionStart::Ready(_)
    ));
    let stale = core.admit_chat_turn();
    core.clear_chat_history().unwrap();
    assert!(matches!(
        core.run_admitted_chat_turn(&request("以前の話です。"), stale),
        Err(crate::CoreError::InvalidInput(_))
    ));
    assert!(!core.memory_work_status().unwrap().prefix_summary_due);
    assert_eq!(server.join().unwrap().len(), 1);
}

#[test]
fn stale_snapshots_are_rejected_before_the_first_post() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (chat_url, chat_server) = mock_http_on(listener.try_clone().unwrap(), vec![Reply::completion("了解です。")]);
    let core = CoreService::with_mocks();
    let mut cfg = core.get_config().unwrap();
    cfg.llm = config(chat_url);
    cfg.auto_extract_memory = true;
    core.update_config(cfg.clone()).unwrap();
    core.run_chat_turn(&request("来週は旅行に行きます。"))
        .unwrap();
    chat_server.join().unwrap();

    listener.set_nonblocking(false).unwrap();
    core.fill_test_chat_window();
    let summary = core
        .snapshot_session_summary(SessionSummaryKind::Prefix)
        .unwrap();
    let MemoryExtractionStart::Ready(auto) = core
        .snapshot_memory_extraction(MemoryExtractionKind::Auto)
        .unwrap()
    else {
        panic!("expected automatic batch")
    };
    cfg.auto_extract_memory = false;
    core.update_config(cfg.clone()).unwrap();
    cfg.auto_extract_memory = true;
    core.update_config(cfg.clone()).unwrap();
    assert!(matches!(
        auto.generate(),
        Err(crate::CoreError::InvalidInput(_))
    ));
    let MemoryExtractionStart::Ready(manual) = core
        .snapshot_memory_extraction(MemoryExtractionKind::Manual)
        .unwrap()
    else {
        panic!("expected manual batch")
    };
    core.clear_chat_history().unwrap();
    assert!(matches!(
        summary.generate(),
        Err(crate::CoreError::InvalidInput(_))
    ));
    assert!(matches!(
        manual.generate(),
        Err(crate::CoreError::InvalidInput(_))
    ));
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn clear_rejects_slow_chat_and_screen_peek_after_new_chat_commits() {
    for screen in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let core = Arc::new(CoreService::with_mocks());
        let mut cfg = core.get_config().unwrap();
        cfg.llm = config(format!("http://{}/v1", listener.local_addr().unwrap()));
        core.update_config(cfg.clone()).unwrap();
        let generation = core.chat_generation();
        let stale_core = core.clone();
        let old = thread::spawn(move || {
            if screen {
                stale_core.run_admitted_screen_peek(&ScreenPeekRequest {
                    image_base64_jpeg: base64::engine::general_purpose::STANDARD.encode([0xff, 0xd8, 0xff, 0xd9]),
                    window_title: None,
                    user_hint: None,
                }, generation).map(|reply| reply.reply_jp)
            } else {
                stale_core.run_chat_turn(&request("以前の相談です。")).map(|reply| reply.reply_jp)
            }
        });
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        let cleared = core.clear_chat_history().unwrap();
        assert_eq!(cleared, generation + 1);
        let (endpoint, server) = mock_http_on(listener.try_clone().unwrap(), vec![Reply::completion("分かりました。"), Reply::completion("はい。")]);
        cfg.llm = config(endpoint);
        core.update_config(cfg).unwrap();
        core.run_chat_turn(&request("新しい相談です。")).unwrap();
        let reply = Reply::completion(r#"{"reply_ja":"古い返事です。","reply_zh":"旧回复。","vocab_picks":[]}"#);
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", reply.body.len(), reply.body).unwrap();
        drop(stream);
        assert!(matches!(old.join().unwrap(), Err(crate::CoreError::InvalidInput(s)) if s.contains("已清空")));
        assert_eq!(core.chat_generation(), cleared);
        core.run_chat_turn(&request("続けましょう。")).unwrap();
        let requests = server.join().unwrap();
        let history = requests[1].1["messages"].to_string();
        assert!(history.contains("新しい相談です。"));
        assert!(!history.contains("以前の相談です。") && !history.contains("古い返事です。"));
    }
}

#[test]
fn background_memory_does_not_resend_after_revocation_or_clear_on_http_error() {
    for is_extract in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (chat_url, chat_server) = mock_http_on(listener.try_clone().unwrap(), vec![Reply::completion("了解です。")]);
        let core = CoreService::with_mocks();
        let mut cfg = core.get_config().unwrap();
        cfg.llm = config(chat_url);
        cfg.auto_extract_memory = true;
        core.update_config(cfg.clone()).unwrap();
        core.run_chat_turn(&request("週末は公園で散歩する予定です。"))
            .unwrap();
        chat_server.join().unwrap();

        listener.set_nonblocking(false).unwrap();
        let job = if is_extract {
            let MemoryExtractionStart::Ready(snapshot) = core
                .snapshot_memory_extraction(MemoryExtractionKind::Auto)
                .unwrap()
            else {
                panic!("expected a pending batch")
            };
            thread::spawn(move || snapshot.generate().err().unwrap())
        } else {
            core.fill_test_chat_window();
            let snapshot = core
                .snapshot_session_summary(SessionSummaryKind::Prefix)
                .unwrap();
            thread::spawn(move || snapshot.generate().err().unwrap())
        };
        // Keep the first response pending until consent or the conversation is revoked.
        let (mut stream, _) = listener.accept().unwrap();
        let (_, body) = read_request(&mut stream);
        assert!(body["messages"].to_string().contains("週末は公園"));
        let status = if is_extract {
            cfg.auto_extract_memory = false;
            core.update_config(cfg).unwrap();
            429
        } else {
            core.clear_chat_history().unwrap();
            503
        };
        write!(stream, "HTTP/1.1 {status} Test\r\nContent-Length: 0\r\nRetry-After: 0\r\nConnection: close\r\n\r\n").unwrap();
        drop(stream);
        let error = job.join().unwrap();
        assert!(error.to_string().contains(&status.to_string()));
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let status = core.memory_work_status().unwrap();
        assert_eq!(status.auto_extract_pending, 0);
        assert!(is_extract || !status.prefix_summary_due);
    }
}

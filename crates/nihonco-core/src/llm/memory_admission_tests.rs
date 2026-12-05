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
    assert!(!core.memory_work_status().unwrap().restart_summary_due);
    assert_eq!(server.join().unwrap().len(), 1);
}

#[test]
fn stale_snapshots_are_rejected_before_the_first_post() {
    let (chat_url, chat_server) = mock_http(vec![Reply::completion("了解です。")]);
    let core = CoreService::with_mocks();
    let mut cfg = core.get_config().unwrap();
    cfg.llm = config(chat_url);
    cfg.auto_extract_memory = true;
    core.update_config(cfg.clone()).unwrap();
    core.run_chat_turn(&request("来週は旅行に行きます。"))
        .unwrap();
    chat_server.join().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    cfg.llm = config(format!("http://{}/v1", listener.local_addr().unwrap()));
    core.update_config(cfg.clone()).unwrap();
    let summary = core
        .snapshot_session_summary(SessionSummaryKind::Restart)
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
        summary.generate(cfg.llm),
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
fn background_memory_does_not_resend_after_revocation_or_clear_on_http_error() {
    for is_extract in [true, false] {
        let (chat_url, chat_server) = mock_http(vec![Reply::completion("了解です。")]);
        let core = CoreService::with_mocks();
        let mut cfg = core.get_config().unwrap();
        cfg.llm = config(chat_url);
        cfg.auto_extract_memory = true;
        core.update_config(cfg.clone()).unwrap();
        core.run_chat_turn(&request("週末は公園で散歩する予定です。"))
            .unwrap();
        chat_server.join().unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        cfg.llm = config(format!("http://{}/v1", listener.local_addr().unwrap()));
        core.update_config(cfg.clone()).unwrap();
        let job = if is_extract {
            let MemoryExtractionStart::Ready(snapshot) = core
                .snapshot_memory_extraction(MemoryExtractionKind::Auto)
                .unwrap()
            else {
                panic!("expected a pending batch")
            };
            thread::spawn(move || snapshot.generate().err().unwrap())
        } else {
            let snapshot = core
                .snapshot_session_summary(SessionSummaryKind::Restart)
                .unwrap();
            let llm = cfg.llm.clone();
            thread::spawn(move || snapshot.generate(llm).err().unwrap())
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
        assert!(is_extract || !status.restart_summary_due);
    }
}

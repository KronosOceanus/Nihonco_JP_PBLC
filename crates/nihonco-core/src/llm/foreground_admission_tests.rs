use super::*;

fn request(text: &str) -> ChatTurnRequest {
    ChatTurnRequest {
        mode: AppMode::Chat,
        user_text: text.into(),
        audio_duration_ms: None,
    }
}

#[test]
fn foreground_retries_and_results_follow_capture_admission() {
    use crate::dto::ScreenCaptureScope;
    let reply =
        Reply::completion(r#"{"reply_ja":"古い画面です。","reply_zh":"画面。","vocab_picks":[]}"#);
    let mut first = 0;
    let mut probes = 0;
    for change in [
        "auto",
        "scope",
        "title",
        "keywords",
        "width",
        "station",
        "away-back",
        "clear",
        "chat-clear",
    ] {
        for status in [503, 200] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let other = TcpListener::bind("127.0.0.1:0").unwrap();
            let core = Arc::new(CoreService::with_mocks());
            let mut cfg = core.get_config().unwrap();
            cfg.llm = config(format!("http://{}/v1", listener.local_addr().unwrap()));
            cfg.llm.timeout_secs = 3;
            cfg.screen_peek.auto_enabled = true;
            cfg.screen_peek.capture_scope = ScreenCaptureScope::PrimaryScreen;
            core.update_config(cfg.clone()).unwrap();
            let worker = core.clone();
            let job = thread::spawn(move || {
                if change == "chat-clear" {
                    worker
                        .run_chat_turn(&request("以前の相談です。"))
                        .map(|_| ())
                } else {
                    let admission = worker.admit_screen_peek(worker.chat_generation(), change == "auto").unwrap();
                    worker
                        .run_captured_screen_peek(
                            &ScreenPeekRequest {
                                image_base64_jpeg: "/9j/".into(),
                                window_title: Some("fixture".into()),
                                user_hint: None,
                            },
                            &admission,
                        )
                        .map(|_| ())
                }
            });
            let (mut stream, _) = listener.accept().unwrap();
            let (_, body) = read_request(&mut stream);
            assert_eq!(
                body["messages"].to_string().contains("data:image/jpeg"),
                change != "chat-clear"
            );
            first += 1;
            if status == 503 {
                write!(stream, "HTTP/1.1 503 Test\r\nContent-Length: 0\r\nRetry-After: 1\r\nConnection: close\r\n\r\n").unwrap();
                stream.flush().unwrap();
                thread::sleep(Duration::from_millis(40));
            }
            let before = cfg.clone();
            match change {
                "auto" => cfg.screen_peek.auto_enabled = false,
                "scope" => cfg.screen_peek.capture_scope = ScreenCaptureScope::ActiveWindow,
                "title" | "away-back" => cfg.screen_peek.send_window_title = false,
                "keywords" => cfg
                    .screen_peek
                    .blocked_window_keywords
                    .push("fixture".into()),
                "width" => cfg.screen_peek.max_image_width = 768,
                "station" => {
                    cfg.screen_peek.vision_reuse_llm = Some(false);
                    cfg.screen_peek.vision_base_url =
                        Some(format!("http://{}", other.local_addr().unwrap()))
                }
                _ => {
                    core.clear_chat_history().unwrap();
                }
            }
            core.update_config(cfg.clone()).unwrap();
            if change == "away-back" {
                core.update_config(before).unwrap();
            }
            if status == 200 {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.body.len(),
                    reply.body
                )
                .unwrap();
            }
            drop(stream);
            assert!(
                matches!(job.join().unwrap(), Err(crate::CoreError::InvalidInput(_))),
                "{change} {status}"
            );
            for socket in [&listener, &other] {
                socket.set_nonblocking(true).unwrap();
                assert_eq!(
                    socket.accept().unwrap_err().kind(),
                    std::io::ErrorKind::WouldBlock
                );
            }
            let (url, probe) = mock_http_on(listener.try_clone().unwrap(), vec![Reply::completion("はい。")]);
            cfg.llm = config(url);
            core.update_config(cfg).unwrap();
            core.run_chat_turn(&request("続けましょう。")).unwrap();
            let sent = probe.join().unwrap();
            assert_eq!(sent.len(), 1);
            assert!(!sent[0].1["messages"].to_string().contains("古い画面"));
            probes += sent.len();
        }
    }
    for screen in [true, false] {
        let (base, server) = mock_http(vec![
            Reply::new(503, ""),
            if screen {
                Reply::completion(r#"{"reply_ja":"ねこです。","reply_zh":"猫。"}"#)
            } else {
                Reply::completion("はい。")
            },
        ]);
        let core = CoreService::with_mocks();
        let mut cfg = core.get_config().unwrap();
        cfg.llm = config(base);
        core.update_config(cfg).unwrap();
        if screen {
            core.run_screen_peek(&ScreenPeekRequest {
                image_base64_jpeg: "/9j/".into(),
                window_title: None,
                user_hint: None,
            })
            .unwrap();
        } else {
            core.run_chat_turn(&request("こんにちは。")).unwrap();
        }
        assert_eq!(server.join().unwrap().len(), 2);
    }
    println!("revoked: first={first} subsequent=0 new-site=0 history-probes={probes}; stable: peek=2 chat=2");
}

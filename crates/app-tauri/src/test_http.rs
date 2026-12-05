use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::{thread, time::Duration};

/// Respond to every connection, including unexpected or extra sends. Report only marker classes.
pub(crate) struct Receiver {
    pub(crate) address: String,
    running: Arc<AtomicBool>,
    worker: thread::JoinHandle<Vec<(String, String)>>,
}

impl Receiver {
    pub(crate) fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let running = Arc::new(AtomicBool::new(true));
        let active = running.clone();
        let worker = thread::spawn(move || {
            let mut hits = Vec::new();
            loop {
                let (stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if !active.load(Ordering::Acquire) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(e) => panic!("{e}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split_whitespace().nth(1).unwrap().to_owned();
                let mut key = "none";
                let mut length = 0;
                loop {
                    line.clear();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    if name.eq_ignore_ascii_case("authorization") {
                        key = match value.trim() {
                            "Bearer synthetic-main" => "main",
                            "Bearer synthetic-dedicated" => "dedicated",
                            _ => "unexpected",
                        };
                    } else if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let response = if path.ends_with("/models") {
                    br#"{"data":[{"id":"model"}]}"#.to_vec()
                } else if path.ends_with("/chat/completions") {
                    serde_json::json!({"choices":[{"message":{"content":r#"{"reply_ja":"ねこです。","reply_zh":"猫。"}"#}}]}).to_string().into_bytes()
                } else if path.ends_with("/transcriptions") {
                    br#"{"text":"test"}"#.to_vec()
                } else {
                    assert!(path.ends_with("/audio/speech"));
                    nihonco_audio::wav::encode_wav_pcm16(&[0.0; 1600], 16000)
                };
                hits.push((path, key.to_owned()));
                let mut stream = reader.into_inner();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    response.len()
                )
                .unwrap();
                stream.write_all(&response).unwrap();
            }
            hits
        });
        Self {
            address,
            running,
            worker,
        }
    }

    pub(crate) fn finish(self) -> Vec<(String, String)> {
        self.running.store(false, Ordering::Release);
        self.worker.join().unwrap()
    }
}

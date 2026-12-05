use super::*;
use crate::aivis_runtime::AivisPhase;
use nihonco_core::dto::AivisConfig;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

const ARCHIVE: &[u8] = include_bytes!("inert-engine.7z");
const TAG: &str = "1.2.3";

struct Server {
    url: String,
    hits: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn new(reply: impl Fn(&str) -> (usize, Vec<u8>) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let calls = hits.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let shutdown = stop.clone();
        let thread = std::thread::spawn(move || {
            while !shutdown.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(s) => s,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(3));
                        continue;
                    }
                    Err(e) => panic!("{e}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = String::new();
                if BufReader::new(&stream).read_line(&mut request).unwrap_or(0) == 0 {
                    continue;
                }
                let path = request
                    .split_whitespace()
                    .nth(1)
                    .expect("HTTP request target");
                calls.lock().unwrap().push(path.to_owned());
                let (len, bytes) = reply(path);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                let _ = stream.write_all(&bytes);
            }
        });
        Self {
            url,
            hits,
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let joined = self.thread.take().unwrap().join();
        if !std::thread::panicking() {
            joined.unwrap();
        }
    }
}

fn metadata() -> serde_json::Value {
    let assets:Vec<_>=ARCHIVE.chunks(ARCHIVE.len().div_ceil(2)).enumerate().map(|(i,bytes)|serde_json::json!({
        "name":format!("{PORTABLE_PREFIX}{TAG}.7z.{:03}",i+1),"size":bytes.len(),"digest":format!("sha256:{}",hex::encode(Sha256::digest(bytes)))
    })).collect();
    serde_json::json!({"tag_name":TAG,"assets":assets})
}
fn reply(path: &str) -> (usize, Vec<u8>) {
    let bytes = if path == "/api" {
        metadata().to_string().into_bytes()
    } else {
        let mut parts = ARCHIVE.chunks(ARCHIVE.len().div_ceil(2));
        if path.ends_with(".001") {
            parts.next().unwrap().to_vec()
        } else {
            assert!(path.ends_with(".002"));
            parts.nth(1).unwrap().to_vec()
        }
    };
    (bytes.len(), bytes)
}

#[tokio::test]
async fn mirror_download_starts_with_the_pinned_part_and_rejects_changed_bytes() {
    // Intercept every request, including HTTPS CONNECT. The proxy never forwards traffic.
    let proxy = Server::new(|_| (7, b"changed".to_vec()));
    let network = NetworkConfig {
        github_proxy_prefix: Some("http://mirror.invalid/".into()),
        http_proxy: Some(proxy.url.clone()),
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let engines = dir.path().join("engines");
    let proofs = dir.path().join("proofs");
    let runtime = AivisRuntime::new(proofs.clone(), None, None);
    let manifest: ReleaseResponse = serde_json::from_str(MIRROR_RELEASE).unwrap();
    let expected = format!(
        "http://mirror.invalid/{RELEASES}/download/{}/{}",
        manifest.tag_name, manifest.assets[0].name
    );
    let err = runtime
        .download(&engines, network, false, |_| {})
        .await
        .unwrap_err();
    assert!(err.to_string().contains("校验失败"), "{err}");
    assert_eq!(*proxy.hits.lock().unwrap(), [expected]);
    assert_eq!(fs::read_dir(engines).unwrap().count(), 0);
    assert!(!proofs.exists());
}

#[tokio::test]
async fn official_button_uses_official_metadata_with_an_acceleration_prefix_configured() {
    let proxy = Server::new(|_| (0, Vec::new()));
    let network = NetworkConfig {
        github_proxy_prefix: Some("http://mirror.invalid".into()),
        http_proxy: Some(proxy.url.clone()),
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let engines = dir.path().join("engines");
    let runtime = AivisRuntime::new(dir.path().join("proofs"), None, None);
    let result = runtime.download(&engines, network, true, |_| {}).await;
    assert!(result.is_err());
    let requests = proxy.hits.lock().unwrap();
    assert_eq!(
        requests.first().map(String::as_str),
        Some("api.github.com:443")
    );
    assert!(requests.iter().any(|p| p == "github.com:443"));
    assert!(requests
        .iter()
        .all(|p| p == "github.com:443" || p == "api.github.com:443"));
    assert!(!engines.exists());
    println!("official route via intercept-only proxy: {requests:?}");
}

#[tokio::test]
async fn official_or_bundled_metadata_gates_direct_and_mirror_installs_reuse_and_start() {
    for mirrored in [false, true] {
        let official = Server::new(reply);
        let mirror = Server::new(reply);
        let client = Client::builder().no_proxy().build().unwrap();
        let root = tempfile::tempdir().unwrap();
        let engines = root.path().join("engines");
        let store = root.path().join("proofs");
        let legacy = engines.join(TAG);
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("run.exe"), "legacy").unwrap();
        let runtime = Arc::new(AivisRuntime::new(store.clone(), None, None));
        assert!(runtime.verified_version(&legacy).is_err());
        let api_url = format!("{}/api", official.url);
        let manifest = metadata().to_string();
        let pinned = mirrored.then_some(manifest.as_str());
        let resolve = || resolve_release(&client, &api_url, &official.url, pinned);
        let transport = |name: &str| {
            format!(
                "{}/{}",
                if mirrored { &mirror.url } else { &official.url },
                name
            )
        };
        let (_sender, cancel) = watch::channel(false);
        let installed = install_release(
            &engines,
            &store,
            resolve().await.unwrap(),
            &client,
            transport,
            cancel.clone(),
            &|_| {},
        )
        .await
        .unwrap();
        assert_eq!(fs::read(legacy.join("run.exe")).unwrap(), b"legacy");
        assert_ne!(installed, legacy.canonicalize().unwrap());
        assert_eq!(runtime.verified_version(&installed).unwrap(), TAG);
        assert_eq!(
            fs::read(installed.join("run.exe")).unwrap(),
            b"inert official fixture"
        );
        let verified = || provenance::fingerprint(&installed, || false).unwrap();
        println!(
            "mirror={mirrored} archive={} tree={}",
            hex::encode(Sha256::digest(ARCHIVE)),
            verified()
        );
        let reused = install_release(
            &engines,
            &store,
            resolve().await.unwrap(),
            &client,
            |_| panic!("reused tree must not download"),
            cancel.clone(),
            &|_| {},
        )
        .await
        .unwrap();
        assert_eq!(installed, reused);
        let api = official.hits.lock().unwrap().clone();
        assert_eq!(
            api.iter().filter(|p| p.as_str() == "/api").count(),
            if mirrored { 0 } else { 2 }
        );
        assert_eq!(api.len(), if mirrored { 0 } else { 4 });
        assert_eq!(
            mirror.hits.lock().unwrap().len(),
            if mirrored { 2 } else { 0 }
        );
        println!(
            "verified mirrored={mirrored} official={api:?} mirror={:?} reused_parts=0",
            mirror.hits.lock().unwrap()
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let cfg = AivisConfig {
            engine_dir: Some(installed.display().to_string()),
            port: listener.local_addr().unwrap().port(),
            ..Default::default()
        };
        let status = runtime.start(&cfg, None);
        assert!(status.phase == AivisPhase::Failed);
        assert!(status.message.unwrap().contains("端口"));
        let _client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        listener.accept().unwrap();
        drop(listener);
        assert!(runtime
            .start(&cfg, None)
            .message
            .unwrap()
            .contains("无法启动"));
        fs::write(installed.join("library.dat"), "changed").unwrap();
        assert!(runtime
            .start(&cfg, None)
            .message
            .unwrap()
            .contains("来源待核"));
        assert!(runtime.verified_version(&installed).is_err());
        fs::write(installed.join("library.dat"), "verified payload").unwrap();
        fs::write(installed.join("extra.dat"), "extra").unwrap();
        assert!(runtime.verified_version(&installed).is_err());
        fs::remove_file(installed.join("extra.dat")).unwrap();
        assert_eq!(runtime.verified_version(&installed).unwrap(), TAG);
    }
}

#[tokio::test]
async fn missing_digest_gap_mismatch_interruption_and_cancel_publish_nothing() {
    for case in ["missing", "malformed", "gap", "mismatch", "short", "cancel"] {
        let mut data = metadata();
        match case {
            "missing" => data["assets"][0]["digest"] = serde_json::Value::Null,
            "malformed" => data["assets"][0]["digest"] = "sha256:abc".into(),
            "gap" => {
                data["assets"].as_array_mut().unwrap().remove(0);
            }
            "mismatch" => {
                data["assets"][1]["digest"] = format!("sha256:{}", "00".repeat(32)).into()
            }
            _ => {}
        }
        let metadata = data.to_string().into_bytes();
        let official = Server::new(move |_| (metadata.len(), metadata.clone()));
        let mirror = Server::new(move |p| {
            let (len, mut bytes) = reply(p);
            if case == "short" && p.ends_with(".002") {
                bytes.truncate(1);
            }
            (len, bytes)
        });
        let dir = tempfile::tempdir().unwrap();
        let engines = dir.path().join("engines");
        let store = dir.path().join("proofs");
        let client = Client::builder().no_proxy().build().unwrap();
        let release = resolve_release(
            &client,
            &format!("{}/api", official.url),
            &official.url,
            None,
        )
        .await;
        let (sender, cancel) = watch::channel(false);
        let result = match release {
            Ok(release) => {
                install_release(
                    &engines,
                    &store,
                    release,
                    &client,
                    |name| format!("{}/{name}", mirror.url),
                    cancel,
                    &|p| {
                        if case == "cancel" && p.downloaded_bytes > 0 {
                            sender.send_replace(true);
                        }
                    },
                )
                .await
            }
            Err(e) => Err(e),
        };
        let error = result.unwrap_err().to_string();
        assert!(
            match case {
                "missing" | "malformed" => error.contains("SHA-256"),
                "gap" => error.contains("分卷不齐"),
                "mismatch" => error.contains("校验失败"),
                "short" => error.contains("GitHub") || error.contains("校验失败"),
                "cancel" => error.contains("取消"),
                _ => false,
            },
            "{case}: {error}"
        );
        assert_eq!(official.hits.lock().unwrap().len(), 1);
        assert!(!engines.exists() || fs::read_dir(&engines).unwrap().count() == 0);
        assert!(!store.exists());
        let hits = mirror.hits.lock().unwrap().len();
        match case {
            "missing" | "malformed" | "gap" => assert_eq!(hits, 0),
            "mismatch" => assert_eq!(hits, 2),
            "short" => assert!((2..=4).contains(&hits)),
            "cancel" => assert_eq!(hits, 1),
            _ => unreachable!(),
        }
        println!("{case}: official=1 transport={hits} published=0 proofs=0");
    }
}

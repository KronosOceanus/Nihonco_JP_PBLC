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
        Self::with_status(move |path| {
            let (length, bytes) = reply(path);
            (200, length, bytes)
        })
    }

    fn with_status(reply: impl Fn(&str) -> (u16, usize, Vec<u8>) + Send + 'static) -> Self {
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
                let (status, len, bytes) = reply(path);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} Fixture\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                );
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
async fn compatible_button_discovers_a_release_and_split_parts_from_the_mirror() {
    // Intercept every request, including HTTPS CONNECT. The proxy never forwards traffic.
    let proxy = Server::with_status(|path| {
        let Some(upstream) = path.strip_prefix("http://mirror.invalid/") else {
            return (403, 0, Vec::new());
        };
        let result = if upstream == format!("{RELEASES}/latest") {
            let html = format!("<include-fragment src=\"{REPOSITORY}/expanded_assets/{TAG}\">");
            (html.len(), html.into_bytes())
        } else if upstream == format!("{RELEASES}/expanded_assets/{TAG}") {
            let html = split_parts_html();
            (html.len(), html.into_bytes())
        } else {
            reply(path)
        };
        (200, result.0, result.1)
    });
    let network = NetworkConfig {
        github_proxy_prefix: Some("http://mirror.invalid/".into()),
        http_proxy: Some(proxy.url.clone()),
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let engines = dir.path().join("engines");
    let proofs = dir.path().join("proofs");
    let runtime = AivisRuntime::new(proofs.clone(), None, None);
    let installed = runtime
        .download(
            &engines,
            network.clone(),
            AivisDownloadMode::Compatible,
            |_| {},
        )
        .await
        .unwrap();
    let mirror = format!("http://mirror.invalid/{RELEASES}");
    let expected_pages = [
        format!("{mirror}/latest"),
        format!("{mirror}/expanded_assets/{TAG}"),
    ];
    let expected_parts =
        [1, 2].map(|part| format!("{mirror}/download/{TAG}/{PORTABLE_PREFIX}{TAG}.7z.{part:03}"));
    let first_hits = std::mem::take(&mut *proxy.hits.lock().unwrap());
    assert_eq!(
        &first_hits[first_hits.len() - 4..],
        &[expected_pages.clone(), expected_parts].concat()
    );
    assert_eq!(
        runtime
            .download(&engines, network, AivisDownloadMode::Compatible, |_| {})
            .await
            .unwrap(),
        installed,
    );
    let second_hits = proxy.hits.lock().unwrap().clone();
    assert_eq!(&second_hits[second_hits.len() - 2..], &expected_pages);
    assert!(second_hits.iter().all(|path| !path.contains("/download/")));
    assert_eq!(
        fs::read(installed.join("run.exe")).unwrap(),
        b"inert official fixture"
    );
    assert_eq!(
        runtime.installation(&installed).unwrap().mode,
        AivisDownloadMode::Compatible
    );
    assert!(!proofs.exists());
    println!("compatible first={first_hits:?} reuse={second_hits:?}");
}

fn split_parts_html() -> String {
    [2, 1].map(|part| {
        format!("<li><a href=\"{REPOSITORY}/download/{TAG}/{PORTABLE_PREFIX}{TAG}.7z.{part:03}\"></a></li>")
    }).concat()
}

#[tokio::test]
async fn compatible_web_fallback_coexists_with_an_official_copy_and_keeps_legacy_selection() {
    let server = Server::with_status(|path| match path {
        "/blocked" => (403, 0, Vec::new()),
        "/latest" => {
            let html = format!(
                "<include-fragment src=\"https://github.com{REPOSITORY}/expanded_assets/{TAG}\">"
            );
            (200, html.len(), html.into_bytes())
        }
        path if path.ends_with(&format!("/expanded_assets/{TAG}")) => {
            let html = split_parts_html();
            (200, html.len(), html.into_bytes())
        }
        path => {
            let (length, bytes) = reply(path);
            (200, length, bytes)
        }
    });
    let client = Client::builder().no_proxy().build().unwrap();
    let root = tempfile::tempdir().unwrap();
    let engines = root.path().join("engines");
    let store = root.path().join("proofs");
    let (_sender, cancel) = watch::channel(false);
    let resolve = |mode, api: &str| {
        let releases = &server.url;
        let client = &client;
        let api = format!("{releases}/{api}");
        async move { resolve_release(client, &api, releases, None, mode).await }
    };
    let install = |release, transport: fn(&str, &str) -> String| {
        let base = &server.url;
        install_release(
            &engines,
            &store,
            release,
            &client,
            move |name| transport(base, name),
            cancel.clone(),
            &|_| {},
        )
    };
    let transfer = |base: &str, name: &str| format!("{base}/{name}");
    let no_transfer = |_: &str, _: &str| panic!("reused installation requested a part");
    let compatible = install(
        resolve(AivisDownloadMode::Compatible, "blocked")
            .await
            .unwrap(),
        transfer,
    )
    .await
    .unwrap();
    let official = install(
        resolve(AivisDownloadMode::Official, "api").await.unwrap(),
        transfer,
    )
    .await
    .unwrap();
    assert_ne!(compatible, official);
    let restarted = AivisRuntime::new(store.clone(), None, None);
    assert_eq!(
        restarted.installation(&official).unwrap().mode,
        AivisDownloadMode::Official
    );
    assert_eq!(
        restarted.installation(&compatible).unwrap().mode,
        AivisDownloadMode::Compatible
    );
    fs::write(compatible.join("library.dat"), "changed by fixture").unwrap();
    assert_eq!(
        compatible,
        install(
            resolve(AivisDownloadMode::Compatible, "blocked")
                .await
                .unwrap(),
            no_transfer
        )
        .await
        .unwrap(),
    );
    assert_eq!(
        official,
        install(
            resolve(AivisDownloadMode::Official, "api").await.unwrap(),
            no_transfer
        )
        .await
        .unwrap(),
    );

    let legacy_root = root.path().join("legacy-engines");
    let selected = legacy_root.join(TAG);
    let unselected = legacy_root.join("1.2.2");
    for directory in [&selected, &unselected] {
        fs::create_dir_all(directory).unwrap();
        fs::write(directory.join("run.exe"), b"legacy fixture").unwrap();
        assert!(restarted.installation(directory).is_err());
    }
    let reused = install_release(
        &legacy_root,
        &store,
        resolve(AivisDownloadMode::Compatible, "blocked")
            .await
            .unwrap(),
        &client,
        |_| panic!("legacy reuse requested a part"),
        cancel.clone(),
        &|_| {},
    )
    .await
    .unwrap();
    assert_eq!(reused, selected.canonicalize().unwrap());
    let restarted = AivisRuntime::new(store.clone(), None, None);
    assert_eq!(restarted.installation(&selected).unwrap().version, TAG);
    assert!(restarted.installation(&unselected).is_err());
    restarted
        .uninstall(&legacy_root, root.path(), Some(&selected), false)
        .unwrap();
    assert!(!selected.exists());
    assert!(unselected.join("run.exe").exists());
    assert_eq!(
        restarted.installation(&official).unwrap().mode,
        AivisDownloadMode::Official
    );
    println!(
        "web fallback, both modes, and legacy reuse: {:?}",
        server.hits.lock().unwrap()
    );
}

#[tokio::test]
async fn compatible_transfer_errors_preserve_existing_installations_and_allow_retry() {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("readme.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"fixture without an executable").unwrap();
    let without_executable = zip.finish().unwrap().into_inner();
    for use_mirror in [false, true] {
        for case in [
            "missing",
            "short",
            "bad archive",
            "missing executable",
            "cancel",
        ] {
            let fail = Arc::new(AtomicBool::new(true));
            let fixture_fail = fail.clone();
            let without_executable = without_executable.clone();
            let transport = Server::with_status(move |path| {
                if path.ends_with(".zip") {
                    return (200, without_executable.len(), without_executable.clone());
                }
                let (len, mut bytes) = reply(path);
                if fixture_fail.load(Ordering::Relaxed) {
                    match case {
                        "missing" if path.ends_with(".002") => return (404, 0, Vec::new()),
                        "short" if path.ends_with(".002") => bytes.truncate(1),
                        "bad archive" => bytes.fill(0),
                        _ => {}
                    }
                }
                (200, len, bytes)
            });
            let root = tempfile::tempdir().unwrap();
            let engines = root.path().join("engines");
            let previous = engines.join("1.2.2");
            let store = root.path().join("proofs");
            fs::create_dir_all(&previous).unwrap();
            fs::write(previous.join("run.exe"), b"previous").unwrap();
            let client = Client::builder().no_proxy().build().unwrap();
            let release = |zip| {
                let html = if zip {
                    format!("<li><a href=\"{REPOSITORY}/download/{TAG}/{PORTABLE_PREFIX}{TAG}.zip\"></a></li>")
                } else {
                    split_parts_html()
                };
                PortableRelease::from_assets(
                    TAG.into(),
                    release_assets_from_html(&html, TAG, AivisDownloadMode::Compatible),
                    AivisDownloadMode::Compatible,
                )
                .unwrap()
            };
            let url_for = |name: &str| {
                if use_mirror {
                    github_url(Some(&transport.url), &format!("{RELEASES}/download/{name}"))
                } else {
                    format!("{}/download/{name}", transport.url)
                }
            };
            let (sender, cancel) = watch::channel(false);
            let error = install_release(
                &engines,
                &store,
                release(case == "missing executable"),
                &client,
                url_for,
                cancel,
                &|p| {
                    if case == "cancel" && p.downloaded_bytes > 0 {
                        sender.send_replace(true);
                    }
                },
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(
                match case {
                    "missing" => error.contains("404"),
                    "short" => error.contains("中断") || error.contains("传输不完整"),
                    "bad archive" => error.contains("无法解压"),
                    "missing executable" => error.contains("缺少 run.exe"),
                    "cancel" => error.contains("取消"),
                    _ => unreachable!(),
                },
                "{case}: {error}"
            );
            assert_eq!(fs::read_dir(&engines).unwrap().count(), 1);
            assert_eq!(fs::read(previous.join("run.exe")).unwrap(), b"previous");
            assert!(!store.with_extension("compatibility").exists());
            fail.store(false, Ordering::Relaxed);
            let (_sender, cancel) = watch::channel(false);
            let installed = install_release(
                &engines,
                &store,
                release(false),
                &client,
                url_for,
                cancel,
                &|_| {},
            )
            .await
            .unwrap();
            assert!(installed.join("run.exe").is_file());
            assert_eq!(fs::read_dir(&engines).unwrap().count(), 2);
            println!(
                "compatible mirror={use_mirror} {case}: {error}; retry published one installation"
            );
        }
    }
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
    let result = runtime
        .download(&engines, network, AivisDownloadMode::Official, |_| {})
        .await;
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
async fn official_metadata_gates_install_reuse_and_start() {
    let official = Server::new(reply);
    let client = Client::builder().no_proxy().build().unwrap();
    let root = tempfile::tempdir().unwrap();
    let engines = root.path().join("engines");
    let store = root.path().join("proofs");
    let legacy = engines.join(TAG);
    fs::create_dir_all(&legacy).unwrap();
    fs::write(legacy.join("run.exe"), "legacy").unwrap();
    let runtime = Arc::new(AivisRuntime::new(store.clone(), None, None));
    assert!(runtime.installation(&legacy).is_err());
    let api_url = format!("{}/api", official.url);
    let resolve = || {
        resolve_release(
            &client,
            &api_url,
            &official.url,
            None,
            AivisDownloadMode::Official,
        )
    };
    let transport = |name: &str| format!("{}/{name}", official.url);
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
    assert_eq!(runtime.installation(&installed).unwrap().version, TAG);
    assert_eq!(
        fs::read(installed.join("run.exe")).unwrap(),
        b"inert official fixture"
    );
    let verified = || provenance::fingerprint(&installed, || false).unwrap();
    println!(
        "archive={} tree={}",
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
    assert_eq!(api.iter().filter(|p| p.as_str() == "/api").count(), 2);
    assert_eq!(api.len(), 4);
    println!("verified official={api:?} reused_parts=0");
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
    assert!(runtime.installation(&installed).is_err());
    fs::write(installed.join("library.dat"), "verified payload").unwrap();
    fs::write(installed.join("extra.dat"), "extra").unwrap();
    assert!(runtime.installation(&installed).is_err());
    fs::remove_file(installed.join("extra.dat")).unwrap();
    assert_eq!(runtime.installation(&installed).unwrap().version, TAG);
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
            AivisDownloadMode::Official,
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
                "short" => error.contains("GitHub") || error.contains("传输不完整"),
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

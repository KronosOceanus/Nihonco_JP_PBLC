use super::{
    builtin_asset_definitions, download_asset, import_local_asset, scan_definitions,
    whisper_model_filename, AssetDefinition, DownloadOptions, WHISPER_LARGE_TURBO_MODEL_ID,
    WHISPER_SMALL_MODEL_ID,
};
use crate::dto::{AssetKind, AssetManifestItem, AssetStatus};
use crate::test_support::TempDir;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const DATA: &[u8] = b"hello world";
const PREFIX: &[u8] = b"hello ";
const TAMPERED: &[u8] = b"Hello world";
const LOCAL_NAME: &str = "local-model";
const PART_NAME: &str = "local-model.part";
const MOCK_TIMEOUT: Duration = Duration::from_secs(5);

#[test]
fn whisper_model_filenames_resolve_aliases_and_reject_unsafe_paths() {
    for model_id in [WHISPER_SMALL_MODEL_ID, WHISPER_LARGE_TURBO_MODEL_ID] {
        let filename = format!("{model_id}.bin");
        for input in [model_id, &format!("whisper-{model_id}"), &filename] {
            assert_eq!(whisper_model_filename(input).unwrap(), filename);
        }
    }
    assert_eq!(
        whisper_model_filename(" ggml-custom ").unwrap(),
        "ggml-custom.bin"
    );
    assert_eq!(whisper_model_filename("custom.BIN").unwrap(), "custom.BIN");
    for invalid in [
        "",
        "  ",
        ".",
        "..",
        "a..b",
        "../model",
        r"foo\model",
        "a/b",
        "a\0b",
        "C:model",
        "test:stream.bin",
        "NUL.bin",
        "COM1",
        "LPT².bin",
    ] {
        assert!(whisper_model_filename(invalid).is_err(), "{invalid:?}");
    }
}

#[test]
fn builtin_catalog_preserves_existing_assets_and_has_five_verified_vvms() {
    let definitions = builtin_asset_definitions();
    assert_eq!(definitions.len(), 11);
    let mut ids = std::collections::HashSet::new();
    let mut filenames = std::collections::HashSet::new();
    for definition in &definitions {
        assert!(ids.insert(&definition.manifest.id));
        assert!(filenames.insert(definition.manifest.local_path.as_deref().unwrap()));
    }
    for id in [
        "whisper-ggml-small-q5_1",
        "lindera-ipadic",
        "open-jtalk-dict",
    ] {
        assert!(ids.contains(&id.to_string()));
    }

    let turbo = definitions
        .iter()
        .find(|def| def.manifest.id == "whisper-ggml-large-v3-turbo-q5_0")
        .unwrap();
    assert_eq!(turbo.manifest.kind, AssetKind::WhisperModel);
    assert_eq!(turbo.manifest.size_bytes, 574_041_195);
    assert_eq!(
        turbo.manifest.sha256,
        "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2"
    );
    assert_eq!(
        turbo.manifest.local_path.as_deref(),
        Some("ggml-large-v3-turbo-q5_0.bin")
    );
    assert_eq!(
        turbo.sources,
        [
            "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
        ]
    );

    assert!(!ids.iter().any(|id| id.as_str() == "cuda-plugin"));
    let dictionary = definitions
        .iter()
        .find(|def| def.manifest.kind == AssetKind::LinderaDict)
        .unwrap();
    assert_eq!(dictionary.manifest.size_bytes, 10_519_912);
    assert_eq!(
        dictionary.manifest.sha256,
        "0c022e2bfcf9c406ac0a8e0f3e6fdf00ebf57c24c6c571e868b99df484f39e71"
    );
    assert_eq!(
        dictionary.sources,
        ["https://github.com/lindera/lindera/releases/download/v7.2.0/lindera-ipadic-7.2.0.zip"]
    );

    let sudachi = definitions
        .iter()
        .find(|def| def.manifest.id == "sudachidict-core")
        .unwrap();
    assert_eq!(sudachi.manifest.kind, AssetKind::SudachiDict);
    assert_eq!(sudachi.manifest.version, "20261015");
    assert_eq!(sudachi.manifest.size_bytes, 76_937_904);
    assert_eq!(
        sudachi.manifest.sha256,
        "5cf5cb7f1ea943a988e2fb5d285a9a8b3538861faefa7a2604c2cd18c387f503"
    );
    assert_eq!(
        sudachi.manifest.local_path.as_deref(),
        Some("sudachi-dictionary-20261015-core.zip")
    );

    let expected = [
        (
            "voicevox-15-sayo",
            "15.vvm",
            "0.16.0",
            65_647_574,
            "1caa2a42417f6b9bbb1a3c8ec1370724d7e153862b4d12f8c317c4e37cea786f",
            "https://316soramegu.wixsite.com/sayo-official/guideline",
            "小夜/SAYO",
        ),
        (
            "voicevox-0-zundamon",
            "0.vvm",
            "0.16.4",
            58_214_379,
            "917e592cae92a02fb7668bd9e168df4e39c8ab2f5302c2be71906c70ec4e2df2",
            "https://zunko.jp/con_ongen_kiyaku.html",
            "ずんだもん",
        ),
        (
            "voicevox-11-nurserobo",
            "11.vvm",
            "0.16.4",
            60_231_796,
            "46c209914812c13b1717331701d76491708448f90c7f8e87b5b286e5ca91341e",
            "https://www.krnr.top/rules",
            "ナースロボ＿タイプＴ",
        ),
        (
            "voicevox-18-tsurugi",
            "18.vvm",
            "0.16.4",
            61_399_262,
            "fbd69ebf1775e5e44e39db8580584601822686d0abd0383dee01dd3a0a5ffc9d",
            "https://zunko.jp/con_ongen_kiyaku.html",
            "中部つるぎ",
        ),
        (
            "voicevox-24-mitama",
            "24.vvm",
            "0.16.4",
            59_024_323,
            "7a80eac3f27d33e45ac1c23534f9e5c5967a29f4d5ec28b898fc453871f1c341",
            "https://yogataritobari.studio.site/#rules",
            "暁記ミタマ",
        ),
    ];
    let vvms: Vec<_> = definitions
        .iter()
        .filter(|definition| definition.manifest.kind == AssetKind::VoicevoxVvm)
        .collect();
    assert_eq!(vvms.len(), expected.len());
    for (id, filename, version, size, sha256, terms, character) in expected {
        let definition = vvms.iter().find(|item| item.manifest.id == id).unwrap();
        let manifest = &definition.manifest;
        assert_eq!(manifest.local_path.as_deref(), Some(filename));
        assert_eq!(manifest.version, version);
        assert_eq!(manifest.size_bytes, size);
        assert_eq!(manifest.sha256, sha256);
        assert_eq!(hex::decode(&manifest.sha256).unwrap().len(), 32);
        assert_eq!(manifest.terms_url.as_deref(), Some(terms));
        assert!(manifest.requires_terms_accept);
        assert_eq!(manifest.status, AssetStatus::NotInstalled);
        assert!(manifest.name.contains(filename));
        assert!(manifest.name.contains(character));
        assert_eq!(
            definition.sources,
            vec![format!(
                "https://github.com/VOICEVOX/voicevox_vvm/releases/download/{version}/{filename}"
            )]
        );
    }
}

struct Reply {
    status: &'static str,
    body: &'static [u8],
    content_length: usize,
    content_range: Option<&'static str>,
    keep_open: bool,
}

impl Reply {
    fn new(status: &'static str, body: &'static [u8]) -> Self {
        Self {
            status,
            body,
            content_length: body.len(),
            content_range: None,
            keep_open: false,
        }
    }

    fn partial_body(keep_open: bool) -> Self {
        Self {
            content_length: DATA.len(),
            keep_open,
            ..Self::new("200 OK", PREFIX)
        }
    }

    fn send(self, mut stream: TcpStream) {
        let mut response = format!(
            "HTTP/1.1 {}\r\nConnection: close\r\nContent-Length: {}\r\n",
            self.status, self.content_length,
        )
        .into_bytes();
        if let Some(range) = self.content_range {
            write!(response, "Content-Range: {range}\r\n").unwrap();
        }
        response.extend_from_slice(b"\r\n");
        response.extend_from_slice(self.body);
        stream.write_all(&response).unwrap();
        if self.keep_open {
            // Do not end the response mid-body: allow the cancellation callback to
            // run while the server is still connected. The read timeout bounds this
            // wait even if cancellation is broken and both ends expect more data.
            let _ = stream.read(&mut [0]);
        }
    }
}

struct Exchange {
    path: &'static str,
    range: Option<String>,
    reply: Reply,
}

impl Exchange {
    fn new(path: &'static str, range: Option<usize>, reply: Reply) -> Self {
        Self {
            path,
            range: range.map(|offset| format!("bytes={offset}-")),
            reply,
        }
    }

    fn handle(self, mut stream: TcpStream) {
        stream.set_read_timeout(Some(MOCK_TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(MOCK_TIMEOUT)).unwrap();
        let mut request = BufReader::new((&mut stream).take(8192));
        let mut request_line = String::new();
        request.read_line(&mut request_line).unwrap();
        let mut words = request_line.split_whitespace();
        assert_eq!(words.next(), Some("GET"), "request: {request_line:?}");
        assert_eq!(words.next(), Some(self.path), "request: {request_line:?}");

        let mut range = None;
        loop {
            let mut line = String::new();
            assert_ne!(
                request.read_line(&mut line).unwrap(),
                0,
                "missing header end"
            );
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("range") {
                    assert!(range.replace(value.trim().to_owned()).is_none());
                }
            }
        }
        assert_eq!(range, self.range, "Range for {}", self.path);
        self.reply.send(stream);
    }
}

struct MockHttp {
    addr: SocketAddr,
    worker: JoinHandle<()>,
}

impl MockHttp {
    fn start(script: Vec<Exchange>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            for exchange in script {
                let deadline = Instant::now() + MOCK_TIMEOUT;
                let stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            assert!(
                                Instant::now() < deadline,
                                "no request for {}",
                                exchange.path
                            );
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("mock HTTP accept failed: {error}"),
                    }
                };
                // The accepted socket can inherit nonblocking mode on some systems.
                stream.set_nonblocking(false).unwrap();
                exchange.handle(stream);
            }
        });
        Self { addr, worker }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn finish(self) {
        if let Err(panic) = self.worker.join() {
            std::panic::resume_unwind(panic);
        }
    }
}

fn definition(sources: Vec<String>) -> AssetDefinition {
    AssetDefinition {
        manifest: AssetManifestItem {
            id: "test-model".into(),
            kind: AssetKind::WhisperModel,
            name: "Display name".into(),
            version: "1".into(),
            size_bytes: DATA.len() as u64,
            sha256: hex::encode(Sha256::digest(DATA)),
            terms_url: None,
            requires_terms_accept: false,
            status: AssetStatus::NotInstalled,
            local_path: Some(LOCAL_NAME.into()),
        },
        sources,
    }
}

fn assert_installed(dir: &TempDir, path: std::path::PathBuf) {
    assert_eq!(path, dir.join(LOCAL_NAME));
    assert_eq!(fs::read(path).unwrap(), DATA);
    assert!(!dir.join(PART_NAME).exists());
    assert!(!dir.join("Display name").exists());
}

#[test]
fn primary_500_falls_back_to_mirror() {
    let dir = TempDir::new("download-mirror");
    let server = MockHttp::start(vec![
        Exchange::new(
            "/primary",
            None,
            Reply::new("500 Internal Server Error", b""),
        ),
        Exchange::new("/mirror", None, Reply::new("200 OK", DATA)),
    ]);
    let def = definition(vec![server.url("/primary"), server.url("/mirror")]);
    fs::write(dir.join(LOCAL_NAME), b"old installed model").unwrap();
    let options = DownloadOptions::new(dir.path());
    let mut events = Vec::new();
    let outcome = download_asset(&def, &options, &AtomicBool::new(false), |event| {
        events.push(event.clone());
    });
    server.finish();

    assert_installed(&dir, outcome.unwrap());
    let last = events.last().expect("missing download progress");
    assert_eq!(last.asset_id, def.manifest.id);
    assert_eq!(last.stage, "complete");
    assert_eq!(last.downloaded_bytes, DATA.len() as u64);
    assert_eq!(last.total_bytes, Some(DATA.len() as u64));
}

#[test]
fn interrupted_download_resumes_with_range_206() {
    let dir = TempDir::new("download-resume");
    let server = MockHttp::start(vec![
        Exchange::new("/model", None, Reply::partial_body(false)),
        Exchange::new(
            "/model",
            Some(PREFIX.len()),
            Reply {
                content_range: Some("bytes 6-10/11"),
                ..Reply::new("206 Partial Content", &DATA[PREFIX.len()..])
            },
        ),
    ]);
    let def = definition(vec![server.url("/model")]);
    let options = DownloadOptions::new(dir.path());
    let cancelled = AtomicBool::new(false);
    assert!(download_asset(&def, &options, &cancelled, |_| {}).is_err());
    assert!(!dir.join(LOCAL_NAME).exists());
    assert_eq!(fs::read(dir.join(PART_NAME)).unwrap(), PREFIX);

    let outcome = download_asset(&def, &options, &cancelled, |_| {});
    server.finish();
    assert_installed(&dir, outcome.unwrap());
}

#[test]
fn range_ignored_with_200_replaces_stale_partial() {
    let dir = TempDir::new("download-range-ignored");
    let stale = b"XXXXXX";
    fs::write(dir.join(PART_NAME), stale).unwrap();
    let server = MockHttp::start(vec![Exchange::new(
        "/model",
        Some(stale.len()),
        Reply::new("200 OK", DATA),
    )]);
    let def = definition(vec![server.url("/model")]);
    let options = DownloadOptions::new(dir.path());
    let outcome = download_asset(&def, &options, &AtomicBool::new(false), |_| {});
    server.finish();
    assert_installed(&dir, outcome.unwrap());
}

#[test]
fn same_size_tampered_download_fails_hash_verification() {
    let dir = TempDir::new("download-hash");
    assert_eq!(TAMPERED.len(), DATA.len());
    // Do not replace an existing file with a response that fails verification.
    fs::write(dir.join(LOCAL_NAME), DATA).unwrap();
    let server = MockHttp::start(vec![Exchange::new(
        "/model",
        None,
        Reply::new("200 OK", TAMPERED),
    )]);
    let def = definition(vec![server.url("/model")]);
    let options = DownloadOptions::new(dir.path());
    let outcome = download_asset(&def, &options, &AtomicBool::new(false), |_| {});
    server.finish();
    let error = outcome.unwrap_err().to_string();
    assert!(error.contains("SHA-256 mismatch"), "{error}");
    assert_installed(&dir, dir.join(LOCAL_NAME));
}

#[test]
fn cancellation_after_progress_preserves_partial() {
    let dir = TempDir::new("download-cancel");
    let server = MockHttp::start(vec![Exchange::new(
        "/model",
        None,
        Reply::partial_body(true),
    )]);
    let def = definition(vec![server.url("/model")]);
    let options = DownloadOptions::new(dir.path());
    let cancelled = AtomicBool::new(false);
    let mut written = 0;
    let outcome = download_asset(&def, &options, &cancelled, |event| {
        if event.stage == "downloading" && event.downloaded_bytes > 0 {
            written = event.downloaded_bytes as usize;
            cancelled.store(true, Ordering::Relaxed);
        }
    });
    server.finish();
    let error = outcome.unwrap_err().to_string();
    assert!(error.contains("cancelled"), "{error}");
    assert!((1..=PREFIX.len()).contains(&written));
    assert!(!dir.join(LOCAL_NAME).exists());
    assert_eq!(fs::read(dir.join(PART_NAME)).unwrap(), &DATA[..written]);
}

#[test]
fn out_of_range_416_retries_same_source_without_range() {
    let dir = TempDir::new("download-416");
    let oversized = b"partial longer than the model";
    fs::write(dir.join(PART_NAME), oversized).unwrap();
    let server = MockHttp::start(vec![
        Exchange::new(
            "/model",
            Some(oversized.len()),
            Reply {
                content_range: Some("bytes */11"),
                ..Reply::new("416 Range Not Satisfiable", b"")
            },
        ),
        Exchange::new("/model", None, Reply::new("200 OK", DATA)),
    ]);
    let def = definition(vec![server.url("/model")]);
    let options = DownloadOptions::new(dir.path());
    let outcome = download_asset(&def, &options, &AtomicBool::new(false), |_| {});
    server.finish();
    assert_installed(&dir, outcome.unwrap());
}

#[test]
fn local_import_validates_and_copies_to_manifest_filename() {
    let source_dir = TempDir::new("import-source");
    let destination = TempDir::new("import-destination");
    let source = source_dir.join("source.bin");
    fs::write(&source, DATA).unwrap();

    let mut def = definition(vec![]);
    let target = import_local_asset(&source, &def, destination.path()).unwrap();
    assert_installed(&destination, target);
    assert_eq!(fs::read(&source).unwrap(), DATA);

    def.manifest.local_path = None;
    def.manifest.name = "fallback.bin".into();
    def.manifest.sha256.clear();
    let target = import_local_asset(&source, &def, destination.path()).unwrap();
    assert_eq!(target, destination.join("fallback.bin"));
    assert_eq!(fs::read(target).unwrap(), DATA);
}

#[test]
fn local_import_rejects_incorrect_size_and_hash() {
    let dir = TempDir::new("import-invalid");
    let source = dir.join("source.bin");
    let destination = dir.join("out");
    let def = definition(vec![]);
    for (data, expected) in [
        (b"too small".as_slice(), "size mismatch"),
        (TAMPERED, "SHA-256 mismatch"),
    ] {
        fs::write(&source, data).unwrap();
        let error = import_local_asset(&source, &def, &destination)
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{error}");
        assert!(!destination.join(LOCAL_NAME).exists());
        assert_eq!(fs::read(&source).unwrap(), data);
    }
}

#[test]
fn local_import_does_not_remove_an_existing_staging_path_used_as_source() {
    let dir = TempDir::new("import-staging-conflict");
    let source = dir.join("local-model.import.part");
    fs::write(&source, DATA).unwrap();
    let def = definition(vec![]);

    assert!(import_local_asset(&source, &def, dir.path()).is_err());
    assert_eq!(fs::read(source).unwrap(), DATA);
    assert!(!dir.join(LOCAL_NAME).exists());
}

#[test]
fn rejects_misaligned_content_range_without_modifying_partial() {
    let dir = TempDir::new("download-bad-content-range");
    fs::write(dir.join(PART_NAME), PREFIX).unwrap();
    let server = MockHttp::start(vec![Exchange::new(
        "/model",
        Some(PREFIX.len()),
        Reply {
            // Starts one byte before the requested offset, but is otherwise valid.
            content_range: Some("bytes 5-10/11"),
            ..Reply::new("206 Partial Content", &DATA[5..])
        },
    )]);
    let def = definition(vec![server.url("/model")]);
    let options = DownloadOptions::new(dir.path());
    let outcome = download_asset(&def, &options, &AtomicBool::new(false), |_| {});
    server.finish();

    let error = outcome.unwrap_err().to_string();
    assert!(error.contains("Content-Range"), "{error}");
    assert_eq!(fs::read(dir.join(PART_NAME)).unwrap(), PREFIX);
    assert!(!dir.join(LOCAL_NAME).exists());
}

#[test]
fn complete_partial_is_verified_and_committed_after_416() {
    let dir = TempDir::new("download-416-complete");
    fs::write(dir.join(PART_NAME), DATA).unwrap();
    let server = MockHttp::start(vec![Exchange::new(
        "/model",
        Some(DATA.len()),
        Reply {
            content_range: Some("bytes */11"),
            ..Reply::new("416 Range Not Satisfiable", b"")
        },
    )]);
    let def = definition(vec![server.url("/model")]);
    let options = DownloadOptions::new(dir.path());
    let outcome = download_asset(&def, &options, &AtomicBool::new(false), |_| {});
    server.finish();
    assert_installed(&dir, outcome.unwrap());
}

#[test]
fn download_checks_cancellation_terms_and_hash_before_requesting() {
    let dir = TempDir::new("download-preflight");
    let server = MockHttp::start(vec![Exchange::new(
        "/accepted",
        None,
        Reply::new("200 OK", DATA),
    )]);
    let mut def = definition(vec![server.url("/must-not-request")]);
    let mut options = DownloadOptions::new(dir.path());
    let cancelled = AtomicBool::new(true);
    let outcome = download_asset(&def, &options, &cancelled, |_| {});
    let error = outcome.unwrap_err().to_string();
    assert!(error.contains("cancelled"), "{error}");

    cancelled.store(false, Ordering::Relaxed);
    def.manifest.requires_terms_accept = true;
    let outcome = download_asset(&def, &options, &cancelled, |_| {});
    let error = outcome.unwrap_err().to_string();
    assert!(error.contains("terms"), "{error}");

    options.terms_accepted = true;
    let hash = std::mem::take(&mut def.manifest.sha256);
    let outcome = download_asset(&def, &options, &cancelled, |_| {});
    let error = outcome.unwrap_err().to_string();
    assert!(error.contains("SHA-256"), "{error}");
    assert!(!dir.join(LOCAL_NAME).exists());
    assert!(!dir.join(PART_NAME).exists());

    def.manifest.sha256 = hash;
    def.sources[0] = server.url("/accepted");
    let outcome = download_asset(&def, &options, &cancelled, |_| {});
    server.finish();
    assert_installed(&dir, outcome.unwrap());
}

#[test]
fn scan_reports_installed_error_and_missing() {
    let dir = TempDir::new("scan-assets");
    let installed = definition(vec![]);
    let mut wrong_size = definition(vec![]);
    wrong_size.manifest.id = "wrong-size".into();
    wrong_size.manifest.local_path = Some("wrong-size.bin".into());
    let mut wrong_hash = definition(vec![]);
    wrong_hash.manifest.id = "wrong-hash".into();
    wrong_hash.manifest.local_path = Some("wrong-hash.bin".into());
    let mut directory = definition(vec![]);
    directory.manifest.id = "directory".into();
    directory.manifest.local_path = Some("directory.bin".into());
    let mut missing = definition(vec![]);
    missing.manifest.id = "missing".into();
    missing.manifest.name = "missing.bin".into();
    missing.manifest.local_path = None;

    fs::write(dir.join(LOCAL_NAME), DATA).unwrap();
    fs::write(dir.join("wrong-size.bin"), b"short").unwrap();
    fs::write(dir.join("wrong-hash.bin"), TAMPERED).unwrap();
    fs::create_dir(dir.join("directory.bin")).unwrap();
    let definitions = [installed, wrong_size, wrong_hash, directory, missing];
    let scanned = scan_definitions(dir.path(), &definitions).unwrap();
    assert_eq!(scanned.len(), definitions.len());
    for (item, (def, (filename, status))) in scanned.iter().zip(definitions.iter().zip([
        (LOCAL_NAME, AssetStatus::Installed),
        ("wrong-size.bin", AssetStatus::Error),
        ("wrong-hash.bin", AssetStatus::Error),
        ("directory.bin", AssetStatus::Error),
        ("missing.bin", AssetStatus::NotInstalled),
    ])) {
        assert_eq!(item.id, def.manifest.id);
        assert_eq!(item.status, status, "{}", item.id);
        assert_eq!(item.local_path.as_deref(), dir.join(filename).to_str());
    }
}

#[test]
#[cfg(any(windows, unix))]
fn managed_model_downloads_reject_linked_directories_before_access() {
    use super::{download_multifile_model, manifest, REAZON_MODEL_DIR, REAZON_PUNCT_ID};
    use crate::dto::ReazonModelVariant;

    let user_data = TempDir::new("model-boundary");
    let outside = TempDir::new("model-outside");
    fs::write(outside.join("keep.txt"), b"untouched").unwrap();
    let models = user_data.join("models");
    let mut options = DownloadOptions::new(&models);
    options.managed_root = Some(user_data.path().to_owned());
    let punct = manifest::reazon_punct_definition();
    let reazon = manifest::reazon_definition(ReazonModelVariant::Int8);
    let mut single = builtin_asset_definitions().into_iter()
        .find(|asset| asset.manifest.kind == AssetKind::WhisperModel).unwrap();
    single.sources.clear();
    let cancelled = AtomicBool::new(false);
    let linked_staging = models.join(format!("{REAZON_PUNCT_ID}.download"));
    let legacy = models.join(REAZON_MODEL_DIR);
    for (link, definition) in [
        (&models, &reazon),
        (&linked_staging, &punct),
        (&models.join(REAZON_PUNCT_ID), &punct),
        (&legacy, &reazon),
    ] {
        #[cfg(windows)]
        {
            let output = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link).arg(outside.path()).output().unwrap();
            assert!(output.status.success(), "{output:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), link).unwrap();
        let error = download_multifile_model(definition, &options, &cancelled, true, |_| {}).unwrap_err();
        assert!(error.to_string().contains("经过链接"));
        if link == &models {
            let error = download_asset(&single, &options, &cancelled, |_| {}).unwrap_err();
            assert!(error.to_string().contains("经过链接"));
        }
        assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);
        #[cfg(windows)]
        fs::remove_dir(link).unwrap();
        #[cfg(unix)]
        fs::remove_file(link).unwrap();
        if link == &models {
            fs::create_dir(&models).unwrap();
        }
    }
}

#[test]
fn punctuation_members_use_pinned_mirrors_and_strict_hashes() {
    use super::{bundle_member, manifest, validate_file, validate_reazon_punct};
    let definition = manifest::reazon_punct_definition();
    let dir = TempDir::new("punct-members");
    let cancelled = AtomicBool::new(false);
    assert_eq!(definition.manifest.size_bytes, 43_900_016);
    let mut fingerprint = Sha256::new();
    for file in manifest::PUNCT_FILES {
        fingerprint.update(hex::decode(file.2).unwrap());
        let member = bundle_member(&definition, file, true);
        let urls = &member.sources;
        let path = urls[0].strip_prefix("https://hf-mirror.com/").unwrap();
        assert_eq!(urls[1], format!("https://huggingface.co/{path}"));
        assert!(path.contains(if file.0 == "LICENSE" {
            "8cb03f54cb9e30e72459e5f1cedc6d89c7d8dcb5"
        } else {
            manifest::PUNCT_REV
        }));
        assert_eq!(
            bundle_member(&definition, file, false).sources,
            [urls[1].clone(), urls[0].clone()]
        );
        let path = dir.join(file.0);
        fs::File::create(&path).unwrap().set_len(file.1).unwrap();
        assert!(validate_file(&path, &member, true, &cancelled)
            .unwrap_err()
            .to_string()
            .contains("SHA-256"));
    }
    assert_eq!(definition.manifest.sha256, hex::encode(fingerprint.finalize()));
    assert!(validate_reazon_punct(dir.path(), &cancelled).is_err());
}

#[test]
#[ignore = "requires the verified bundle and network access to resume tokenizer_config.json"]
fn punctuation_bundle_resumes_and_publishes_atomically() {
    use super::{download_multifile_model, manifest, validate_reazon_punct, REAZON_PUNCT_ID};
    let source = std::path::PathBuf::from(std::env::var_os("NIHONCO_PUNCT_TEST_BUNDLE").unwrap());
    let root = TempDir::new("punct-resume");
    let target = root.join(REAZON_PUNCT_ID);
    let staging = root
        .join(&format!("{REAZON_PUNCT_ID}.download"))
        .join("files");
    fs::create_dir_all(&staging).unwrap();
    for (name, _, _) in manifest::PUNCT_FILES {
        if name != "tokenizer_config.json" {
            fs::copy(source.join(name), staging.join(name)).unwrap();
        }
    }
    let part = staging.join("tokenizer_config.json.part");
    let config = fs::read(source.join("tokenizer_config.json")).unwrap();
    fs::write(&part, &config[..64]).unwrap();
    let definition = manifest::reazon_punct_definition();
    let options = DownloadOptions::new(root.path());
    let cancelled = AtomicBool::new(false);
    assert!(
        download_multifile_model(&definition, &options, &cancelled, true, |event| {
            if event.stage == "downloading" {
                assert_eq!(
                    event.downloaded_bytes,
                    definition.manifest.size_bytes - config.len() as u64 + 64
                );
                cancelled.store(true, Ordering::Relaxed);
            }
        })
        .is_err()
    );
    assert_eq!(fs::read(&part).unwrap(), config[..64]);
    assert!(!target.exists());

    cancelled.store(false, Ordering::Relaxed);
    let published = download_multifile_model(&definition, &options, &cancelled, true, |event| {
        assert_eq!(target.exists(), event.stage == "complete");
    })
    .unwrap();
    assert_eq!(published, target);
    assert!(!staging.exists());
    validate_reazon_punct(&published, &cancelled).unwrap();
    assert_eq!(
        scan_definitions(root.path(), &[definition]).unwrap()[0].status,
        AssetStatus::Installed
    );
}

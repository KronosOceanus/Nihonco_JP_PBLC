use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use nihonco_core::assets::DownloadOptions;
use nihonco_core::dto::{AsrBackendKind, WordProgress, WordStage};

use super::*;

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static SEQUENCE: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "nihonco-app-test-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn app_state(dir: &Path) -> AppState {
    let cfg = AppConfig::default();
    let store = Arc::new(SqliteStudyStore::open(dir.join("nihonco.db")).unwrap());
    AppState {
        core: Arc::new(CoreService::new(
            cfg.clone(),
            Arc::new(MockTtsEngine),
            Arc::new(MockAsrEngine),
            Arc::new(MockTokenizer),
            store.clone(),
        )),
        store,
        mic: Arc::new(NativeMicRecorder::new(cfg.mic)),
        database_writes: RwLock::new(()),
        config_path: dir.join("config.json"),
        config_write: Mutex::new(()),
        runtime_root: dir.join("runtime"),
        user_data: dir.join("data"),
        live2d: Live2dLibrary::new(dir.join("data/live2d")),
        downloads: Arc::default(),
        avatar_frame_rates_path: dir.join("avatar-frame-rates.state"),
        avatar_frame_rates: Mutex::new(DEFAULT_AVATAR_FRAME_RATES),
        tts_idle_secs: Arc::new(AtomicU32::new(cfg.tts.idle_unload_secs)),
        tokenizer_ready: false,
    }
}

fn word(name: &str) -> WordProgress {
    WordProgress {
        word: name.into(),
        reading: "かな".into(),
        gloss_zh: "释义".into(),
        jlpt_level: Some("N5".into()),
        stage: WordStage::Learning,
        streak: 1,
        interval_days: 1.0,
        due_at_ms: 0,
        alts: vec!["别名".into()],
    }
}

#[test]
fn wordbook_pages_and_deletes_persisted_entries() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    state.store.upsert_word(&word("猫")).unwrap();
    state.store.upsert_word(&word("犬")).unwrap();
    let first = state.wordbook_page(1, 0).unwrap();
    let second = state.wordbook_page(1, 1).unwrap();
    assert_eq!(first.total, 2.0);
    assert_eq!(first.items.len(), 1);
    assert_ne!(first.items[0].word, second.items[0].word);
    assert_eq!(first.items[0].alts, ["别名"]);
    let deleted = &first.items[0].word;
    assert!(state.store.delete_word(deleted).unwrap());
    assert!(!state.store.delete_word(deleted).unwrap());
    let page = state.wordbook_page(10, 0).unwrap();
    assert_eq!(page.total, 1.0);
    assert_eq!(page.items[0].word, second.items[0].word);
}

#[test]
fn scene_selection_round_trips_and_rejects_unknown_ids() {
    use crate::commands::chat::select_scene;

    let dir = TestDir::new();
    let state = app_state(&dir.0);
    assert!(state.core.active_scene().is_none());
    assert_eq!(state.core.list_scenes().len(), 4);
    assert_eq!(
        select_scene(&state.core, Some("cafe".into()))
            .unwrap()
            .as_deref(),
        Some("cafe")
    );
    assert!(select_scene(&state.core, Some("unknown".into())).is_err());
    assert_eq!(state.core.active_scene().unwrap().id, "cafe");
    assert!(select_scene(&state.core, None).unwrap().is_none());
}

#[test]
fn cache_cleanup_keeps_active_downloads_imports_and_finished_assets() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let models = state.asset_destination(AssetKind::WhisperModel);
    let archives = state.asset_destination(AssetKind::LinderaDict);
    fs::create_dir_all(&models).unwrap();
    fs::create_dir_all(&archives).unwrap();
    let active_download = models.join(format!("{WHISPER_MODEL}.part"));
    let active_import = archives.join("lindera-ipadic.tar.gz.import.part");
    let finished = models.join(WHISPER_MODEL);
    let stale = archives.join("stale.part");
    for path in [&active_download, &active_import, &finished, &stale] {
        fs::write(path, b"asset").unwrap();
    }
    state.store.put_enrich_cache("猫", "{}", None).unwrap();
    let download = state
        .begin_download("whisper-ggml-small-q5_1".into())
        .unwrap();
    let import = state.begin_asset_import("lindera-ipadic".into()).unwrap();
    assert!(!state.cancel_download("lindera-ipadic").unwrap());

    let summary = state.clear_app_cache().unwrap();
    assert_eq!(
        (
            summary.enrichEntries,
            summary.partialFiles,
            summary.freedBytes
        ),
        (1.0, 1.0, 5.0)
    );
    assert!(state.store.get_enrich_cache("猫", 0).unwrap().is_none());
    assert!(!stale.exists());
    assert!(active_download.is_file() && active_import.is_file() && finished.is_file());
    drop((download, import));
    let summary = state.clear_app_cache().unwrap();
    assert_eq!(
        (
            summary.enrichEntries,
            summary.partialFiles,
            summary.freedBytes
        ),
        (0.0, 2.0, 10.0)
    );
    assert!(!active_download.exists() && !active_import.exists() && finished.is_file());
}

#[test]
fn backup_checkpoints_and_copies_config_and_study_progress() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let mut cfg = AppConfig::default();
    cfg.llm.api_key = "local-test-key".into();
    config::save(&state.config_path, &cfg).unwrap();
    state.store.upsert_word(&word("猫")).unwrap();

    let dest = dir.0.join("backups");
    let path = state.export_data_backup(&dest).unwrap();
    assert_eq!(path.parent(), Some(dest.as_path()));
    assert!(path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("nihonco-backup-"));
    assert_eq!(fs::read_dir(&path).unwrap().count(), 2);
    assert_eq!(
        config::load(&path.join("config.json")).unwrap().llm.api_key,
        "local-test-key"
    );
    let copy = SqliteStudyStore::open(path.join("nihonco.db")).unwrap();
    copy.integrity_check().unwrap();
    assert_eq!(copy.get_word("猫").unwrap().unwrap().alts, ["别名"]);
    assert_ne!(path, state.export_data_backup(&dest).unwrap());

    fs::remove_file(&state.config_path).unwrap();
    let defaults = state.export_data_backup(&dest).unwrap();
    assert!(config::load(&defaults.join("config.json"))
        .unwrap()
        .llm
        .api_key
        .is_empty());

    fs::create_dir(&state.config_path).unwrap();
    assert!(state.export_data_backup(&dest).is_err());
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 3);
}

fn local_http() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (listener, url)
}

fn read_request(listener: &TcpListener) -> (TcpStream, String) {
    let (stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut request = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
            break;
        }
        request.push_str(&line);
    }
    (reader.into_inner(), request)
}

#[test]
fn asset_scan_checks_managed_files_and_local_import() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let initial = state.scan_asset_manifest().unwrap();
    for kind in [
        AssetKind::VoicevoxVvm,
        AssetKind::LinderaDict,
        AssetKind::CudaPack,
    ] {
        assert_eq!(
            initial
                .iter()
                .find(|item| item.kind == kind)
                .unwrap()
                .status,
            AssetStatus::NotInstalled
        );
    }

    let source = dir.0.join("local-archive");
    fs::write(&source, b"local").unwrap();
    let definitions = assets::builtin_asset_definitions();
    let asset = |kind| {
        definitions
            .iter()
            .find(|def| def.manifest.kind == kind)
            .unwrap()
    };
    assert!(assets::import_local_asset(
        &source,
        asset(AssetKind::VoicevoxVvm),
        state.asset_destination(AssetKind::VoicevoxVvm),
    )
    .is_err());
    let installed = assets::import_local_asset(
        &source,
        asset(AssetKind::LinderaDict),
        state.asset_destination(AssetKind::LinderaDict),
    )
    .unwrap();
    let models = state.asset_destination(AssetKind::WhisperModel);
    fs::create_dir_all(&models).unwrap();
    fs::write(models.join(WHISPER_MODEL), b"invalid model").unwrap();

    let scanned = state.scan_asset_manifest().unwrap();
    let item = |kind| scanned.iter().find(|item| item.kind == kind).unwrap();
    let dictionary = item(AssetKind::LinderaDict);
    assert_eq!(dictionary.status, AssetStatus::Installed);
    assert_eq!(dictionary.local_path.as_deref(), installed.to_str());
    assert_eq!(dictionary.size_bytes, 5);
    let whisper = item(AssetKind::WhisperModel);
    assert_eq!(whisper.status, AssetStatus::Error);
    assert_eq!(
        whisper.local_path.as_deref(),
        models.join(WHISPER_MODEL).to_str()
    );
}

#[test]
fn asset_download_blocks_terms_then_cancels_and_resumes() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let mut definition = assets::builtin_asset_definitions()
        .into_iter()
        .find(|entry| entry.manifest.kind == AssetKind::VoicevoxVvm)
        .unwrap();
    let id = &definition.manifest.id;
    let dest = state.asset_destination(AssetKind::VoicevoxVvm);
    let mut options = DownloadOptions::new(&dest);
    let job = state.begin_download(id.clone()).unwrap();
    assert!(state.begin_download(id.clone()).is_err());
    assert!(
        assets::download_asset(&definition, &options, &job.cancelled, |_| {})
            .unwrap_err()
            .to_string()
            .contains("terms must be accepted")
    );
    assert!(!dest.exists());
    drop(job);
    assert!(!state.cancel_download(id).unwrap());

    let (listener, url) = local_http();
    definition.sources = vec![url];
    definition.manifest.size_bytes = 65_536;
    definition.manifest.sha256 =
        "de2f256064a0af797747c2b97505dc0b9f3df0de4f489eac731c23ae9ca9cc31".into();
    options.terms_accepted = true;
    let server = thread::spawn(move || {
        let body = vec![0; 65_536];
        let (mut first, request) = read_request(&listener);
        assert!(!request.to_ascii_lowercase().contains("range:"));
        write!(
            first,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        let _ = first.write_all(&body);
        drop(first);
        let (mut second, request) = read_request(&listener);
        let offset = request
            .to_ascii_lowercase()
            .lines()
            .find_map(|line| line.strip_prefix("range: bytes="))
            .unwrap()
            .trim_end_matches('-')
            .parse::<usize>()
            .unwrap();
        assert!((1..body.len()).contains(&offset));
        write!(second,
            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {offset}-{}/{}\r\nConnection: close\r\n\r\n",
            body.len() - offset, body.len() - 1, body.len()
        ).unwrap();
        second.write_all(&body[offset..]).unwrap();
    });

    let job = state.begin_download(id.clone()).unwrap();
    let mut stages = Vec::new();
    let failure = assets::download_asset(&definition, &options, &job.cancelled, |event| {
        stages.push(event.stage.clone());
        if event.stage == "downloading" {
            assert!(state.cancel_download(id).unwrap());
        }
    })
    .unwrap_err();
    assert!(failure.to_string().contains("download cancelled"));
    assert_eq!(stages, ["downloading", "cancelled"]);
    let partial = dest.join("15.vvm.part");
    assert!(partial.metadata().unwrap().len() > 0);
    assert!(!dest.join("15.vvm").exists());
    drop(job);

    let job = state.begin_download(id.clone()).unwrap();
    let mut stages = Vec::new();
    let path = assets::download_asset(&definition, &options, &job.cancelled, |event| {
        stages.push(event.stage.clone());
    })
    .unwrap();
    server.join().unwrap();
    assert!(stages.iter().any(|stage| stage == "downloading"));
    assert!(stages.ends_with(&["verifying".into(), "complete".into()]));
    assert_eq!(path.metadata().unwrap().len(), 65_536);
    assert!(!partial.exists());
}

#[test]
fn http_tts_switch_probes_and_keeps_last_engine_on_failure() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let (listener, url) = local_http();
    let server = thread::spawn(move || {
        let body =
            r#"[{"name":"Test","speaker_uuid":"speaker","styles":[{"id":888,"name":"Normal"}]}]"#;
        for _ in 0..2 {
            let (mut stream, request) = read_request(&listener);
            assert!(request.starts_with("GET /speakers HTTP/"));
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let mut cfg = state.core.get_config().unwrap();
    cfg.tts.mode = TtsProviderMode::ExternalHttp;
    cfg.tts.external_url = Some(url);
    let active = state.update_config(cfg, Some("voice")).unwrap();
    assert_eq!(active.tts.speaker_id, 888);
    assert_eq!(state.health().unwrap().tts_engine_id, "voicevox-http");
    assert_eq!(state.health().unwrap().asr.kind, AsrBackendKind::Mock);
    assert_eq!(state.core.list_tts_speakers().unwrap()[0].styles[0].id, 888);
    server.join().unwrap();

    let (listener, failing_url) = local_http();
    let failure_server = thread::spawn(move || {
        let (mut stream, _) = read_request(&listener);
        stream
            .write_all(
                b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
    });
    let mut invalid = active.clone();
    invalid.tts.external_url = Some(failing_url);
    let failure = state.update_config(invalid, Some("voice")).unwrap_err();
    failure_server.join().unwrap();
    assert!(failure.to_string().contains("503"));
    assert_eq!(state.health().unwrap().tts_engine_id, "voicevox-http");
    assert_eq!(
        state.core.get_config().unwrap().tts.external_url,
        active.tts.external_url
    );
    assert_eq!(
        config::load(&state.config_path).unwrap().tts.external_url,
        active.tts.external_url
    );

    let mut builtin = active;
    builtin.tts.mode = TtsProviderMode::VoicevoxBuiltin;
    let builtin = state.update_config(builtin, Some("voice")).unwrap();
    assert_eq!(builtin.tts.speaker_id, TtsConfig::default().speaker_id);
    assert_eq!(state.health().unwrap().tts_engine_id, "mock-tts");
}

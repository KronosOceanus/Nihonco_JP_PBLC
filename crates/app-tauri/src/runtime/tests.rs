use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use std::fs;
use std::time::Duration;

#[cfg(windows)]
use nihonco_audio::tts_voicevox::VoicevoxConfig;
use nihonco_core::assets::{self, DownloadOptions};
use nihonco_core::dto::{
    AsrBackendKind, AsrProviderMode, AssetKind, AssetStatus, ReazonModelVariant, WordProgress,
    WordStage,
};
use nihonco_core::service::MockAsrEngine;
use nihonco_core::traits::StudyStore;

#[cfg(windows)]
use super::assets::user_vvm_dir;
use super::assets::{open_jtalk_installed, OPEN_JTALK_DIR, WHISPER_MODEL};
use super::voice::select_vvm_dir;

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

pub(crate) fn app_state(dir: &Path) -> AppState {
    app_state_with_runtime(dir, dir.join("runtime"))
}

pub(crate) fn app_state_with_runtime(dir: &Path, runtime_root: PathBuf) -> AppState {
    let cfg = AppConfig::default();
    let store = Arc::new(SqliteStudyStore::open(dir.join("nihonco.db")).unwrap());
    AppState {
        app: None,
        avatar_capabilities: Default::default(),
        wake: Default::default(),
        wake_changed: Default::default(),
        wake_resources: Default::default(),
        conversation: Default::default(),
        core: Arc::new(CoreService::new(
            cfg.clone(),
            Arc::new(MockTtsEngine),
            Arc::new(MockAsrEngine),
            Arc::new(MockTokenizer),
            store.clone(),
        )),
        store,
        mic: Arc::new(NativeMicRecorder::new(cfg.mic)),
        recording: Arc::default(),
        mic_warming_up: Arc::new(AtomicBool::new(false)),
        memory_scheduler: Arc::default(),
        database_writes: RwLock::new(()),
        config_path: dir.join("config.json"),
        config_write: Mutex::new(()),
        character_switch: Mutex::new(()),
        runtime_root,
        user_data: dir.join("data"),
        live2d: Live2dLibrary::new(dir.join("data/live2d")),
        downloads: Arc::default(),
        avatar_frame_rates_path: dir.join("avatar-frame-rates.state"),
        avatar_frame_rates: Mutex::new(DEFAULT_AVATAR_FRAME_RATES),
        tts_idle_secs: Arc::new(AtomicU32::new(cfg.tts.idle_unload_secs)),
        tts_generation: Default::default(),
        previews: Default::default(),
        tts_cache: Mutex::new(HashMap::new()),
        voice_sample_cache: Mutex::new(()),
        screen_peek: Default::default(),
        aivis: Arc::default(),
        tokenizer_ready: AtomicBool::new(false),
    }
}

#[test]
fn concurrent_switches_and_failed_preload_keep_character_data_consistent() {
    use nihonco_core::dto::{MemoryCardInput, RecentChatTurn};

    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let default_id = nihonco_core::dto::DEFAULT_CHARACTER_ID;
    for id in ["b", "c", "broken"] {
        state.upsert_character(CharacterProfile { id: id.into(), ..Default::default() }).unwrap();
    }
    for id in [default_id, "b", "c"] {
        state.switch_character(id).unwrap();
        let turn: RecentChatTurn = serde_json::from_value(serde_json::json!({
            "id": format!("turn-{id}"), "characterId": id, "turnSeq": 1,
            "source": "chat", "userText": id, "replyJa": "はい", "replyZh": "好", "createdAtMs": 0,
        })).unwrap();
        state.store.append_recent_chat_turn(&turn).unwrap();
        state.core.upsert_memory_episode(MemoryCardInput {
            id: None, summary: format!("记忆 {id}"), tags: vec![], pinned: false,
        }).unwrap();
    }
    state.switch_character(default_id).unwrap();
    let old_generation = state.core.chat_generation();
    let start = std::sync::Barrier::new(3);
    thread::scope(|scope| {
        for id in ["b", "c"] {
            let state = &state;
            let start = &start;
            scope.spawn(move || {
                start.wait();
                state.switch_character(id).unwrap();
            });
        }
        start.wait();
        for _ in 0..32 {
            let _guard = state.config_write.lock().unwrap();
            let id = state.core.get_config().unwrap().active_character_id;
            assert_eq!(state.core.list_recent_chat_turns(None).unwrap()[0].character_id, id);
            assert_eq!(state.core.list_memory_episodes_page(10, 0).unwrap().items[0].character_id, id);
        }
    });
    assert_eq!(state.core.chat_generation(), old_generation + 2);
    let active = state.core.get_config().unwrap().active_character_id;
    assert!(matches!(state.clear_chat_and_previews(default_id), Err(CoreError::InvalidInput(_))));
    assert_eq!(state.store.list_recent_chat_turns(default_id, 10).unwrap().len(), 1);
    assert_eq!(state.store.list_recent_chat_turns(&active, 10).unwrap().len(), 1);

    // An unremovable summary marker makes the target's SQLite summary load fail.
    let marker = dir.0.join("nihonco.db.summary-revoked.62726f6b656e");
    fs::create_dir(&marker).unwrap();
    let saved = fs::read(&state.config_path).unwrap();
    let generation = state.core.chat_generation();
    assert!(state.switch_character("broken").is_err());
    assert_eq!(state.core.get_config().unwrap().active_character_id, active);
    assert_eq!(state.core.chat_generation(), generation);
    assert_eq!(state.core.list_recent_chat_turns(None).unwrap()[0].character_id, active);
    assert_eq!(fs::read(&state.config_path).unwrap(), saved);
}

#[test]
fn character_voice_tracks_settings_and_restores_both_connection_slots() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let mut supplied = state.core.get_config().unwrap();
    supplied.tts.mode = TtsProviderMode::CloudAi;
    supplied.tts.cloud_voice_mode = Some(CloudVoiceMode::Clone);
    supplied.tts.cloud_base_url = Some("https://fixture.aliyuncs.com/compatible-mode/v1".into());
    supplied.tts.cloud_api_key = Some("fake-clone".into());
    supplied.tts.cloud_model = Some("qwen3-tts-vc-2026-01-22".into());
    supplied.tts.cloud_voice = Some("qwen-tts-vc-test-123".into());
    supplied.tts.cloud_inactive_voice = Some(nihonco_core::dto::CloudVoiceProfile {
        cloud_base_url: Some("https://preset.example/v1".into()),
        cloud_api_key: Some("fake-preset".into()),
        cloud_model: Some("tts-1".into()),
        cloud_voice: Some("nova".into()),
    });
    let saved = state.update_config(supplied, Some("voice")).unwrap();
    let mut a = saved.characters.iter().find(|item| item.id == saved.active_character_id).unwrap().clone();
    a.user_nickname_override = Some("先輩".into());
    state.upsert_character(a.clone()).unwrap();
    let mut b = a.clone();
    b.id = "preset".into();
    b.tts.cloud_voice_mode = Some(CloudVoiceMode::Preset);
    b.tts.cloud_model = Some("tts-1".into());
    b.tts.cloud_voice = Some("alloy".into());
    state.upsert_character(b).unwrap();

    for id in ["preset", a.id.as_str(), "preset", a.id.as_str()] {
        let switched = state.switch_character(id).unwrap();
        let disk = config::load(&state.config_path).unwrap();
        let (mode, endpoint, key, model, voice) = if id == "preset" {
            (CloudVoiceMode::Preset, "https://preset.example/v1", "fake-preset", "tts-1", "alloy")
        } else {
            (CloudVoiceMode::Clone, "https://fixture.aliyuncs.com/compatible-mode/v1", "fake-clone", "qwen3-tts-vc-2026-01-22", "qwen-tts-vc-test-123")
        };
        assert_eq!(switched.active_character_id, id);
        for tts in [switched.tts, disk.tts] {
            assert_eq!(tts.cloud_voice_mode, Some(mode));
            assert_eq!(tts.cloud_base_url.as_deref(), Some(endpoint));
            assert_eq!(tts.cloud_api_key.as_deref(), Some(key));
            assert_eq!(tts.cloud_model.as_deref(), Some(model));
            assert_eq!(tts.cloud_voice.as_deref(), Some(voice));
        }
    }
}

#[test]
fn clearing_independent_voice_credentials_replaces_both_engines_and_survives_reload() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let mut cfg = state.core.get_config().unwrap();
    cfg.llm.base_url = "https://chat.example/v1".into();
    cfg.llm.api_key = "fake-main".into();
    cfg.asr.provider_mode = AsrProviderMode::CloudAi;
    cfg.asr.cloud_reuse_llm = Some(false);
    cfg.asr.cloud_base_url = Some("https://asr.example/v1".into());
    cfg.asr.cloud_api_key = Some("fake-asr".into());
    cfg.tts.mode = TtsProviderMode::CloudAi;
    cfg.tts.cloud_base_url = Some("https://tts.example/v1".into());
    cfg.tts.cloud_api_key = Some("fake-tts".into());
    let mut cfg = state.update_config(cfg, None).unwrap();
    assert_eq!(state.health().unwrap().asr.kind, AsrBackendKind::Cloud);
    assert_ne!(state.health().unwrap().tts_engine_id, "cloud-tts-unavailable");
    let old_tts = state.core.tts_engine().unwrap();
    let asr_route = state.core.asr_route_version().unwrap();
    cfg.asr.cloud_api_key = None;
    cfg.tts.cloud_api_key = None;
    state.update_config(cfg, Some("voice")).unwrap();
    assert_ne!(state.core.asr_route_version().unwrap(), asr_route);
    let health = state.health().unwrap();
    assert_eq!(health.asr.kind, AsrBackendKind::Mock);
    assert!(health.asr.fallback_reason.unwrap().contains("API Key"));
    assert_eq!(health.tts_engine_id, "cloud-tts-unavailable");
    let request = serde_json::from_value(serde_json::json!({
        "text": "おかえり", "speakerId": 0,
    })).unwrap();
    assert!(old_tts.synthesize(&request).unwrap_err().to_string().contains("配置已更改"));

    let mut next = state.core.get_config().unwrap();
    next.asr.cloud_model = Some("second-asr-model".into());
    let saved = state.update_config(next, Some("voice")).unwrap();
    assert_eq!(saved.asr.cloud_model.as_deref(), Some("second-asr-model"));
    let mut other = saved.characters.iter()
        .find(|character| character.id == saved.active_character_id).unwrap().clone();
    other.id = "other-cloud-character".into();
    other.tts.cloud_voice = Some("nova".into());
    state.upsert_character(other).unwrap();
    assert_eq!(state.switch_character("other-cloud-character").unwrap().tts.cloud_voice.as_deref(), Some("nova"));
    assert_eq!(state.health().unwrap().tts_engine_id, "cloud-tts-unavailable");

    let mut persisted = config::load(&state.config_path).unwrap();
    assert!(persisted.asr.cloud_api_key.is_none());
    assert!(persisted.tts.cloud_api_key.is_none());
    let asr = open_asr(None, &state.runtime_root, &state.user_data, &persisted.asr, &persisted.llm).unwrap();
    assert!(asr.transcribe(&[], &Default::default()).unwrap_err().to_string().contains("API Key"));
    let tts = open_tts(&state.runtime_root, &state.user_data, &mut persisted.tts, &persisted.llm,
        state.tts_idle_secs.clone()).unwrap();
    assert_eq!(tts.engine_id(), "cloud-tts-unavailable");
    assert_eq!(state.health().unwrap().version, "2.1.0");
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
        mastery_stage: 0,
        read_ok: 0,
        write_ok: 0,
        listen_ok: 0,
        speak_ok: 0,
        active_skill: nihonco_core::dto::VocabSkill::Read,
        pos_hint: None,
        is_consolidation: false,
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
    assert_eq!(state.core.list_scenes().len(), 3);
    assert!(select_scene(&state.core, Some("daily".into()))
        .unwrap()
        .is_none());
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
    let vvms = state.asset_destination(AssetKind::VoicevoxVvm);
    fs::create_dir_all(&vvms).unwrap();
    let active_delete = vvms.join("15.vvm.delete.part");
    let finished = models.join(WHISPER_MODEL);
    let stale = archives.join("open_jtalk_dic_utf_8-1.11.tar.gz.part");
    for path in [
        &active_download,
        &active_import,
        &active_delete,
        &finished,
        &stale,
    ] {
        fs::write(path, b"asset").unwrap();
    }
    state.store.put_enrich_cache("猫", "{}", None).unwrap();
    let download = state
        .begin_download("whisper-ggml-small-q5_1".into())
        .unwrap();
    let import = state.begin_asset_import("lindera-ipadic".into()).unwrap();
    let deletion = state
        .begin_asset_operation("voicevox-15-sayo".into(), false)
        .unwrap();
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
    assert!(active_delete.is_file());
    drop((download, import, deletion));
    let summary = state.clear_app_cache().unwrap();
    assert_eq!(
        (
            summary.enrichEntries,
            summary.partialFiles,
            summary.freedBytes
        ),
        (0.0, 2.0, 10.0)
    );
    assert!(active_delete.is_file());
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

#[test]
fn backup_completes_while_memory_model_is_still_waiting() {
    fn reply(mut stream: TcpStream, text: &str) {
        let body = serde_json::json!({"choices": [{"message": {"content": text}}]});
        let body = body.to_string();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }

    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let (listener, url) = local_http();
    let (arrived, started) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let model = thread::spawn(move || {
        let (chat, _) = read_request(&listener);
        reply(chat, r#"{"reply_ja":"そうですね。","reply_zh":"是啊。"}"#);
        let (memory, _) = read_request(&listener);
        arrived.send(()).unwrap();
        wait.recv_timeout(Duration::from_secs(10)).unwrap();
        reply(memory, r#"{"patches":[]}"#);
    });
    let mut cfg = state.core.get_config().unwrap();
    cfg.llm.base_url = url;
    cfg.llm.api_key = "local-test-key".into();
    state.core.update_config(cfg).unwrap();
    state
        .core
        .run_chat_turn(&nihonco_core::dto::ChatTurnRequest {
            mode: nihonco_core::dto::AppMode::Chat,
            user_text: "周末去了京都。".into(),
            audio_duration_ms: None,
        })
        .unwrap();
    use nihonco_core::{MemoryExtractionKind, MemoryExtractionStart};
    let MemoryExtractionStart::Ready(snapshot) = state
        .core
        .snapshot_memory_extraction(MemoryExtractionKind::Manual)
        .unwrap()
    else {
        panic!("expected a memory batch");
    };
    let network = thread::spawn(move || snapshot.generate().unwrap());
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let backup = state.export_data_backup(&dir.0.join("backup")).unwrap();
    assert!(backup.join("nihonco.db").is_file());
    assert!(!network.is_finished());
    release.send(()).unwrap();
    let update = network.join().unwrap();
    assert!(state
        .with_database_write(|| state.core.apply_memory_extraction(update))
        .unwrap());
    model.join().unwrap();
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
    assert!(!initial.iter().any(|item| item.id == "cuda-plugin"));
    for kind in [AssetKind::VoicevoxVvm, AssetKind::LinderaDict] {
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
    assert!(assets::import_local_asset(
        &source,
        asset(AssetKind::LinderaDict),
        state.asset_destination(AssetKind::LinderaDict),
    )
    .is_err());
    assert!(state
        .install_ipadic(&source, &AtomicBool::new(false))
        .is_err());
    let models = state.asset_destination(AssetKind::WhisperModel);
    fs::create_dir_all(&models).unwrap();
    fs::write(models.join(WHISPER_MODEL), b"invalid model").unwrap();

    let scanned = state.scan_asset_manifest().unwrap();
    let item = |kind| scanned.iter().find(|item| item.kind == kind).unwrap();
    let dictionary = item(AssetKind::LinderaDict);
    assert_eq!(dictionary.status, AssetStatus::NotInstalled);
    assert!(dictionary.local_path.is_none());
    assert_eq!(dictionary.size_bytes, 10_519_912);
    let whisper = item(AssetKind::WhisperModel);
    assert_eq!(whisper.status, AssetStatus::Error);
    assert_eq!(
        whisper.local_path.as_deref(),
        models.join(WHISPER_MODEL).to_str()
    );
}

#[test]
fn whisper_model_change_reloads_and_saves_missing_selection() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let mut current = state.core.get_config().unwrap();
    current.asr.provider_mode = AsrProviderMode::LocalWhisper;
    state.core.update_config(current.clone()).unwrap();
    assert!(state
        .prepare_asr_update(&current, &current.asr, &current.llm, None)
        .unwrap()
        .is_none());

    let mut next = current.clone();
    next.asr.model_id = assets::WHISPER_LARGE_TURBO_MODEL_ID.into();
    let saved = state.update_config(next, Some("voice")).unwrap();
    let filename = assets::whisper_model_filename(&saved.asr.model_id).unwrap();
    let backend = state.health().unwrap().asr;
    assert_eq!(backend.kind, AsrBackendKind::Mock);
    assert!(backend.fallback_reason.unwrap().contains(&filename));
    assert_eq!(
        config::load(&state.config_path).unwrap().asr.model_id,
        assets::WHISPER_LARGE_TURBO_MODEL_ID
    );

    // A successful import of the other tier must leave the missing selection in place.
    let models = state.asset_destination(AssetKind::WhisperModel);
    fs::create_dir_all(&models).unwrap();
    fs::write(models.join(WHISPER_MODEL), b"other tier").unwrap();
    assert!(!state.reload_asset_engine(AssetKind::WhisperModel).unwrap());
    assert_eq!(state.core.get_config().unwrap().asr.model_id, saved.asr.model_id);

    // Once the selected file exists, a runtime error must surface.
    fs::write(models.join(filename), b"selected tier").unwrap();
    assert!(matches!(
        state.prepare_asr_update(&current, &saved.asr, &saved.llm, None),
        Err(CoreError::Asr(_))
    ));
    assert!(matches!(
        state.reload_asset_engine(AssetKind::WhisperModel),
        Err(CoreError::Asr(_))
    ));
}

#[test]
fn deleting_selected_whisper_tier_persists_the_other_installed_tier() {
    let small = assets::WHISPER_SMALL_MODEL_ID;
    let large = assets::WHISPER_LARGE_TURBO_MODEL_ID;
    let definitions = assets::builtin_asset_definitions();
    for (selected, other) in [(small, large), (large, small)] {
        let dir = TestDir::new();
        let state = app_state(&dir.0);
        let models = state.asset_destination(AssetKind::WhisperModel);
        fs::create_dir_all(&models).unwrap();
        let selected_file = models.join(assets::whisper_model_filename(selected).unwrap());
        let other_file = models.join(assets::whisper_model_filename(other).unwrap());
        fs::write(&selected_file, b"selected tier").unwrap();
        fs::write(&other_file, b"other tier").unwrap();
        let mut cfg = state.core.get_config().unwrap();
        cfg.asr.provider_mode = AsrProviderMode::LocalWhisper;
        cfg.asr.model_id = format!("whisper-{selected}");
        state.core.update_config(cfg.clone()).unwrap();
        config::save(&state.config_path, &cfg).unwrap();

        let definition = definitions
            .iter()
            .find(|entry| entry.manifest.id == cfg.asr.model_id)
            .unwrap();
        let saved = state.delete_asset(definition).unwrap();
        assert!(!selected_file.exists());
        assert!(other_file.is_file());
        assert_eq!(saved.asr.model_id, other);
        assert_eq!(state.core.get_config().unwrap().asr.model_id, other);
        assert_eq!(config::load(&state.config_path).unwrap().asr.model_id, other);

        // No native DLLs are installed for this fixture. Reopening the other model
        // reaches runtime initialization and publishes its error in the live status.
        let reason = state.health().unwrap().asr.fallback_reason.unwrap();
        assert!(reason.contains("missing vulkan backend DLL"), "{reason}");
    }
}

#[test]
fn asset_removal_refuses_active_operations_and_preserves_other_legacy_precision() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let models = state.asset_destination(AssetKind::ReazonSpeechModel);
    let legacy = models.join(assets::REAZON_MODEL_DIR);
    fs::create_dir_all(&legacy).unwrap();
    let int8 = ReazonModelVariant::Int8;
    let fp32 = ReazonModelVariant::Fp32;
    let set_up = |variant, directory: &Path| {
        fs::create_dir_all(directory).unwrap();
        for name in assets::reazon_model_filenames(variant) {
            fs::write(directory.join(name), b"model").unwrap();
        }
    };
    set_up(int8, &legacy);
    set_up(fp32, &legacy);
    set_up(int8, &models.join(int8.asset_id()));
    let definition = |variant: ReazonModelVariant| {
        assets::asr_asset_definitions()
            .into_iter()
            .find(|entry| entry.manifest.id == variant.asset_id())
            .unwrap()
    };
    let download = state.begin_download(int8.asset_id().into()).unwrap();
    assert!(state
        .delete_asset(&definition(int8))
        .unwrap_err()
        .to_string()
        .contains("请先取消"));
    assert!(assets::reazon_model_files(&legacy, int8).is_ok());
    drop(download);
    state.delete_asset(&definition(int8)).unwrap();
    assert!(!models.join(int8.asset_id()).exists());
    assert!(assets::reazon_model_files(&legacy, int8).is_err());
    assert!(assets::reazon_model_files(&legacy, fp32).is_ok());
    state.delete_asset(&definition(fp32)).unwrap();
    assert!(!legacy.join("tokens.txt").exists());
}

#[cfg(windows)]
#[test]
fn resource_removal_rejects_links_to_external_directories() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let outside = dir.0.join("external");
    let models = state.asset_destination(AssetKind::ReazonSpeechModel);
    let target = models.join(ReazonModelVariant::Int8.asset_id());
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&models).unwrap();
    let marker = outside.join("keep.txt");
    fs::write(&marker, b"keep").unwrap();
    // Directory symlinks require Developer Mode on some Windows test hosts.
    if std::os::windows::fs::symlink_dir(&outside, &target).is_ok() {
        assert!(checked_managed_removal(&state.user_data, &target).is_err());
    }
    assert!(checked_managed_removal(
        &state.user_data,
        &models.join("..").join("..").join("external")
    )
    .is_err());
    assert_eq!(fs::read(marker).unwrap(), b"keep");
}

#[test]
#[ignore = "requires the official Open JTalk archive"]
fn official_open_jtalk_archive_installs_as_a_managed_asset() {
    let archive = PathBuf::from(std::env::var_os("NIHONCO_OPEN_JTALK_SMOKE_ARCHIVE").unwrap());
    let temp = TestDir::new();
    let state = app_state(&temp.0);
    let definition = assets::builtin_asset_definitions()
        .into_iter()
        .find(|entry| entry.manifest.kind == AssetKind::OpenJtalkDict)
        .unwrap();
    let directory = state.asset_destination(AssetKind::OpenJtalkDict);
    let archive = assets::import_local_asset(&archive, &definition, &directory).unwrap();
    state
        .install_open_jtalk(&archive, &AtomicBool::new(false))
        .unwrap();
    assert!(open_jtalk_installed(&directory.join(OPEN_JTALK_DIR)));
    state.delete_asset(&definition).unwrap();
    assert!(!directory.join(OPEN_JTALK_DIR).exists());
}

#[test]
fn aivis_uninstall_only_removes_managed_versions_and_opted_in_caches() {
    let temp = TestDir::new();
    let state = app_state(&temp.0);
    let roaming = temp.0.join("roaming");
    let cache = roaming.join("AivisSpeech-Engine");
    let bert = cache.join("BertModelCaches");
    let voices = cache.join("Models");
    let outside = temp.0.join("external");
    let root = state.user_data.join("aivis-engine");
    let managed = root.join("1.3.1");
    let other = root.join("1.3.0");
    for path in [&bert, &voices, &outside, &managed, &other] {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join("keep.txt"), b"test").unwrap();
    }
    let link = |path: &Path| {
        let mut cfg = state.core.get_config().unwrap();
        cfg.tts.aivis.engine_dir = Some(path.to_string_lossy().into_owned());
        cfg.tts.aivis.auto_start = true;
        state.core.update_config(cfg).unwrap();
    };
    link(&outside);
    let saved = state.delete_aivis_engine(&roaming, false).unwrap();
    assert!(saved.tts.aivis.engine_dir.is_none() && !saved.tts.aivis.auto_start);
    assert!(outside.join("keep.txt").is_file());
    assert!(bert.is_dir() && voices.is_dir() && managed.is_dir());
    link(&managed);
    let saved = state.delete_aivis_engine(&roaming, true).unwrap();
    assert!(saved.tts.aivis.engine_dir.is_none());
    assert!(!managed.exists() && !bert.exists() && !voices.exists());
    assert!(outside.is_dir() && other.is_dir());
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
fn reazon_pause_comma_defaults_off_and_round_trips_through_voice_save() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let previous = state.core.get_config().unwrap();
    let mut json = serde_json::to_value(previous).unwrap();
    json["asr"].as_object_mut().unwrap().remove("reazonPauseComma");
    let mut legacy: nihonco_core::dto::AppConfig = serde_json::from_value(json).unwrap();
    assert!(!legacy.asr.reazon_pause_comma);
    let route = state.core.asr_route_version().unwrap();

    legacy.asr.reazon_pause_comma = true;
    let mut saved = state.update_config(legacy, Some("voice")).unwrap();
    assert!(saved.asr.reazon_pause_comma);
    assert!(config::load(&state.config_path).unwrap().asr.reazon_pause_comma);
    assert_eq!(state.core.asr_route_version().unwrap(), route);

    saved.asr.reazon_pause_comma = false;
    state.update_config(saved, Some("voice")).unwrap();
    assert!(!config::load(&state.config_path).unwrap().asr.reazon_pause_comma);
}

#[test]
fn onboarding_saves_heavy_voice_and_selection_together_before_aivis_is_installed() {
    use nihonco_core::dto::OnboardingStatus;

    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let mut next = state.core.get_config().unwrap();
    next.tts.mode = TtsProviderMode::ExternalHttp;
    next.tts.external_url = Some(format!("http://127.0.0.1:{}", next.tts.aivis.port));
    next.onboarding.selected_profile = Some(OnboardingProfile::Heavy);
    next.asr.provider_mode = AsrProviderMode::CloudAi;
    assert!(state.update_config(next.clone(), Some("onboardingVoice")).is_err());
    assert_eq!(state.core.get_config().unwrap().onboarding.selected_profile, None);
    assert!(!state.config_path.exists());

    next.asr.provider_mode = AsrProviderMode::ReazonSpeechLocal;
    next.asr.reazon_variant = ReazonModelVariant::Fp32;
    let mut saved = state.update_config(next, Some("onboardingVoice")).unwrap();
    let from_disk = config::load(&state.config_path).unwrap();
    assert_eq!(from_disk.onboarding.selected_profile, Some(OnboardingProfile::Heavy));
    assert_eq!(from_disk.onboarding.status, OnboardingStatus::Pending);
    assert_eq!(from_disk.tts.mode, TtsProviderMode::ExternalHttp);
    assert_eq!(from_disk.asr.reazon_variant, ReazonModelVariant::Fp32);

    saved.onboarding.status = OnboardingStatus::Completed;
    saved.tts.mode = TtsProviderMode::VoicevoxBuiltin;
    let completed = state.update_config(saved, Some("onboarding")).unwrap();
    assert_eq!(completed.tts.mode, TtsProviderMode::ExternalHttp);
    assert_eq!(config::load(&state.config_path).unwrap().onboarding, completed.onboarding);
}

#[test]
fn onboarding_saves_cloud_before_api_key_and_activates_on_llm_save() {
    use nihonco_core::dto::OnboardingStatus;

    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let mut next = state.core.get_config().unwrap();
    next.tts.mode = TtsProviderMode::CloudAi;
    next.asr.provider_mode = AsrProviderMode::CloudAi;
    next.asr.language = "auto".into();
    next.onboarding.selected_profile = Some(OnboardingProfile::Cloud);

    let mut saved = state
        .update_config(next, Some("onboardingVoice"))
        .expect("cloud onboarding should save before API key is configured");
    assert_eq!(saved.onboarding.status, OnboardingStatus::Pending);
    assert_eq!(saved.onboarding.selected_profile, Some(OnboardingProfile::Cloud));
    let before = state.health().unwrap();
    assert_eq!(before.tts_engine_id, "cloud-tts-unavailable");
    assert_eq!(before.asr.kind, AsrBackendKind::Mock);

    saved.llm.api_key = "test-cloud-key".into();
    state.update_config(saved, Some("llm")).unwrap();
    let after = state.health().unwrap();
    assert_ne!(after.tts_engine_id, "cloud-tts-unavailable");
    assert_eq!(after.asr.kind, AsrBackendKind::Cloud);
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

#[test]
fn vvm_directory_uses_any_real_model_file_in_the_user_catalog() {
    let dir = TestDir::new();
    let bundled = dir.0.join("bundled");
    let user = dir.0.join("user");
    let selected = || select_vvm_dir(bundled.clone(), user.clone()).unwrap();
    assert_eq!(selected(), bundled);
    fs::create_dir_all(user.join("directory.vvm")).unwrap();
    fs::write(user.join("15.vvm.part"), []).unwrap();
    assert_eq!(selected(), bundled);
    fs::write(user.join("another.VVM"), []).unwrap();
    fs::write(user.join("extra.vvm"), []).unwrap();
    assert_eq!(selected(), user);
}

#[test]
fn cloud_tts_hot_switch_uses_inherited_settings_and_rolls_back() {
    use nihonco_core::dto::{
        ScreenCaptureScope, ScreenPeekStyle, TtsResolveRequest, VoiceRouteRule,
    };

    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let mut cfg = state.core.get_config().unwrap();
    cfg.tts.mode = TtsProviderMode::CloudAi;
    assert!(state.update_config(cfg.clone(), Some("voice")).is_err());
    assert_eq!(state.health().unwrap().tts_engine_id, "mock-tts");

    cfg.llm.api_key = "local-test-key".into();
    state.update_config(cfg.clone(), Some("llm")).unwrap();
    cfg.tts.cloud_voice = Some("local-test-voice".into());
    cfg.tts.cloud_model = Some("local-test-model".into());
    cfg.tts.pitch_scale = 0.06;
    cfg.tts.intonation_scale = 1.35;
    cfg.tts.volume_scale = 0.7;
    cfg.tts.auto_emotion_style = false;
    cfg.tts.voice_rules.push(VoiceRouteRule {
        mode: Some("chat".into()),
        ..Default::default()
    });
    let cloud = state.update_config(cfg, Some("voice")).unwrap();
    assert_eq!(state.health().unwrap().tts_engine_id, "cloud-ai-tts");
    assert_eq!(
        state.core.list_tts_speakers().unwrap()[0].styles[0].name,
        "local-test-voice"
    );

    let (listener, address) = local_http();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
            headers.push_str(&line);
        }
        assert!(headers.starts_with("POST /v1/audio/speech HTTP/"));
        let lower = headers.to_ascii_lowercase();
        assert!(lower.contains("authorization: bearer local-test-key"));
        let length = lower
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let body = String::from_utf8(body).unwrap();
        assert!(body.contains(r#""voice":"local-test-voice""#), "{body}");
        assert!(body.contains(r#""model":"local-test-model""#), "{body}");
        assert!(body.contains(r#""instructions":""#), "{body}");
        let wav = nihonco_audio::wav::encode_wav_pcm16(&[0.25; 4800], 24_000);
        let mut stream = reader.into_inner();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", wav.len()).unwrap();
        stream.write_all(&wav).unwrap();
    });

    let mut next = cloud;
    next.llm.base_url = format!("{address}/v1");
    let active = state.update_config(next, Some("llm")).unwrap();
    let request = state
        .core
        .resolve_tts_request(&TtsResolveRequest {
            text: "こんにちは".into(),
            mode: Some("chat".into()),
            scene_id: None,
            expression: Some("happy".into()),
            instruction_override: None,
            expected_ruby: None,
            use_cache: false,
        })
        .unwrap();
    let response = state.core.synthesize_tts(&request).unwrap();
    assert_eq!(response.engine_id, "cloud-ai-tts");
    assert!(response.wav_base64.starts_with("UklGR"));
    server.join().unwrap();

    let mut invalid = active.clone();
    invalid.llm.api_key.clear();
    assert!(state.update_config(invalid, Some("llm")).is_err());
    let mut invalid = active.clone();
    invalid.tts.cloud_base_url = Some("invalid-url".into());
    assert!(state.update_config(invalid, Some("voice")).is_err());
    assert_eq!(state.health().unwrap().tts_engine_id, "cloud-ai-tts");
    assert_eq!(
        state.core.get_config().unwrap().llm.api_key,
        "local-test-key"
    );

    let mut next = active;
    next.screen_peek.auto_enabled = true;
    next.screen_peek.auto_interval_mins = 10;
    next.screen_peek.capture_scope = ScreenCaptureScope::PrimaryScreen;
    next.screen_peek.style = ScreenPeekStyle::StudyTutor;
    next.screen_peek.send_window_title = false;
    next.screen_peek.vision_reuse_llm = Some(false);
    next.screen_peek.vision_api_key = Some("vision-local-test".into());
    next.screen_peek.vision_base_url = Some(format!("{address}/v1"));
    next.screen_peek.vision_model = Some("vision-model".into());
    next.screen_peek
        .blocked_window_keywords
        .push("secret test".into());
    state
        .update_config(next.clone(), Some("screenPeek"))
        .unwrap();
    let saved = config::load(&state.config_path).unwrap();
    assert_eq!(saved.llm.api_key, "local-test-key");
    assert_eq!(saved.tts.mode, TtsProviderMode::CloudAi);
    assert_eq!(saved.tts.cloud_voice.as_deref(), Some("local-test-voice"));
    assert!(saved.tts.cloud_base_url.is_none());
    assert_eq!(saved.tts.pitch_scale, 0.06);
    assert_eq!(saved.tts.intonation_scale, 1.35);
    assert_eq!(saved.tts.volume_scale, 0.7);
    assert!(!saved.tts.auto_emotion_style);
    assert_eq!(saved.tts.voice_rules.len(), 1);
    assert!(saved.screen_peek.auto_enabled && !saved.screen_peek.send_window_title);
    assert_eq!(saved.screen_peek.auto_interval_mins, 10);
    assert_eq!(
        saved.screen_peek.capture_scope,
        ScreenCaptureScope::PrimaryScreen
    );
    assert_eq!(saved.screen_peek.style, ScreenPeekStyle::StudyTutor);
    assert_eq!(
        saved.screen_peek.vision_base_url,
        next.screen_peek.vision_base_url
    );
    assert_eq!(
        saved.screen_peek.vision_api_key,
        next.screen_peek.vision_api_key
    );
    assert_eq!(
        saved.screen_peek.vision_model,
        next.screen_peek.vision_model
    );
    assert_eq!(
        saved.screen_peek.blocked_window_keywords,
        next.screen_peek.blocked_window_keywords
    );
    next.screen_peek.auto_interval_mins = 4;
    assert!(state.update_config(next, Some("screenPeek")).is_err());
}

#[cfg(windows)]
#[test]
#[ignore = "requires a second official VVM and the native VOICEVOX runtime"]
fn voicevox_hot_reload_synthesizes_two_installed_models_with_prosody() {
    use nihonco_core::dto::TtsResolveRequest;

    let dir = TestDir::new();
    let mut state = app_state(&dir.0);
    state.runtime_root = std::env::var_os("NIHONCO_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime"));
    let extra = PathBuf::from(std::env::var_os("NIHONCO_TEST_EXTRA_VVM").unwrap());
    let user_models = user_vvm_dir(&state.user_data);
    fs::create_dir_all(&user_models).unwrap();
    fs::copy(extra, user_models.join("extra.vvm")).unwrap();
    state.reload_asset_engine(AssetKind::VoicevoxVvm).unwrap();
    let first = state.core.get_config().unwrap().tts.speaker_id;
    assert_ne!(first, 46);
    assert_eq!(
        first,
        config::load(&state.config_path).unwrap().tts.speaker_id
    );
    let initial_catalog = state.core.list_tts_speakers().unwrap();

    let bundled = VoicevoxConfig::from_runtime_root(state.runtime_root.join("voicevox")).vvm_dir;
    fs::copy(bundled.join("15.vvm"), user_models.join("15.vvm")).unwrap();
    state.reload_asset_engine(AssetKind::VoicevoxVvm).unwrap();
    let expanded = state.core.list_tts_speakers().unwrap();
    assert!(expanded.len() > initial_catalog.len());
    assert_eq!(state.core.get_config().unwrap().tts.speaker_id, first);
    let synthesize = |speaker_id, pitch, intonation| {
        let mut cfg = state.core.get_config().unwrap();
        cfg.tts.speaker_id = speaker_id;
        cfg.tts.pitch_scale = pitch;
        cfg.tts.intonation_scale = intonation;
        state.update_config(cfg, Some("voice")).unwrap();
        let req = state
            .core
            .resolve_tts_request(&TtsResolveRequest {
                text: "日本語の練習を続けましょう。".into(),
                mode: None,
                scene_id: None,
                expression: None,
                instruction_override: None,
                expected_ruby: None,
                use_cache: false,
            })
            .unwrap();
        let result = state.core.synthesize_tts(&req).unwrap();
        assert_eq!(result.engine_id, "voicevox-core-0.16");
        assert!(result.duration_ms > 300);
        result.wav_base64
    };
    let extra_wav = synthesize(first, 0.0, 1.0);
    let sayo_wav = synthesize(46, 0.0, 1.0);
    let adjusted = synthesize(46, 0.1, 1.4);
    assert!(extra_wav != sayo_wav);
    assert!(sayo_wav != adjusted);
}

#[test]
fn pet_ui_and_companion_mode_scopes_isolate_and_persist() {
    use nihonco_core::dto::{BubbleFontSizeMode, CompanionMode};

    let dir = TestDir::new();
    let state = app_state(&dir.0);

    let mut base = state.core.get_config().unwrap();
    base.llm.model = "sentinel-model".into();
    state.update_config(base, Some("llm")).unwrap();

    // Update companionMode scope only: must not clobber llm or petUi.
    let mut mode_patch = AppConfig {
        companion_mode: CompanionMode::ChatOnly,
        ..Default::default()
    };
    mode_patch.llm.model = "should-be-ignored".into();
    mode_patch.pet_ui.menu.collapsed = true;
    let saved_mode = state
        .update_config(mode_patch, Some("companionMode"))
        .unwrap();
    assert_eq!(saved_mode.companion_mode, CompanionMode::ChatOnly);
    assert_eq!(saved_mode.llm.model, "sentinel-model");
    assert!(!saved_mode.pet_ui.menu.collapsed);

    // Update petUi scope only: must persist menu & bubble settings without clobbering companionMode.
    let mut ui_patch = AppConfig {
        companion_mode: CompanionMode::StudyOnly,
        ..Default::default()
    };
    ui_patch.pet_ui.menu.collapsed = true;
    ui_patch.pet_ui.menu.show_vocab_button = false;
    ui_patch.pet_ui.bubble.offset_y = -48.0;
    ui_patch.pet_ui.bubble.scale = 1.25;
    ui_patch.pet_ui.bubble.opacity = 0.72;
    ui_patch.pet_ui.bubble.font_size_mode = BubbleFontSizeMode::Manual;
    ui_patch.pet_ui.bubble.font_size_px = 18;
    ui_patch.pet_ui.bubble.allow_text_select = false;
    let saved_ui = state.update_config(ui_patch, Some("petUi")).unwrap();
    assert_eq!(saved_ui.companion_mode, CompanionMode::ChatOnly);
    assert!(saved_ui.pet_ui.menu.collapsed);
    assert!(!saved_ui.pet_ui.menu.show_vocab_button);
    assert_eq!(saved_ui.pet_ui.bubble.offset_y, -48.0);
    assert_eq!(saved_ui.pet_ui.bubble.scale, 1.25);
    assert_eq!(saved_ui.pet_ui.bubble.opacity, 0.72);
    assert_eq!(
        saved_ui.pet_ui.bubble.font_size_mode,
        BubbleFontSizeMode::Manual
    );
    assert_eq!(saved_ui.pet_ui.bubble.font_size_px, 18);
    assert!(!saved_ui.pet_ui.bubble.allow_text_select);

    // Verify persisted config.json matches live state.
    let on_disk = config::load(&state.config_path).unwrap();
    assert_eq!(on_disk.companion_mode, CompanionMode::ChatOnly);
    assert_eq!(on_disk.llm.model, "sentinel-model");
    assert!(on_disk.pet_ui.menu.collapsed);
    assert_eq!(on_disk.pet_ui.bubble.font_size_px, 18);
    assert!(!on_disk.pet_ui.bubble.allow_text_select);
}

#[test]
fn pet_ui_patches_merge_concurrent_writes_and_keep_manual_font_size() {
    use serde_json::json;

    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let patch = |value: serde_json::Value, auto_font_size_px| {
        state.patch_pet_ui(value.as_object().unwrap().clone(), auto_font_size_px).unwrap()
    };
    let auto = patch(json!({"bubble": {"width": 410, "height": 240}}), Some(18));
    assert_eq!(auto.pet_ui.bubble.font_size_px, 18);

    let barrier = std::sync::Barrier::new(3);
    thread::scope(|threads| {
        threads.spawn(|| {
            barrier.wait();
            patch(json!({"bubble": {"width": 480, "height": 260, "scale": 1.25, "offsetY": -36}}), Some(20));
        });
        threads.spawn(|| {
            barrier.wait();
            patch(json!({"vocabNoSpeakingMode": true}), None);
        });
        threads.spawn(|| {
            barrier.wait();
            patch(json!({
                "menu": {"showContinuousButton": false, "showHardMuteButton": true},
                "bubble": {"fontSizeMode": "manual", "fontSizePx": 17, "opacity": 0.8},
                "studyCardWidth": 350
            }), None);
        });
    });
    let live = state.core.get_config().unwrap();
    let saved = config::load(&state.config_path).unwrap();
    assert_eq!(serde_json::to_value(live).unwrap(), serde_json::to_value(&saved).unwrap());
    let ui = saved.pet_ui;
    assert!(ui.vocab_no_speaking_mode);
    assert!(!ui.menu.show_continuous_button);
    assert!(ui.menu.show_hard_mute_button);
    assert_eq!(ui.study_card_width, Some(350));
    assert_eq!((ui.bubble.width, ui.bubble.height), (480, 260));
    assert_eq!(ui.bubble.scale, 1.25);
    assert_eq!(ui.bubble.offset_y, -36.0);
    assert_eq!(ui.bubble.opacity, 0.8);
    assert_eq!(ui.bubble.font_size_px, 17);
    assert!(patch(json!({"studyCardWidth": null}), None).pet_ui.study_card_width.is_none());
}

#[test]
fn aivis_voice_selection_keeps_the_resource_centers_new_directory() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let (listener, endpoint) = local_http();
    let server = thread::spawn(move || {
        let (mut stream, request) = read_request(&listener);
        assert!(request.starts_with("GET /speakers HTTP/"));
        let body = r#"[{"name":"Test","speaker_uuid":"speaker","styles":[{"id":19,"name":"Normal"}]}]"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ).unwrap();
    });
    let mut startup = state.core.get_config().unwrap();
    startup.tts.mode = TtsProviderMode::ExternalHttp;
    startup.tts.external_url = Some(endpoint.clone());
    startup.tts.speaker_id = 19;
    startup.tts.aivis.engine_dir = Some("C:/old-aivis".into());
    let mut download = state.core.get_config().unwrap();
    download.tts.aivis.engine_dir = Some("C:/new-aivis".into());
    let latest = state.update_config(download, Some("aivisDirectory")).unwrap();
    let saved = state.update_config(startup, Some("aivisVoice")).unwrap();
    server.join().unwrap();
    assert_eq!(saved.tts.aivis, latest.tts.aivis);
    assert_eq!(saved.tts.mode, TtsProviderMode::ExternalHttp);
    assert_eq!(saved.tts.external_url.as_deref(), Some(endpoint.as_str()));
    assert_eq!(saved.tts.speaker_id, 19);
}

#[test]
fn cloud_sentence_splitting_persists_through_all_voice_scopes() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    for scope in ["tts", "voice", "onboardingVoice"] {
        let mut cfg = state.core.get_config().unwrap();
        cfg.tts.cloud_split_sentences = true;
        let saved = state.update_config(cfg, Some(scope)).unwrap();
        assert!(saved.tts.cloud_split_sentences, "{scope}");
        assert!(config::load(&state.config_path).unwrap().tts.cloud_split_sentences);
        assert!(!state.update_config(AppConfig::default(), Some("tts")).unwrap().tts.cloud_split_sentences);
    }
}

#[test]
fn cloud_pace_and_clone_language_persist_through_voice_scopes() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    for (index, scope) in ["tts", "voice", "onboardingVoice"].into_iter().enumerate() {
        let mut cfg = state.core.get_config().unwrap();
        cfg.tts.cloud_steady_pace_enabled = index != 1;
        cfg.tts.cloud_steady_pace_target_mora_per_sec = 6.0 + index as f32;
        cfg.tts.cloud_max_speed_scale = (index != 2).then_some(0.9);
        cfg.tts.cloud_clone_reference_japanese = index == 1;
        let saved = state.update_config(cfg, Some(scope)).unwrap();
        let persisted = config::load(&state.config_path).unwrap();
        for tts in [saved.tts, persisted.tts] {
            assert_eq!(tts.cloud_steady_pace_enabled, index != 1, "{scope}");
            assert_eq!(tts.cloud_steady_pace_target_mora_per_sec, 6.0 + index as f32, "{scope}");
            assert_eq!(tts.cloud_max_speed_scale, (index != 2).then_some(0.9), "{scope}");
            assert_eq!(tts.cloud_clone_reference_japanese, index == 1, "{scope}");
        }
    }
}

#[test]
fn wake_reply_synthesizes_once_and_reuses_cache_for_cloud_tts() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let mut cfg = state.core.get_config().unwrap();
    cfg.tts.mode = TtsProviderMode::CloudAi;
    state.core.update_config(cfg).unwrap();
    let text = "どうしたの？";
    let first = state.synthesize_wake_reply(text.into()).unwrap();
    assert!(!first.wav_base64.is_empty());
    let hit = state.synthesize_wake_reply(text.into()).unwrap();
    assert_eq!(first.wav_base64, hit.wav_base64);
    assert_eq!(hit.elapsed_ms, 0);
}

#[test]
fn memory_scope_updates_and_persists_only_the_auto_extract_flag() {
    let dir = TestDir::new();
    let state = app_state(&dir.0);
    let mut original = state.core.get_config().unwrap();
    original.llm.model = "existing-model".into();
    original.tts.startup_greeting = !original.tts.startup_greeting;
    original.pet_ui.menu.collapsed = !original.pet_ui.menu.collapsed;
    original.companion_mode = nihonco_core::dto::CompanionMode::ChatOnly;
    let mut expected = state.update_config(original, None).unwrap();
    assert!(!expected.auto_extract_memory);
    expected.auto_extract_memory = true;
    let patch = AppConfig {
        auto_extract_memory: true,
        ..Default::default()
    };
    let saved = state.update_config(patch, Some("memory")).unwrap();
    let expected = serde_json::to_value(expected).unwrap();
    assert_eq!(serde_json::to_value(saved).unwrap(), expected);
    let on_disk = config::load(&state.config_path).unwrap();
    assert_eq!(serde_json::to_value(on_disk).unwrap(), expected);
}

mod backup_interleavings;
mod outbound;

#[test]
fn cache_cleanup_preserves_installed_attachments_and_both_failed_recoveries() {
    use sha2::{Digest, Sha256};
    let tmp = tempfile::tempdir().unwrap();
    let root = std::env::var_os("NIHONCO_RECOVERY_EVIDENCE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| tmp.path().to_owned());
    fs::create_dir_all(&root).unwrap();
    let state = app_state(&root);
    let script = root.join("live2dcubismcore.min.js");
    fs::write(&script, "old inert fixture").unwrap();
    state.live2d.import_core(&script, |_| Ok(())).unwrap();
    fs::write(&script, "new inert fixture").unwrap();
    let err = state
        .live2d
        .import_core(&script, |target| {
            fs::remove_file(target)?;
            fs::create_dir(target)?;
            Err::<(), _>(CoreError::Config("fixture-save-core".into()))
        })
        .unwrap_err()
        .to_string();
    let recovery = |error: &str, label: &str| {
        assert!(error.contains(label) && error.contains("失败："), "{error}");
        PathBuf::from(error.split_once("旧副本保留于 ").unwrap().1)
    };
    let core = recovery(&err, "fixture-save-core");
    let source = root.join("model");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("pet.model3.json"), "{}").unwrap();
    fs::write(source.join("texture.part"), "formal attachment").unwrap();
    let (deleted, _) = state
        .live2d
        .import_models(&source, |m| Ok((m[0].id.clone(), m[0].path.clone())))
        .unwrap();
    let installed = state
        .live2d
        .import_model(&source, |m| Ok(m.path.clone()))
        .unwrap();
    let err = state
        .live2d
        .delete(&deleted, |_| {
            let blocked = state.user_data.join("live2d/models").join(&deleted);
            fs::create_dir(&blocked)?;
            fs::write(blocked.join("occupied"), "blocked destination")?;
            Err::<(), _>(CoreError::Config("fixture-save-model".into()))
        })
        .unwrap_err()
        .to_string();
    let model = recovery(&err, "fixture-save-model");
    let cache = state.user_data.join("tts-cache");
    fs::create_dir_all(cache.join("samples")).unwrap();
    let user = cache.join("notes.part");
    fs::write(&user, "user file").unwrap();
    let dir = state.asset_destination(AssetKind::WhisperModel);
    fs::create_dir_all(&dir).unwrap();
    let active = dir.join(format!("{WHISPER_MODEL}.part"));
    fs::write(&active, "active").unwrap();
    let _download = state
        .begin_download("whisper-ggml-small-q5_1".into())
        .unwrap();
    let stale = dir.join("silero_vad.onnx.part");
    let tts = cache.join(format!("{}.tts", "a".repeat(64)));
    let sample = cache.join("samples/sayo.wav");
    for path in [&stale, &tts, &sample] {
        fs::write(path, "stale").unwrap();
    }
    let paths = [
        (core, b"old inert fixture".as_slice()),
        (model.join("entry"), b"pet.model3.json"),
        (model.join("files/pet.model3.json"), b"{}"),
        (model.join("files/texture.part"), b"formal attachment"),
        (
            installed.with_file_name("texture.part"),
            b"formal attachment",
        ),
        (user, b"user file"),
        (active, b"active"),
    ];
    let snapshot = || {
        paths
            .iter()
            .map(|(p, expected)| {
                let bytes = fs::read(p).unwrap();
                assert_eq!(&bytes, expected);
                hex::encode(Sha256::digest(bytes))
            })
            .collect::<Vec<_>>()
    };
    let before = snapshot();
    let summary = state.clear_app_cache().unwrap();
    assert_eq!((summary.partialFiles, summary.freedBytes), (3.0, 15.0));
    assert_eq!(before, snapshot());
    for ((p, _), digest) in paths.iter().zip(before) {
        println!("preserved {} {digest}", p.display());
    }
    assert!(!stale.exists() && !tts.exists() && !sample.exists());
    println!("removed files=3 bytes=15");
}

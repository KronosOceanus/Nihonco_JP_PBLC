use super::*;
use crate::runtime::tests::app_state;
use sha2::{Digest, Sha256};
use std::io::Write;
use zip::{write::SimpleFileOptions, ZipWriter};

fn hash(path: &Path) -> String {
    hex::encode(Sha256::digest(fs::read(path).unwrap()))
}

fn counts(report: &DroppedImportReport, expected: (u32, u32, u32)) {
    assert_eq!(
        (
            report.imported_count,
            report.failed_count,
            report.skipped_count
        ),
        expected
    );
    assert_eq!(
        report.items.len(),
        (expected.0 + expected.1 + expected.2) as usize
    );
    println!("installed/failed/skipped {expected:?}");
}

#[test]
fn mixed_drops_reconcile_every_source_and_keep_core_until_explicit_install() {
    for zipped in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let state = app_state(root.path());
        let input = root.path().join("mixed");
        fs::create_dir(&input).unwrap();
        let entries = [
            ("one.model3.json", "{}"),
            ("two.model3.json", "{}"),
            ("live2dcubismcore.min.js", "new inert fixture"),
            ("art.cmo3", "project"),
            ("art.can3", "animation"),
            ("art.cmp3", "composition"),
            ("custom.vvm", "voice"),
            ("ggml-custom.bin", "speech"),
            ("invalid.bin", "invalid"),
            ("texture.png", "texture"),
        ];
        for (name, data) in entries {
            fs::write(input.join(name), data).unwrap();
        }
        let sdk = root.path().join("live2dcubismcore.min.js");
        fs::write(&sdk, "old inert fixture").unwrap();
        let core = state
            .live2d
            .import_core(&sdk, |p| {
                state.edit_avatar(|avatar| {
                    avatar.cubism_core_path = Some(p.display().to_string())
                })?;
                Ok(p.to_owned())
            })
            .unwrap();
        let initial = hash(&core);
        let cfg = state.core.get_config().unwrap().avatar.cubism_core_path;
        let source = if zipped {
            let zip = root.path().join("mixed.zip");
            let mut writer = ZipWriter::new(File::create(&zip).unwrap());
            for (name, data) in entries {
                writer
                    .start_file(name, SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(data.as_bytes()).unwrap();
            }
            writer.finish().unwrap();
            zip
        } else {
            input.clone()
        };
        let original = if zipped { Some(hash(&source)) } else { None };
        let mut reloads = vec![];
        let report = import(
            &state,
            &[source.display().to_string()],
            root.path(),
            false,
            |kind| {
                reloads.push(kind);
                if kind == AssetKind::WhisperModel {
                    Err(CoreError::Asset("fixture reload failure".into()))
                } else {
                    Ok(true)
                }
            },
        );
        counts(&report, (3, 1, 5));
        assert_eq!(reloads, [AssetKind::VoicevoxVvm, AssetKind::WhisperModel]);
        assert!(report.reloaded_tts && !report.reloaded_asr);
        assert!(report.items.iter().any(|i| i.ok
            && i.kind == Kind::WhisperModel
            && i.message.contains("fixture reload failure")));
        assert!(report
            .items
            .iter()
            .any(|i| i.skipped && i.kind == Kind::Live2dCore));
        assert!(report
            .items
            .iter()
            .filter(|i| i.kind == Kind::AuthoringFile)
            .all(|i| i.skipped && i.message.contains("保留工程原件")));
        assert_eq!(hash(&core), initial);
        assert_eq!(
            state.core.get_config().unwrap().avatar.cubism_core_path,
            cfg
        );
        let model = state.live2d.list().unwrap().remove(0);
        assert_eq!(
            fs::read(model.path.with_file_name("texture.png")).unwrap(),
            b"texture"
        );
        assert_eq!(fs::read(&model.path).unwrap(), b"{}");
        assert!(!model
            .path
            .with_file_name("live2dcubismcore.min.js")
            .exists());
        for (name, data) in entries {
            assert_eq!(fs::read(input.join(name)).unwrap(), data.as_bytes());
        }
        if let Some(digest) = original {
            assert_eq!(hash(&source), digest);
        }
        let installed = import(
            &state,
            &[source.display().to_string()],
            root.path(),
            true,
            |_| Ok(true),
        );
        // Audio files already exist on this second drop.
        counts(&installed, (2, 3, 4));
        let entry = installed
            .items
            .iter()
            .find(|i| i.kind == Kind::Live2dCore)
            .unwrap();
        assert!(entry.ok && entry.target_path.as_deref() == core.to_str());
        let avatar = state.core.get_config().unwrap().avatar;
        assert_eq!(avatar.mode, AvatarMode::Live2d);
        assert!(Path::new(&avatar.live2d_model_path.unwrap()).is_file());
        assert_eq!(fs::read(&core).unwrap(), b"new inert fixture");
        println!(
            "zip={zipped} core before={initial}, after installation drop={}",
            hash(&core)
        );
    }
}

#[test]
fn standalone_core_and_sdk_containers_install_on_first_drop() {
    for input in ["script", "directory", "zip"] {
        let root = tempfile::tempdir().unwrap();
        let state = app_state(root.path());
        let source = if input == "zip" {
            let source = root.path().join("sdk.zip");
            let mut writer = ZipWriter::new(File::create(&source).unwrap());
            writer
                .start_file(
                    "SDK/Core/live2dcubismcore.min.js",
                    SimpleFileOptions::default(),
                )
                .unwrap();
            writer.write_all(b"test core").unwrap();
            writer.finish().unwrap();
            source
        } else {
            let folder = root.path().join("SDK");
            fs::create_dir(&folder).unwrap();
            let source = folder.join("live2dcubismcore.min.js");
            fs::write(&source, b"test core").unwrap();
            if input == "directory" {
                folder
            } else {
                source
            }
        };
        let report = import(
            &state,
            &[source.display().to_string()],
            root.path(),
            input != "script",
            |_| panic!("core only"),
        );
        counts(&report, (1, 0, 0));
        assert!(report.updated_live2d);
        let target = state
            .core
            .get_config()
            .unwrap()
            .avatar
            .cubism_core_path
            .unwrap();
        assert_eq!(report.items[0].target_path.as_ref(), Some(&target));
        assert_eq!(fs::read(target).unwrap(), b"test core");
    }
}

#[test]
fn zip_stage_and_copy_failures_keep_item_identity() {
    let root = tempfile::tempdir().unwrap();
    let state = app_state(root.path());
    let source = root.path().join("files.zip");
    let mut zip = ZipWriter::new(File::create(&source).unwrap());
    for (name, data) in [
        ("nested/empty.vvm", ""),
        ("nested/custom.vvm", "voice"),
        ("ggml-alt.bin", "model"),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let original = hash(&source);
    let paths = [source.display().to_string()];
    let report = import(&state, &paths, &source, false, |_| panic!("no installs"));
    counts(&report, (0, 3, 0));
    assert!(report
        .items
        .iter()
        .all(|i| i.source_path.starts_with(&paths[0]) && !i.message.is_empty()));
    let models = state.asset_destination(AssetKind::VoicevoxVvm);
    fs::create_dir_all(models.parent().unwrap()).unwrap();
    fs::write(models, "blocked").unwrap();
    counts(
        &import(&state, &paths, root.path(), false, |_| Ok(true)),
        (1, 2, 0),
    );
    assert_eq!(hash(&source), original);
}

#[test]
fn custom_audio_conflicts_keep_first_and_existing_windows_targets() {
    let root = tempfile::tempdir().unwrap();
    let state = app_state(root.path());
    for (kind, name) in [
        (AssetKind::VoicevoxVvm, "custom.vvm"),
        (AssetKind::WhisperModel, "ggml-custom.bin"),
    ] {
        let mut paths = vec![];
        for (folder, file, data) in [
            ("a", name.to_string(), "first"),
            ("b", name.to_string(), "second"),
            ("c", name.to_uppercase(), "third"),
        ] {
            let dir = root.path().join(folder);
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join(file);
            fs::write(&path, data).unwrap();
            paths.push(path.display().to_string());
        }
        let report = import(&state, &paths, root.path(), false, |_| Ok(true));
        counts(&report, (1, 2, 0));
        assert!(report
            .items
            .iter()
            .skip(1)
            .all(|i| i.message.contains("批内同名")));
        let target = state.asset_destination(kind).join(name);
        let original = hash(&target);
        assert_eq!(fs::read(&target).unwrap(), b"first");
        let report = import(&state, &paths[2..], root.path(), false, |_| {
            panic!("no reload")
        });
        counts(&report, (0, 1, 0));
        assert!(report.items[0].message.contains("已存在同名文件"));
        assert_eq!(hash(&target), original);
        println!("{name} preserved={original}");
    }
}

#[test]
fn desktop_busy_blocks_both_builtin_drops_and_buttons_before_core_copy() {
    let root = tempfile::tempdir().unwrap();
    let state = app_state(root.path());
    for id in ["voicevox-15-sayo", "whisper-ggml-small-q5_1"] {
        let def = super::super::asset_definition(id).unwrap();
        let name = def.manifest.local_path.as_deref().unwrap();
        let dir = state.asset_destination(def.manifest.kind);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join(name);
        fs::write(&target, "old").unwrap();
        let source = root.path().join(name);
        fs::write(&source, "new").unwrap();
        let original = hash(&target);
        let guard = state.begin_download(id.into()).unwrap();
        assert!(state.cancel_download(id).unwrap());
        let paths = [source.display().to_string()];
        let report = import(&state, &paths, root.path(), false, |_| panic!("busy"));
        counts(&report, (0, 1, 0));
        assert!(report.items[0].message.contains("正在下载或导入"));
        let err = super::super::import_selected_asset(&state, def, &paths[0], |_| panic!("busy"))
            .unwrap_err();
        assert!(err.to_string().contains("正在下载或导入"));
        assert_eq!(hash(&target), original);
        drop(guard);
        println!("{id} busy drop/button; sha256={original}");
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires official VVM, Whisper model and native development libraries"]
fn official_audio_imports_hold_busy_through_real_engine_reload() {
    use nihonco_core::dto::{AsrBackendPreference, AsrProviderMode};
    let root = tempfile::tempdir().unwrap();
    let runtime = PathBuf::from(std::env::var_os("NIHONCO_RUNTIME_DIR").unwrap());
    let vvm = runtime.join("voicevox/models/vvms/15.vvm");
    let whisper = PathBuf::from(std::env::var_os("NIHONCO_TEST_WHISPER").unwrap());
    let state = crate::runtime::tests::app_state_with_runtime(root.path(), runtime);
    let mut config = state.core.get_config().unwrap();
    config.asr.provider_mode = AsrProviderMode::LocalWhisper;
    config.asr.backend_preference = AsrBackendPreference::Cpu;
    config.tts.preload_on_startup = false;
    state.core.update_config(config).unwrap();
    let sources = [vvm.display().to_string(), whisper.display().to_string()];
    let report = import(&state, &sources, root.path(), false, |kind| {
        let id = if kind == AssetKind::VoicevoxVvm {
            "voicevox-15-sayo"
        } else {
            "whisper-ggml-small-q5_1"
        };
        assert!(state.begin_asset_import(id.into()).is_err());
        state.reload_asset_engine(kind)
    });
    counts(&report, (2, 0, 0));
    assert!(
        report.reloaded_tts && report.reloaded_asr,
        "{:?}",
        report.items
    );
    for (row, source) in report.items.iter().zip(&sources) {
        let target = Path::new(row.target_path.as_ref().unwrap());
        let digest = hash(target);
        assert_eq!(digest, hash(Path::new(source)));
        println!("native {} {} {}", row.label, row.message, digest);
    }
    let speakers = state.core.list_tts_speakers().unwrap();
    assert!(!speakers.is_empty());
    println!("native VOICEVOX speakers={}", speakers.len());
    let mut cfg = state.core.get_config().unwrap();
    cfg.asr.provider_mode = AsrProviderMode::ReazonSpeechLocal;
    state.core.update_config(cfg).unwrap();
    let id = "whisper-ggml-small-q5_1";
    let selected = super::super::import_selected_asset(
        &state,
        super::super::asset_definition(id).unwrap(),
        &sources[1],
        |kind| state.reload_asset_engine(kind),
    )
    .unwrap();
    assert!(!selected.reloaded && selected.reload_error.is_none());
    println!("button installed=1 inactive reload=0");
    let failed_root = tempfile::tempdir().unwrap();
    let failed = app_state(failed_root.path());
    let id = "voicevox-15-sayo";
    let report = super::super::import_selected_asset(
        &failed,
        super::super::asset_definition(id).unwrap(),
        &sources[0],
        |kind| failed.reload_asset_engine(kind),
    )
    .unwrap();
    assert!(!report.reloaded && report.reload_error.is_some());
    assert_eq!(
        hash(
            &failed
                .asset_destination(AssetKind::VoicevoxVvm)
                .join("15.vvm")
        ),
        hash(&vvm)
    );
    println!("button installed=1 missing runtime reload errors=1");
}

#[test]
#[ignore = "requires a local Cubism runtime model and evidence directory"]
fn library_model_for_runtime_load() {
    let dir = PathBuf::from(std::env::var_os("NIHONCO_MODEL_EVIDENCE").unwrap());
    let source = PathBuf::from(std::env::var_os("NIHONCO_TEST_LIVE2D_MODEL").unwrap());
    fs::create_dir_all(&dir).unwrap();
    let state = app_state(&dir);
    let report = import(&state, &[source.display().to_string()], &dir, false, |_| {
        panic!("model only")
    });
    assert_eq!(report.imported_count, 1);
    assert_eq!(report.failed_count, 0);
    let model = state.live2d.list().unwrap().remove(0);
    assert_eq!(
        report
            .items
            .iter()
            .find(|i| i.ok)
            .unwrap()
            .target_path
            .as_deref(),
        model.path.to_str()
    );
    fs::write(dir.join("selected.txt"), model.path.to_str().unwrap()).unwrap();
    println!("installed={} path={}", model.name, model.path.display());
}

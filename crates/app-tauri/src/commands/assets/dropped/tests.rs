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
            |kind| {
                reloads.push(kind);
                (kind == AssetKind::WhisperModel).then(|| "fixture reload failure".into())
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
        state
            .live2d
            .import_core(&input.join("live2dcubismcore.min.js"), |_| Ok(()))
            .unwrap();
        assert_eq!(fs::read(&core).unwrap(), b"new inert fixture");
        println!(
            "zip={zipped} core before/after drop={initial}, explicit={}",
            hash(&core)
        );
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
    let report = import(&state, &paths, &source, |_| panic!("no installs"));
    counts(&report, (0, 3, 0));
    assert!(report
        .items
        .iter()
        .all(|i| i.source_path.starts_with(&paths[0]) && !i.message.is_empty()));
    let models = state.asset_destination(AssetKind::VoicevoxVvm);
    fs::create_dir_all(models.parent().unwrap()).unwrap();
    fs::write(models, "blocked").unwrap();
    counts(&import(&state, &paths, root.path(), |_| None), (1, 2, 0));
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
        let report = import(&state, &paths, root.path(), |_| None);
        counts(&report, (1, 2, 0));
        assert!(report
            .items
            .iter()
            .skip(1)
            .all(|i| i.message.contains("批内同名")));
        let target = state.asset_destination(kind).join(name);
        let original = hash(&target);
        assert_eq!(fs::read(&target).unwrap(), b"first");
        let report = import(&state, &paths[2..], root.path(), |_| panic!("no reload"));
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
        let report = import(&state, &paths, root.path(), |_| panic!("busy"));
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

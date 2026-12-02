use std::io::Write;

use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

use super::*;

fn fixture_zip(path: &Path, entries: &[(&str, &str)]) {
    let mut archive = ZipWriter::new(File::create(path).unwrap());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in entries {
        archive.start_file(*name, options).unwrap();
        archive.write_all(data.as_bytes()).unwrap();
    }
    archive.finish().unwrap();
}

#[test]
fn core_zip_extracts_only_the_script_and_keeps_it_if_import_fails() {
    let temp = Stage::new(&std::env::temp_dir()).unwrap();
    let library = Live2dLibrary::new(temp.0.join("live2d"));
    let zip = temp.0.join("CubismSdkForWeb-fixture.zip");
    fixture_zip(
        &zip,
        &[
            ("CubismSdk/Core/live2dcubismcore.min.js", "core"),
            ("CubismSdk/README.md", "sdk"),
        ],
    );
    let installed = library
        .import_core(&zip, |path| Ok(path.to_owned()))
        .unwrap();
    assert_eq!(installed, temp.0.join("live2d/core").join(CORE_JS));
    assert_eq!(fs::read_to_string(&installed).unwrap(), "core");
    assert_eq!(
        fs::read_dir(installed.parent().unwrap()).unwrap().count(),
        1
    );

    for exploit in [
        "../../escaped.js",
        "C:/escaped.js",
        "folder/../../escaped.js",
    ] {
        fixture_zip(&zip, &[(CORE_JS, "replacement"), (exploit, "unsafe")]);
        assert!(library.import_core(&zip, |_| Ok(())).is_err());
        assert_eq!(fs::read_to_string(&installed).unwrap(), "core");
    }
    let script = temp.0.join(CORE_JS);
    fs::write(&script, "replacement").unwrap();
    assert!(library
        .import_core(&script, |_| Err::<(), _>(invalid("模拟配置写入失败")))
        .is_err());
    assert_eq!(fs::read_to_string(&installed).unwrap(), "core");
    library.import_core(&script, |_| Ok(())).unwrap();
    assert_eq!(fs::read_to_string(installed).unwrap(), "replacement");
}

#[test]
fn model_zip_keeps_relative_assets_and_supports_listing_and_deleting() {
    let temp = Stage::new(&std::env::temp_dir()).unwrap();
    let library = Live2dLibrary::new(temp.0.join("live2d"));
    let zip = temp.0.join("model.zip");
    fixture_zip(
        &zip,
        &[
            ("wrapped/模型.model3.json", "{}"),
            ("wrapped/texture/texture.png", "texture"),
        ],
    );
    let model = library
        .import_model(&zip, |model| Ok(model.path.clone()))
        .unwrap();
    fs::remove_file(&zip).unwrap();
    assert_eq!(
        fs::read_to_string(model.with_file_name("texture/texture.png")).unwrap(),
        "texture"
    );
    let listed = library.list().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].path, model);
    assert_eq!(listed[0].name, "模型");
    let id = &listed[0].id;
    assert!(library.delete("../models", |_| Ok(())).is_err());
    assert!(library
        .delete(id, |_| Err::<(), _>(invalid("模拟配置写入失败")))
        .is_err());
    assert!(library
        .select(id, |candidate| Ok(candidate.path == model))
        .unwrap());
    library.delete(id, |_| Ok(())).unwrap();
    assert!(!model.exists());
    assert!(library.list().unwrap().is_empty());
}

#[test]
fn model_zip_rejects_traversal_windows_devices_and_symlinks() {
    let temp = Stage::new(&std::env::temp_dir()).unwrap();
    let library = Live2dLibrary::new(temp.0.join("live2d"));
    let zip = temp.0.join("model.zip");
    for bad in [
        "../../../../escaped",
        r"..\..\..\..\escaped",
        "/escaped",
        "C:/escaped",
        "texture.png:stream",
        "folder/COM1.png",
        "folder/.. /escaped",
    ] {
        fixture_zip(&zip, &[("valid.model3.json", "{}"), (bad, "bad")]);
        assert!(library.import_model(&zip, |_| Ok(())).is_err(), "{bad}");
    }
    let mut writer = ZipWriter::new(File::create(&zip).unwrap());
    writer
        .add_symlink("linked", "../../escaped", SimpleFileOptions::default())
        .unwrap();
    writer.finish().unwrap();
    assert!(library.import_model(&zip, |_| Ok(())).is_err());
    assert!(!temp.0.join("escaped").exists());
    assert_eq!(
        fs::read_dir(temp.0.join("live2d/models")).unwrap().count(),
        0
    );
}

#[test]
fn selecting_model_json_copies_its_full_directory_and_preserves_selection() {
    let temp = Stage::new(&std::env::temp_dir()).unwrap();
    let library = Live2dLibrary::new(temp.0.join("live2d"));
    let source = temp.0.join("source");
    fs::create_dir_all(source.join("motion")).unwrap();
    fs::write(source.join("A.model3.json"), "{}").unwrap();
    let selected = source.join("B.model3.json");
    fs::write(&selected, "{}").unwrap();
    fs::write(source.join("motion/idle.motion3.json"), "{}").unwrap();

    let from_folder = library
        .import_model(&source, |model| Ok(model.name.clone()))
        .unwrap();
    assert_eq!(from_folder, "A");
    library.import_model(&selected, |_| Ok(())).unwrap();
    library.import_model(&selected, |_| Ok(())).unwrap();
    fs::remove_dir_all(source).unwrap();
    let items = library.list().unwrap();
    assert_eq!(
        items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["A", "B", "B-2"]
    );
    assert!(items[1]
        .path
        .with_file_name("motion/idle.motion3.json")
        .is_file());
}

#[test]
fn multi_model_zip_skips_editor_project_files_and_prefers_pro_first() {
    let temp = Stage::new(&std::env::temp_dir()).unwrap();
    let library = Live2dLibrary::new(temp.0.join("live2d"));
    let zip = temp.0.join("hiyori_zh-Hans.zip");
    fixture_zip(
        &zip,
        &[
            ("hiyori/hiyori_free/hiyori_free_t08.cmo3", "huge-editor-project"),
            ("hiyori/hiyori_free/hiyori_free_t08.can3", "animation-project"),
            ("hiyori/hiyori_free/runtime/hiyori_free_t08.model3.json", "{}"),
            ("hiyori/hiyori_free/runtime/hiyori_free_t08.moc3", "moc-free"),
            ("hiyori/hiyori_pro/hiyori_pro_t11.cmo3", "huge-pro-editor"),
            ("hiyori/hiyori_pro/runtime/hiyori_pro_t11.model3.json", "{}"),
            ("hiyori/hiyori_pro/runtime/hiyori_pro_t11.moc3", "moc-pro"),
            ("__MACOSX/._hiyori", "junk"),
        ],
    );
    let imported = library
        .import_models(&zip, |models| {
            Ok(models.iter().map(|m| m.name.clone()).collect::<Vec<_>>())
        })
        .unwrap();
    assert_eq!(imported, vec!["hiyori_pro_t11", "hiyori_free_t08"]);

    let listed = library.list().unwrap();
    assert_eq!(listed.len(), 2);
    for model in &listed {
        let model_root = model.path.parent().unwrap();
        assert!(!model_root.join("hiyori_pro_t11.cmo3").exists());
        assert!(!model_root.join("hiyori_free_t08.cmo3").exists());
        assert!(!model_root.join("hiyori_free_t08.can3").exists());
    }
}

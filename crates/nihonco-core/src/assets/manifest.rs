//! Built-in assets with expected file sizes and SHA-256 digests.
//!
//! The existing `15.vvm` entry retains its official 0.16.0 release metadata.
//! The four additional VVM entries use the official 0.16.4 release. Published
//! SHA-256 digests are listed at
//! <https://github.com/VOICEVOX/voicevox_vvm/releases/expanded_assets/0.16.4>.
//! Exact byte sizes were verified from the official release downloads.
//! Voice/style mappings and all included characters' terms are published at
//! <https://github.com/VOICEVOX/voicevox_vvm/blob/0.16.4/README.md>.
//! A VVM may include several characters. Each entry links to the featured
//! character's terms, and using another included voice requires its own terms
//! and the corresponding `VOICEVOX:<character>` credit as listed in that README.
//!
//! Lindera and CUDA entries are local-import placeholders. Their empty sources,
//! zero sizes, and empty digests indicate that verified release metadata is
//! unavailable. Local import support must handle these user-supplied files.

use super::AssetDefinition;
use crate::dto::{AssetKind, AssetManifestItem, AssetStatus, VoicePersonaInfo, VoiceStyleLabel};

pub const REAZON_MODEL_DIR: &str = "sherpa-onnx-zipformer-ja-reazonspeech-2024-08-01";
pub const SHERPA_ONNX_VERSION: &str = "1.12.29";
pub const SHERPA_RUNTIME_DIR: &str = "sherpa-onnx-v1.12.29-win-x64-shared-MT-Release-no-tts";

/// Archives that the desktop installer expands into managed directories.
pub fn asr_archive_definitions() -> Vec<AssetDefinition> {
    let mut definitions = vec![
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "reazonspeech-ja-int8".into(),
                kind: AssetKind::ReazonSpeechModel,
                name: "ReazonSpeech v2.1 日语识别模型（int8）".into(),
                version: "2.1".into(),
                size_bytes: 713_097_333,
                sha256: "e0981d0d5d7b446d41010831b59091ebf57d2aa7b79980f67ca37af460b5842d".into(),
                terms_url: None,
                requires_terms_accept: false,
                status: AssetStatus::NotInstalled,
                local_path: Some(format!("{REAZON_MODEL_DIR}.tar.bz2")),
            },
            sources: vec![format!("https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/{REAZON_MODEL_DIR}.tar.bz2")],
        },
    ];
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        definitions.push(AssetDefinition {
            manifest: AssetManifestItem {
                id: "sherpa-onnx-win-x64".into(),
                kind: AssetKind::SherpaOnnxRuntime,
                name: "sherpa-onnx 识别运行库（Windows x64）".into(),
                version: SHERPA_ONNX_VERSION.into(),
                size_bytes: 19_023_935,
                sha256: "d3611fea7c9d54ad44e36a0a0c2c7177b0d2e511bc8ad60a6bd8754da640a25b".into(),
                terms_url: None,
                requires_terms_accept: false,
                status: AssetStatus::NotInstalled,
                local_path: Some(format!("{SHERPA_RUNTIME_DIR}.tar.bz2")),
            },
            sources: vec![format!("https://github.com/k2-fsa/sherpa-onnx/releases/download/v{SHERPA_ONNX_VERSION}/{SHERPA_RUNTIME_DIR}.tar.bz2")],
        });
    }
    definitions
}

#[cfg(test)]
#[test]
fn reazon_archives_pin_official_release_files() {
    let definitions = asr_archive_definitions();
    let model = &definitions[0];
    assert_eq!(model.manifest.kind, AssetKind::ReazonSpeechModel);
    assert_eq!(model.manifest.size_bytes, 713_097_333);
    assert_eq!(
        model.sources,
        ["https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-zipformer-ja-reazonspeech-2024-08-01.tar.bz2"]
    );
    for definition in &definitions {
        assert_eq!(hex::decode(&definition.manifest.sha256).unwrap().len(), 32);
        assert!(definition.sources[0].ends_with(definition.manifest.local_path.as_deref().unwrap()));
    }
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        let runtime = &definitions[1];
        assert_eq!(runtime.manifest.kind, AssetKind::SherpaOnnxRuntime);
        assert_eq!(runtime.manifest.version, SHERPA_ONNX_VERSION);
        assert_eq!(runtime.manifest.size_bytes, 19_023_935);
        assert_eq!(runtime.sources, ["https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.12.29/sherpa-onnx-v1.12.29-win-x64-shared-MT-Release-no-tts.tar.bz2"]);
    } else {
        assert_eq!(definitions.len(), 1);
    }
}

/// Return the built-in file catalog in download-source preference order.
///
/// Each `local_path` is the destination filename relative to the asset directory.
pub fn builtin_asset_definitions() -> Vec<AssetDefinition> {
    vec![
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "whisper-ggml-small-q5_1".into(),
                kind: AssetKind::WhisperModel,
                name: "Whisper ggml-small-q5_1".into(),
                version: "small-q5_1".into(),
                size_bytes: 190_085_487,
                sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb".into(),
                terms_url: None,
                requires_terms_accept: false,
                status: AssetStatus::NotInstalled,
                local_path: Some("ggml-small-q5_1.bin".into()),
            },
            sources: vec![
                "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin"
                    .into(),
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin"
                    .into(),
            ],
        },
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "voicevox-15-sayo".into(),
                kind: AssetKind::VoicevoxVvm,
                name: "VOICEVOX 15.vvm 小夜/SAYO・青山龍星".into(),
                version: "0.16.0".into(),
                size_bytes: 65_647_574,
                sha256: "1caa2a42417f6b9bbb1a3c8ec1370724d7e153862b4d12f8c317c4e37cea786f".into(),
                terms_url: Some("https://316soramegu.wixsite.com/sayo-official/guideline".into()),
                requires_terms_accept: true,
                status: AssetStatus::NotInstalled,
                local_path: Some("15.vvm".into()),
            },
            sources: vec![
                "https://github.com/VOICEVOX/voicevox_vvm/releases/download/0.16.0/15.vvm".into(),
            ],
        },
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "voicevox-0-zundamon".into(),
                kind: AssetKind::VoicevoxVvm,
                name: "VOICEVOX 0.vvm ずんだもん・四国めたん・春日部つむぎ・雨晴はう".into(),
                version: "0.16.4".into(),
                size_bytes: 58_214_379,
                sha256: "917e592cae92a02fb7668bd9e168df4e39c8ab2f5302c2be71906c70ec4e2df2".into(),
                terms_url: Some("https://zunko.jp/con_ongen_kiyaku.html".into()),
                requires_terms_accept: true,
                status: AssetStatus::NotInstalled,
                local_path: Some("0.vvm".into()),
            },
            sources: vec![
                "https://github.com/VOICEVOX/voicevox_vvm/releases/download/0.16.4/0.vvm".into(),
            ],
        },
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "voicevox-11-nurserobo".into(),
                kind: AssetKind::VoicevoxVvm,
                name: "VOICEVOX 11.vvm ナースロボ＿タイプＴ".into(),
                version: "0.16.4".into(),
                size_bytes: 60_231_796,
                sha256: "46c209914812c13b1717331701d76491708448f90c7f8e87b5b286e5ca91341e".into(),
                terms_url: Some("https://www.krnr.top/rules".into()),
                requires_terms_accept: true,
                status: AssetStatus::NotInstalled,
                local_path: Some("11.vvm".into()),
            },
            sources: vec![
                "https://github.com/VOICEVOX/voicevox_vvm/releases/download/0.16.4/11.vvm".into(),
            ],
        },
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "voicevox-18-tsurugi".into(),
                kind: AssetKind::VoicevoxVvm,
                name: "VOICEVOX 18.vvm 中部つるぎ".into(),
                version: "0.16.4".into(),
                size_bytes: 61_399_262,
                sha256: "fbd69ebf1775e5e44e39db8580584601822686d0abd0383dee01dd3a0a5ffc9d".into(),
                terms_url: Some("https://zunko.jp/con_ongen_kiyaku.html".into()),
                requires_terms_accept: true,
                status: AssetStatus::NotInstalled,
                local_path: Some("18.vvm".into()),
            },
            sources: vec![
                "https://github.com/VOICEVOX/voicevox_vvm/releases/download/0.16.4/18.vvm".into(),
            ],
        },
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "voicevox-24-mitama".into(),
                kind: AssetKind::VoicevoxVvm,
                name: "VOICEVOX 24.vvm 暁記ミタマ・夜語トバリ".into(),
                version: "0.16.4".into(),
                size_bytes: 59_024_323,
                sha256: "7a80eac3f27d33e45ac1c23534f9e5c5967a29f4d5ec28b898fc453871f1c341".into(),
                terms_url: Some("https://yogataritobari.studio.site/#rules".into()),
                requires_terms_accept: true,
                status: AssetStatus::NotInstalled,
                local_path: Some("24.vvm".into()),
            },
            sources: vec![
                "https://github.com/VOICEVOX/voicevox_vvm/releases/download/0.16.4/24.vvm".into(),
            ],
        },
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "lindera-ipadic".into(),
                kind: AssetKind::LinderaDict,
                name: "Lindera IPADIC 外置词典（本地导入）".into(),
                version: "local".into(),
                size_bytes: 0,
                sha256: String::new(),
                terms_url: None,
                requires_terms_accept: false,
                status: AssetStatus::NotInstalled,
                local_path: Some("lindera-ipadic.tar.gz".into()),
            },
            sources: Vec::new(),
        },
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "cuda-plugin".into(),
                kind: AssetKind::CudaPack,
                name: "Whisper CUDA 插件包（本地导入）".into(),
                version: "local".into(),
                size_bytes: 0,
                sha256: String::new(),
                terms_url: None,
                requires_terms_accept: false,
                status: AssetStatus::NotInstalled,
                local_path: Some("nihonco-cuda-pack.zip".into()),
            },
            sources: Vec::new(),
        },
    ]
}

fn style_labels(pairs: &[(&str, &str)]) -> Vec<VoiceStyleLabel> {
    pairs
        .iter()
        .map(|(jp, zh)| VoiceStyleLabel {
            style_jp: (*jp).into(),
            style_zh: (*zh).into(),
        })
        .collect()
}

/// Curated Chinese voice persona metadata for built-in official VOICEVOX `.vvm` packs.
pub fn builtin_voice_personas() -> Vec<VoicePersonaInfo> {
    vec![
        VoicePersonaInfo {
            speaker_name: "小夜/SAYO".into(),
            persona_zh: "温和轻柔少女".into(),
            description_zh: "语调轻柔温和、亲切耐听，适合日常陪伴与轻松聊天".into(),
            asset_id: "voicevox-15-sayo".into(),
            vvm_file: "15.vvm".into(),
            featured: true,
            style_names_zh: style_labels(&[("ノーマル", "平静")]),
        },
        VoicePersonaInfo {
            speaker_name: "青山龍星".into(),
            persona_zh: "靠谱青年".into(),
            description_zh: "沉稳清朗的青年声线，支持多种情绪风格，聊天与讲解都很稳".into(),
            asset_id: "voicevox-15-sayo".into(),
            vvm_file: "15.vvm".into(),
            featured: true,
            style_names_zh: style_labels(&[
                ("ノーマル", "平静"),
                ("熱血", "阳光"),
                ("不機嫌", "严肃"),
                ("喜び", "开心"),
                ("しっとり", "失落"),
                ("かなしみ", "哭哭"),
                ("囁き", "悄悄话"),
            ]),
        },
        VoicePersonaInfo {
            speaker_name: "ずんだもん".into(),
            persona_zh: "清脆少女".into(),
            description_zh: "元气清脆的高辨识度声线，情绪风格切换生动活泼".into(),
            asset_id: "voicevox-0-zundamon".into(),
            vvm_file: "0.vvm".into(),
            featured: true,
            style_names_zh: style_labels(&[
                ("ノーマル", "平静"),
                ("あまあま", "亲切"),
                ("ツンツン", "傲娇"),
                ("セクシー", "魅惑"),
                ("ささやき", "悄悄话"),
                ("ヒソヒソ", "细语"),
                ("ヘロヘロ", "被玩坏"),
                ("なみだめ", "哭哭"),
            ]),
        },
        VoicePersonaInfo {
            speaker_name: "ナースロボ＿タイプＴ".into(),
            persona_zh: "无口少女".into(),
            description_zh: "冷静轻声的无口系少女，带有柔和耳语感".into(),
            asset_id: "voicevox-11-nurserobo".into(),
            vvm_file: "11.vvm".into(),
            featured: true,
            style_names_zh: style_labels(&[
                ("ノーマル", "平静"),
                ("楽々", "开心"),
                ("恐怖", "胆小"),
                ("内緒話", "悄悄话"),
            ]),
        },
        VoicePersonaInfo {
            speaker_name: "中部つるぎ".into(),
            persona_zh: "女骑士".into(),
            description_zh: "凛然帅气的女骑士声线，吐字清晰有力".into(),
            asset_id: "voicevox-18-tsurugi".into(),
            vvm_file: "18.vvm".into(),
            featured: true,
            style_names_zh: style_labels(&[
                ("ノーマル", "平静"),
                ("怒り", "严肃"),
                ("ヒソヒソ", "悄悄话"),
                ("おどおど", "哭哭"),
                ("絶望と敗北", "生无可恋"),
            ]),
        },
        VoicePersonaInfo {
            speaker_name: "暁記ミタマ".into(),
            persona_zh: "安静女仆".into(),
            description_zh: "轻盈安静的神秘女仆声线，柔和治愈".into(),
            asset_id: "voicevox-24-mitama".into(),
            vvm_file: "24.vvm".into(),
            featured: true,
            style_names_zh: style_labels(&[
                ("ノーマル", "平静"),
                ("怒り", "严肃"),
                ("哀しみ", "失落"),
                ("ささやき", "悄悄话"),
            ]),
        },
        VoicePersonaInfo {
            speaker_name: "四国めたん".into(),
            persona_zh: "优雅少女".into(),
            description_zh: "清晰大方的优雅女声，情绪风格多样".into(),
            asset_id: "voicevox-0-zundamon".into(),
            vvm_file: "0.vvm".into(),
            featured: false,
            style_names_zh: style_labels(&[
                ("ノーマル", "平静"),
                ("あまあま", "亲切"),
                ("ツンツン", "傲娇"),
                ("セクシー", "魅惑"),
                ("ささやき", "悄悄话"),
                ("ヒソヒソ", "细语"),
            ]),
        },
        VoicePersonaInfo {
            speaker_name: "夜語トバリ".into(),
            persona_zh: "沉静御姐".into(),
            description_zh: "柔和沉静的成熟御姐声线".into(),
            asset_id: "voicevox-24-mitama".into(),
            vvm_file: "24.vvm".into(),
            featured: false,
            style_names_zh: style_labels(&[
                ("ノーマル", "平静"),
                ("明るい", "阳光"),
                ("哀しみ", "失落"),
                ("呆れ", "无奈"),
            ]),
        },
        VoicePersonaInfo {
            speaker_name: "春日部つむぎ".into(),
            persona_zh: "元气辣妹".into(),
            description_zh: "活泼开朗的元气辣妹声线".into(),
            asset_id: "voicevox-0-zundamon".into(),
            vvm_file: "0.vvm".into(),
            featured: false,
            style_names_zh: style_labels(&[("ノーマル", "平静")]),
        },
        VoicePersonaInfo {
            speaker_name: "雨晴はう".into(),
            persona_zh: "温柔小护士".into(),
            description_zh: "温柔亲切的软萌小护士声线".into(),
            asset_id: "voicevox-0-zundamon".into(),
            vvm_file: "0.vvm".into(),
            featured: false,
            style_names_zh: style_labels(&[("ノーマル", "平静")]),
        },
    ]
}

// Normal-style samples from the official VOICEVOX website source. The pinned
// revision and verified checksums keep the links and disk cache reproducible.
pub(super) const VOICE_SAMPLE_REVISION: &str = "7160eb616468e38e0a9a00df5ec18bb4d699096b";
pub(super) const VOICE_SAMPLES: &[(&str, &str, u32, &str)] = &[
    (
        "小夜/SAYO",
        "sayo",
        107086,
        "139d227f9c90f9c17ad3332b49bc9dc11661578f9b2456b01c0d99c304648d93",
    ),
    (
        "青山龍星",
        "aoyama_ryusei",
        135246,
        "3a38c796745a14cc530b3c5523388027a821c2c49fbfed34edf55a3d41dc2c3c",
    ),
    (
        "ずんだもん",
        "zundamon",
        150094,
        "47d116ee6dc96b5fabc2d545287835258fbf4fec2becae5ccdf85c126193637e",
    ),
    (
        "ナースロボ＿タイプＴ",
        "nurserobo_typet",
        152142,
        "e0bb7a38f67772b477037301280c9463d75477ebec77e03f088fe9bcf110d045",
    ),
    (
        "中部つるぎ",
        "chubu_tsurugi",
        122958,
        "4dd659a0f639267afddc83ce00a3411cb33de196b23d35f94bb01c87e788a8c6",
    ),
    (
        "暁記ミタマ",
        "akatsuki_mitama",
        142926,
        "53ab3cb5223b1ee0e78178a06ed71c5f1d64456053cbf4308fa2149c82faf845",
    ),
    (
        "四国めたん",
        "shikoku_metan",
        143950,
        "e6abc62909c1d9d925d18d3195f98286f7a4a8f02f6cca862aaa434ef91aed21",
    ),
    (
        "夜語トバリ",
        "yogatari_tobari",
        116814,
        "7149845d5ebcd7c858ff8ca1488fd39fcaf3647b176d38e05777341174d151e0",
    ),
    (
        "春日部つむぎ",
        "kasukabe_tsumugi",
        153388,
        "7a6a56cb9d571cfb774ac2c3ca8b873e25f68624ede21d6bf2ff625b44245ab5",
    ),
    (
        "雨晴はう",
        "amehare_hau",
        142124,
        "f7007f9a832dd58df57768f58c14ecebf1b3f57c743d61fd33c6f11c2078f608",
    ),
];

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
//! ReazonSpeech file digests come from csukuangfj/reazonspeech-k2-v2, and
//! IPADIC comes from the official Lindera release matching Cargo.lock.

use super::AssetDefinition;
use crate::dto::{
    AssetKind, AssetManifestItem, AssetStatus, ReazonModelVariant, VoicePersonaInfo,
    VoiceStyleLabel,
};

pub const REAZON_MODEL_DIR: &str = "sherpa-onnx-zipformer-ja-reazonspeech-2024-08-01";
pub const SHERPA_ONNX_VERSION: &str = "1.12.29";
pub const SHERPA_RUNTIME_DIR: &str = "sherpa-onnx-v1.12.29-win-x64-shared-MT-Release-no-tts";

pub(super) const REAZON_HF_REPO: &str = "csukuangfj/reazonspeech-k2-v2";

type ModelFile = (&'static str, u64, &'static str);

pub(super) fn reazon_files(variant: ReazonModelVariant) -> [ModelFile; 4] {
    let tokens = (
        "tokens.txt",
        45_754,
        "2c3ac659818a48a0c04010e0593bbc4d7c8a24a054340b01131499c05fd52def",
    );
    match variant {
        ReazonModelVariant::Int8 => [
            (
                "encoder-epoch-99-avg-1.int8.onnx",
                154_670_139,
                "2c7bd08a8a99f9ddd0d9e458456577b1f6279214e51426f114f9eced44c54e1d",
            ),
            (
                "decoder-epoch-99-avg-1.int8.onnx",
                2_959_337,
                "8f0bff94d38797b03b762634ed03211a8e303d06cc4603cdd0cf4199d6eb1485",
            ),
            (
                "joiner-epoch-99-avg-1.int8.onnx",
                2_696_970,
                "49cc7ea1d3d35a40a27442db5e89996da64bf0e683a903dce76e99e57a12e4de",
            ),
            tokens,
        ],
        ReazonModelVariant::Fp32 => [
            (
                "encoder-epoch-99-avg-1.onnx",
                592_347_848,
                "ecdb0b771e16104aaf8e579cb3c1e32fbd589eb641c5946d82b615bd366c5f96",
            ),
            (
                "decoder-epoch-99-avg-1.onnx",
                11_767_836,
                "58b18211ae06265466bfa17172dab574df94f76c8bcb61a3640c28ba860e4124",
            ),
            (
                "joiner-epoch-99-avg-1.onnx",
                10_720_115,
                "d38a81d1191c9ed6de6a1719503692e07e3e973e2364adde0abae5eaaded1174",
            ),
            tokens,
        ],
    }
}

pub(super) fn reazon_definition(variant: ReazonModelVariant) -> AssetDefinition {
    let (name, fingerprint) = match variant {
        ReazonModelVariant::Int8 => (
            "ReazonSpeech 轻量版（int8）",
            "e4e709381b5cac056846e4782c82028c0b5f7245d2183f01a59f79cd425bd4a0",
        ),
        ReazonModelVariant::Fp32 => (
            "ReazonSpeech 全量版（fp32）",
            "dcc34cf353bed5036e9db43f67f169e6c4c9bdbfdb50aade5800aa58db46237d",
        ),
    };
    AssetDefinition {
        manifest: AssetManifestItem {
            id: variant.asset_id().into(),
            kind: AssetKind::ReazonSpeechModel,
            name: name.into(),
            version: "2.1".into(),
            size_bytes: reazon_files(variant).iter().map(|file| file.1).sum(),
            // Fingerprint of the four binary SHA-256 digests in model order.
            sha256: fingerprint.into(),
            terms_url: None,
            requires_terms_accept: false,
            status: AssetStatus::NotInstalled,
            local_path: Some(variant.asset_id().into()),
        },
        sources: Vec::new(),
    }
}

pub const REAZON_PUNCT_ID: &str = "reazon-punct-ja";
pub(super) const PUNCT_BASE_REV: &str = "8cb03f54cb9e30e72459e5f1cedc6d89c7d8dcb5";
pub(super) const PUNCT_REV: &str = "226c5d4a461ed368264881fc3e6637cbeb68055e";
// The model card declares the fine-tuned weights' MIT license and credits FineWeb-2.
// LICENSE comes from the pinned ModernBERT base model and covers its inherited assets.
pub(super) const PUNCT_FILES: [ModelFile; 6] = [
    ("punct_4class.int8.onnx", 37_174_608, "8295f79d0e6c9b2ea8dd2276813a6e5fe121799aaf9a80def45456f28be41461"),
    ("tokenizer.json", 6_718_593, "368d21a3ac020cf7795d4ebe1c7b66ab661fbded97c007250a828253905a803c"),
    ("tokenizer_config.json", 693, "5eece038f6d7730b1ed9e7ede7cf69ef162d26234aaed247ec9553881814704d"),
    ("config.json", 1_927, "3d1e627d05af93b1917c70a394cea39fa7f36be701d5ec3e43771f58af0eec86"),
    ("README.md", 3_125, "1f5a8c8a0afb34da33c06963d6bba1bd7b398870092732055005446558fa13f1"),
    ("LICENSE", 1_070, "284353c80e0d52c06e97af62fd40e4dd1d253fa28f5d1e756121ea1d5d441509"),
];
pub(super) fn reazon_punct_definition() -> AssetDefinition {
    AssetDefinition {
        manifest: AssetManifestItem {
            id: REAZON_PUNCT_ID.into(),
            kind: AssetKind::ReazonPunctModel,
            name: "日语标点增强模型（INT8）".into(),
            version: PUNCT_REV.into(),
            size_bytes: PUNCT_FILES.iter().map(|file| file.1).sum(),
            sha256: "8e1d98532b4b490c7377d70c6a2f1c05678588433fe15f487b079143c54ff408".into(),
            terms_url: Some("https://huggingface.co/oboroge0/hayamimi-punct-ja-4class".into()),
            requires_terms_accept: false,
            status: AssetStatus::NotInstalled,
            local_path: Some(REAZON_PUNCT_ID.into()),
        },
        sources: Vec::new(),
    }
}

pub const KWS_JA: &str = "kws-ja-phoneme";
pub const KWS_ZH: &str = "kws-zh-wenetspeech";
pub const KWS_ZH_DIR: &str = "sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01";
pub const KWS_JA_REV: &str = "3d616c79a6775e8d95432074d626d3232aaf09d1";
pub(super) const JA_FILES: [ModelFile; 6] = [
    (
        "encoder-epoch-60-avg-1-chunk-16-left-64.onnx",
        12533711,
        "eb3f3db94a3fb77aed1d49fb8ac85988fcc43d620f07ee147b1799342c4b7284",
    ),
    (
        "decoder-epoch-60-avg-1-chunk-16-left-64.onnx",
        479507,
        "65c9bd816404351f125220f07eca9744dd89b53adb789cb33362aa06447a6596",
    ),
    (
        "joiner-epoch-60-avg-1-chunk-16-left-64.onnx",
        56955,
        "bbbbb09e252cba8b177d77f131a11196d862e05f7683b6e440194575d08849d1",
    ),
    (
        "tokens.txt",
        235,
        "18f07551806c882ada1eed9aff8bb1d449d8629623146940a6cee4390eb317b8",
    ),
    (
        "LICENSE",
        11358,
        "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30",
    ),
    (
        "THIRD_PARTY_NOTICES.md",
        1686,
        "966c59a448ee8c03f4b05b6f4ddc1b463d8204d5d63a06d831799921a89a0372",
    ),
];
pub const ZH_FILES: &[&str] = &[
    "decoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx",
    "decoder-epoch-12-avg-2-chunk-16-left-64.onnx",
    "decoder-epoch-99-avg-1-chunk-16-left-64.int8.onnx",
    "decoder-epoch-99-avg-1-chunk-16-left-64.onnx",
    "encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx",
    "encoder-epoch-12-avg-2-chunk-16-left-64.onnx",
    "encoder-epoch-99-avg-1-chunk-16-left-64.int8.onnx",
    "encoder-epoch-99-avg-1-chunk-16-left-64.onnx",
    "joiner-epoch-12-avg-2-chunk-16-left-64.int8.onnx",
    "joiner-epoch-12-avg-2-chunk-16-left-64.onnx",
    "joiner-epoch-99-avg-1-chunk-16-left-64.int8.onnx",
    "joiner-epoch-99-avg-1-chunk-16-left-64.onnx",
    "README.md",
    "tokens.txt",
];

fn kws_definitions() -> [AssetDefinition; 2] {
    let ja = AssetManifestItem {
        id: KWS_JA.into(),
        kind: AssetKind::KwsModel,
        name: "日语假名唤醒模型".into(),
        version: KWS_JA_REV.into(),
        size_bytes: JA_FILES.iter().map(|file| file.1).sum(),
        sha256: "4ba9386fb08e87bf11bb05e784515051ea8090e59522c65c24a5814b73313314".into(),
        terms_url: None,
        requires_terms_accept: false,
        status: AssetStatus::NotInstalled,
        local_path: Some(KWS_JA.into()),
    };
    let archive = format!("{KWS_ZH_DIR}.tar.bz2");
    let url =
        format!("https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/{archive}");
    let zh = AssetManifestItem {
        id: KWS_ZH.into(),
        name: "中文拼音唤醒模型".into(),
        version: "2024-01-01".into(),
        size_bytes: 32_654_866,
        sha256: "b2f7c89690dc8ce4c6ed6afeab7cd800c36ad1421fb6b6302b4a4b194cf7f35f".into(),
        local_path: Some(archive),
        ..ja.clone()
    };
    [
        AssetDefinition {
            manifest: ja,
            sources: Vec::new(),
        },
        AssetDefinition {
            manifest: zh,
            sources: vec![url],
        },
    ]
}

/// ASR assets managed by the desktop installer.
pub fn asr_asset_definitions() -> Vec<AssetDefinition> {
    let mut definitions = [ReazonModelVariant::Int8, ReazonModelVariant::Fp32]
        .map(reazon_definition)
        .to_vec();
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
    definitions.push(AssetDefinition {
        manifest: AssetManifestItem {
            id: "silero-vad".into(),
            kind: AssetKind::SileroVadModel,
            name: "Silero VAD 抗噪人声分段模型".into(),
            version: "5.1".into(),
            size_bytes: 1_807_522,
            sha256: "a35ebf52fd3ce5f1469b2a36158dba761bc47b973ea3382b3186ca15b1f5af28".into(),
            terms_url: None,
            requires_terms_accept: false,
            status: AssetStatus::NotInstalled,
            local_path: Some("silero_vad.onnx".into()),
        },
        sources: vec![
            "https://hf-mirror.com/csukuangfj/vad/resolve/main/silero_vad.onnx".into(),
            "https://huggingface.co/csukuangfj/vad/resolve/main/silero_vad.onnx".into(),
        ],
    });
    definitions.extend(kws_definitions());
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        definitions.push(reazon_punct_definition());
    }
    definitions
}

#[cfg(test)]
#[test]
fn reazon_manifest_matches_the_per_file_digests() {
    use sha2::{Digest, Sha256};

    let definitions = asr_asset_definitions();
    for (index, variant) in [ReazonModelVariant::Int8, ReazonModelVariant::Fp32]
        .into_iter()
        .enumerate()
    {
        let model = &definitions[index].manifest;
        assert_eq!(model.id, variant.asset_id());
        assert_eq!(model.size_bytes, [160_372_200, 614_881_553][index]);
        let mut fingerprint = Sha256::new();
        for (_, _, hash) in reazon_files(variant) {
            fingerprint.update(hex::decode(hash).unwrap());
        }
        assert_eq!(model.sha256, hex::encode(fingerprint.finalize()));
    }
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        let runtime = &definitions[2];
        assert_eq!(runtime.manifest.kind, AssetKind::SherpaOnnxRuntime);
        assert_eq!(runtime.manifest.version, SHERPA_ONNX_VERSION);
        assert_eq!(runtime.manifest.size_bytes, 19_023_935);
        assert!(runtime.sources[0].ends_with(runtime.manifest.local_path.as_deref().unwrap()));
    } else {
        assert_eq!(definitions.len(), 5);
    }
}

/// Return the built-in file catalog in download-source preference order.
///
/// Each `local_path` is the destination filename relative to the asset directory.
pub fn builtin_asset_definitions() -> Vec<AssetDefinition> {
    vec![
        super::cuda::definition(),
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "whisper-ggml-small-q5_1".into(),
                kind: AssetKind::WhisperModel,
                name: "Whisper 轻量版（small-q5_1）".into(),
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
                id: "whisper-ggml-large-v3-turbo-q5_0".into(),
                kind: AssetKind::WhisperModel,
                name: "Whisper 全量版（large-v3-turbo-q5_0）".into(),
                version: "large-v3-turbo-q5_0".into(),
                size_bytes: 574_041_195,
                sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2".into(),
                terms_url: None,
                requires_terms_accept: false,
                status: AssetStatus::NotInstalled,
                local_path: Some("ggml-large-v3-turbo-q5_0.bin".into()),
            },
            sources: vec![
                "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin"
                    .into(),
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin"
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
                id: "open-jtalk-dict".into(),
                kind: AssetKind::OpenJtalkDict,
                name: "VOICEVOX 日语读音词典（Open JTalk）".into(),
                version: "1.11".into(),
                size_bytes: 23_646_843,
                sha256: "fe6ba0e43542cef98339abdffd903e062008ea170b04e7e2a35da805902f382a".into(),
                terms_url: None,
                requires_terms_accept: false,
                status: AssetStatus::NotInstalled,
                local_path: Some("open_jtalk_dic_utf_8-1.11.tar.gz".into()),
            },
            sources: vec![
                "https://github.com/r9y9/open_jtalk/releases/download/v1.11.1/open_jtalk_dic_utf_8-1.11.tar.gz".into(),
                "https://downloads.sourceforge.net/project/open-jtalk/Dictionary/open_jtalk_dic-1.11/open_jtalk_dic_utf_8-1.11.tar.gz".into(),
            ],
        },
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "lindera-ipadic".into(),
                kind: AssetKind::LinderaDict,
                name: "Lindera IPADIC 外置词典".into(),
                version: "7.2.0".into(),
                size_bytes: 10_519_912,
                sha256: "0c022e2bfcf9c406ac0a8e0f3e6fdf00ebf57c24c6c571e868b99df484f39e71".into(),
                terms_url: None,
                requires_terms_accept: false,
                status: AssetStatus::NotInstalled,
                local_path: Some("lindera-ipadic-7.2.0.zip".into()),
            },
            sources: vec!["https://github.com/lindera/lindera/releases/download/v7.2.0/lindera-ipadic-7.2.0.zip".into()],
        },
        AssetDefinition {
            manifest: AssetManifestItem {
                id: "sudachidict-core".into(),
                kind: AssetKind::SudachiDict,
                name: "SudachiDict Core 外置词典".into(),
                version: "20261015".into(),
                size_bytes: 76_937_904,
                sha256: "5cf5cb7f1ea943a988e2fb5d285a9a8b3538861faefa7a2604c2cd18c387f503".into(),
                terms_url: Some("https://github.com/WorksApplications/SudachiDict/blob/v20261015/LICENSE-2.0.txt".into()),
                requires_terms_accept: false,
                status: AssetStatus::NotInstalled,
                local_path: Some("sudachi-dictionary-20261015-core.zip".into()),
            },
            sources: vec!["https://github.com/WorksApplications/SudachiDict/releases/download/v20261015/sudachi-dictionary-20261015-core.zip".into()],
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

#[cfg(test)]
#[test]
fn kws_manifest_matches_verified_release() {
    use sha2::{Digest, Sha256};
    let [ja, zh] = kws_definitions();
    let mut fingerprint = Sha256::new();
    let mut bytes = 0;
    for (_, size, hash) in JA_FILES {
        fingerprint.update(hex::decode(hash).unwrap());
        bytes += size;
    }
    assert_eq!(ja.manifest.size_bytes, bytes);
    assert_eq!(ja.manifest.sha256, hex::encode(fingerprint.finalize()));
    assert_eq!(zh.manifest.size_bytes, 32_654_866);
    assert_eq!(
        zh.manifest.sha256,
        "b2f7c89690dc8ce4c6ed6afeab7cd800c36ad1421fb6b6302b4a4b194cf7f35f"
    );
    for epoch in ["12-avg-2", "99-avg-1"] {
        for role in ["encoder", "decoder", "joiner"] {
            for precision in ["", ".int8"] {
                assert!(ZH_FILES.contains(
                    &format!("{role}-epoch-{epoch}-chunk-16-left-64{precision}.onnx").as_str()
                ));
            }
        }
    }
}

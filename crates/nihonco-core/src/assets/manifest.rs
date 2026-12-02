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
use crate::dto::{AssetKind, AssetManifestItem, AssetStatus};

/// Return the built-in catalog in download-source preference order.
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
                name: "VOICEVOX 0.vvm ずんだもん・四国めたん".into(),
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

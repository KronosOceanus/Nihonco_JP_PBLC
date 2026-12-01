//! Built-in assets with expected file sizes and SHA-256 digests.
//!
//! VVM metadata comes from the official 0.16.0 release. Its published digest is
//! listed at <https://github.com/VOICEVOX/voicevox_vvm/releases/expanded_assets/0.16.0>.
//! The size was verified against the official release download.
//! The voice/style table and model terms are published at
//! <https://github.com/VOICEVOX/voicevox_vvm/blob/0.16.0/README.md>.
//! `15.vvm` includes 小夜/SAYO's normal voice (style 46) and other speakers.
//! Using 小夜/SAYO audio requires credit such as `VOICEVOX:小夜/SAYO` and compliance
//! with <https://316soramegu.wixsite.com/sayo-official/guideline>.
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
                name: "VOICEVOX 15.vvm 小夜/SAYO".into(),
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

use std::fs;
use std::path::Path;

use crate::dto::{AssetKind, AssetManifestItem, AssetStatus};

use super::AssetDefinition;

pub const CUDA_PACK_ID: &str = "aivis-cuda128-pack";
pub const CUDA_PACK_DIR: &str = "aivis-cuda128";
pub const CUDA_PACK_DOWNLOAD_DIR: &str = "aivis-cuda128.download";
pub const CUDA_BIN_DIR: &str = "bin";
pub const CUDA_ORT_DIR: &str = "onnxruntime/capi";
pub const CUDA_PACK_BYTES: u64 = 1_734_482_966;

pub struct CudaWheel {
    pub filename: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub package_dir: &'static str,
    pub nvidia_bin: Option<&'static str>,
}

// The package directories come from the matching release entries in pypi.org/pypi/*/*/json.
pub const CUDA_WHEELS: [CudaWheel; 6] = [
    CudaWheel {
        filename: "nvidia_cuda_runtime_cu12-12.8.90-py3-none-win_amd64.whl",
        size: 944_318,
        sha256: "c0c6027f01505bfed6c3b21ec546f69c687689aad5f1a377554bc6ca4aa993a8",
        package_dir: "30/a5/a515b7600ad361ea14bfa13fb4d6687abf500adc270f19e89849c0590492",
        nvidia_bin: Some("nvidia/cuda_runtime/bin/"),
    },
    CudaWheel {
        filename: "nvidia_cuda_nvrtc_cu12-12.8.93-py3-none-win_amd64.whl",
        size: 73_586_838,
        sha256: "7a4b6b2904850fe78e0bd179c4b655c404d4bb799ef03ddc60804247099ae909",
        package_dir: "45/51/52a3d84baa2136cc8df15500ad731d74d3a1114d4c123e043cb608d4a32b",
        nvidia_bin: Some("nvidia/cuda_nvrtc/bin/"),
    },
    CudaWheel {
        filename: "nvidia_cufft_cu12-11.3.3.83-py3-none-win_amd64.whl",
        size: 192_216_559,
        sha256: "7a64a98ef2a7c47f905aaf8931b69a3a43f27c55530c698bb2ed7c75c0b42cb7",
        package_dir: "7d/ec/ce1629f1e478bb5ccd208986b5f9e0316a78538dd6ab1d0484f012f8e2a1",
        nvidia_bin: Some("nvidia/cufft/bin/"),
    },
    CudaWheel {
        filename: "nvidia_cublas_cu12-12.8.4.1-py3-none-win_amd64.whl",
        size: 567_544_208,
        sha256: "47e9b82132fa8d2b4944e708049229601448aaad7e6f296f630f2d1a32de35af",
        package_dir: "70/61/7d7b3c70186fb651d0fbd35b01dbfc8e755f69fd58f817f3d0f642df20c3",
        nvidia_bin: Some("nvidia/cublas/bin/"),
    },
    CudaWheel {
        filename: "nvidia_cudnn_cu12-9.10.2.21-py3-none-win_amd64.whl",
        size: 692_992_268,
        sha256: "c6288de7d63e6cf62988f0923f96dc339cea362decb1bf5b3141883392a7d65e",
        package_dir: "3d/90/0bd6e586701b3a890fd38aa71c387dab4883d619d6e5ad912ccbd05bfd67",
        nvidia_bin: Some("nvidia/cudnn/bin/"),
    },
    CudaWheel {
        filename: "onnxruntime_gpu-1.24.4-cp313-cp313-win_amd64.whl",
        size: 207_198_775,
        sha256: "6be8bf2048777c517fca33eb61e114969fa326619feaa789d8c75f24337ea762",
        package_dir: "fa/bc/35f3a37226d7a28c84b8b456f52237ccd39eb7111114bcf9ac340178e1ec",
        nvidia_bin: None,
    },
];

impl CudaWheel {
    pub fn definition(&self, prefer_mirrors: bool) -> AssetDefinition {
        let mut definition = definition();
        definition.manifest.local_path = Some(self.filename.into());
        definition.manifest.size_bytes = self.size;
        definition.manifest.sha256 = self.sha256.into();
        let mirrors = [
            "https://pypi.tuna.tsinghua.edu.cn",
            "https://mirrors.aliyun.com/pypi",
        ];
        let official = "https://files.pythonhosted.org";
        let mut hosts = mirrors.to_vec();
        hosts.insert(if prefer_mirrors { hosts.len() } else { 0 }, official);
        definition.sources = hosts
            .into_iter()
            .map(|host| format!("{host}/packages/{}/{}", self.package_dir, self.filename))
            .collect();
        definition
    }
}

pub(super) fn definition() -> AssetDefinition {
    AssetDefinition {
        manifest: AssetManifestItem {
            id: CUDA_PACK_ID.into(),
            kind: AssetKind::CudaPack,
            name: "AivisSpeech NVIDIA CUDA 12.8 加速包（仅限 NVIDIA 显卡）".into(),
            version: "12.8".into(),
            size_bytes: CUDA_PACK_BYTES,
            sha256: String::new(),
            terms_url: Some("https://docs.nvidia.com/cuda/eula/".into()),
            requires_terms_accept: true,
            status: AssetStatus::NotInstalled,
            local_path: Some(CUDA_PACK_DIR.into()),
        },
        sources: Vec::new(),
    }
}

const CUDA_DLLS: &[&str] = &[
    "cudart64_12.dll",
    "nvrtc64_120_0.dll",
    "nvrtc-builtins64_128.dll",
    "cufft64_11.dll",
    "cublas64_12.dll",
    "cublasLt64_12.dll",
    "cudnn64_9.dll",
    "cudnn_adv64_9.dll",
    "cudnn_cnn64_9.dll",
    "cudnn_engines_precompiled64_9.dll",
    "cudnn_engines_runtime_compiled64_9.dll",
    "cudnn_graph64_9.dll",
    "cudnn_heuristic64_9.dll",
    "cudnn_ops64_9.dll",
];

const ORT_FILES: &[&str] = &[
    "onnxruntime.dll",
    "onnxruntime_providers_cuda.dll",
    "onnxruntime_providers_shared.dll",
    "onnxruntime_pybind11_state.pyd",
];

pub fn cuda_missing_files(root: &Path) -> Vec<&'static str> {
    let root_ok = plain_directory(root);
    [
        (CUDA_BIN_DIR, CUDA_DLLS, root_ok),
        (
            CUDA_ORT_DIR,
            ORT_FILES,
            root_ok && plain_directory(&root.join("onnxruntime")),
        ),
    ]
    .into_iter()
    .flat_map(|(dir, names, parents_ok)| {
        let directory = root.join(dir);
        let usable = parents_ok && plain_directory(&directory);
        names.iter().copied().filter(move |name| {
            !usable
                || !fs::symlink_metadata(directory.join(name)).is_ok_and(|metadata| {
                    metadata.is_file() && metadata.len() > 0 && !is_link(&metadata)
                })
        })
    })
    .collect()
}

fn plain_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir() && !is_link(&metadata))
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_pins_six_pypi_wheels_and_mirror_order() {
        let pack = super::super::builtin_asset_definitions()
            .into_iter()
            .find(|item| item.manifest.id == CUDA_PACK_ID)
            .unwrap();
        assert_eq!(pack.manifest.kind, AssetKind::CudaPack);
        assert!(pack.manifest.requires_terms_accept);
        assert_eq!(
            pack.manifest.size_bytes,
            CUDA_WHEELS.iter().map(|wheel| wheel.size).sum::<u64>()
        );
        for wheel in CUDA_WHEELS {
            assert_eq!(hex::decode(wheel.sha256).unwrap().len(), 32);
            let mirror = wheel.definition(true);
            assert_eq!(mirror.manifest.sha256, wheel.sha256);
            assert_eq!(mirror.manifest.size_bytes, wheel.size);
            assert!(mirror.sources[0].starts_with("https://pypi.tuna.tsinghua.edu.cn/"));
            assert!(mirror.sources[1].starts_with("https://mirrors.aliyun.com/pypi/"));
            assert!(mirror.sources[2].starts_with("https://files.pythonhosted.org/"));
            assert_eq!(wheel.definition(false).sources[0], mirror.sources[2]);
            let path = format!("/packages/{}/{}", wheel.package_dir, wheel.filename);
            assert!(mirror.sources.iter().all(|source| source.ends_with(&path)));
        }
    }
}

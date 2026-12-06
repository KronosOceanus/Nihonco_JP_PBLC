use std::path::{Path, PathBuf};

use nihonco_core::assets::{self, CUDA_PACK_DIR};
use nihonco_core::dto::AivisConfig;
use nihonco_core::{CoreError, CoreResult};
use serde::Serialize;

use crate::runtime::checked_managed_removal;

use super::process;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "lowercase")]
pub(super) enum Backend {
    Cuda,
    DirectMl,
    Cpu,
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CudaStatus {
    driver_version: Option<i32>,
    driver_supported: bool,
    driver_message: String,
    pack_installed: bool,
    nvrtc_ready: bool,
    missing_files: Vec<String>,
    engine_ready: bool,
    engine_message: String,
    active_backend: Option<Backend>,
}

impl CudaStatus {
    pub(super) fn inspect(
        user_data: Option<&Path>,
        config: &AivisConfig,
        active_backend: Option<Backend>,
    ) -> Self {
        let (driver_version, driver_message) = match driver_version() {
            Ok(version) if supported_version(version) => {
                (Some(version), "驱动支持 CUDA 12.8".into())
            }
            Ok(version) => (
                Some(version),
                format!("NVIDIA 驱动报告 CUDA API {version}，请升级到支持 CUDA 12.8 的驱动"),
            ),
            Err(message) => (None, message),
        };
        let missing = assets::cuda_missing_files(&pack_path(user_data).unwrap_or_default());
        let engine = engine_directory(user_data, config);
        Self {
            driver_version,
            driver_supported: driver_version.is_some_and(supported_version),
            driver_message,
            pack_installed: missing.is_empty(),
            nvrtc_ready: !missing.iter().any(|name| name.starts_with("nvrtc")),
            missing_files: missing.into_iter().map(str::to_owned).collect(),
            engine_ready: engine.is_ok(),
            engine_message: engine.map_or_else(
                |error| error.to_string(),
                |path| format!("已找到独立 CUDA 引擎：{}", path.display()),
            ),
            active_backend,
        }
    }

    pub(super) fn check(&self) -> CoreResult<()> {
        let mut reasons = Vec::new();
        if !self.driver_supported {
            reasons.push(self.driver_message.clone());
        }
        if !self.pack_installed {
            let prefix = if self.nvrtc_ready {
                "CUDA 加速包缺少"
            } else {
                "CUDA 加速包的 NVRTC 未就绪，缺少"
            };
            reasons.push(format!("{prefix} {}", self.missing_files.join("、")));
        }
        if !self.engine_ready {
            reasons.push(self.engine_message.clone());
        }
        if reasons.is_empty() {
            Ok(())
        } else {
            Err(CoreError::Asset(reasons.join("；")))
        }
    }
}

fn supported_version(version: i32) -> bool {
    version >= 12080
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn driver_version() -> Result<i32, String> {
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    let name: Vec<u16> = "nvcuda.dll\0".encode_utf16().collect();
    // SAFETY: The file name is NUL-terminated. Restrict lookup to Windows System32.
    let library = unsafe {
        LoadLibraryExW(
            name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if library.is_null() {
        return Err("未检测到 NVIDIA CUDA 驱动".into());
    }
    // SAFETY: The library is loaded until FreeLibrary below. The driver API defines this signature.
    unsafe {
        let result = GetProcAddress(library, c"cuDriverGetVersion".as_ptr().cast()).map_or_else(
            || Err("NVIDIA 驱动缺少 CUDA 版本查询接口".into()),
            |function| {
                let get_version: unsafe extern "system" fn(*mut i32) -> i32 =
                    std::mem::transmute(function);
                let mut version = 0;
                let result = get_version(&mut version);
                if result == 0 {
                    Ok(version)
                } else {
                    Err(format!(
                        "无法读取 NVIDIA 驱动的 CUDA 版本（错误码 {result}）"
                    ))
                }
            },
        );
        FreeLibrary(library);
        result
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn driver_version() -> Result<i32, String> {
    Err("CUDA 加速仅支持 Windows x64 上的 NVIDIA 显卡".into())
}

pub(super) fn pack_path(user_data: Option<&Path>) -> CoreResult<PathBuf> {
    let user_data = user_data.ok_or_else(|| CoreError::Asset("CUDA 加速包目录不可用".into()))?;
    let path = user_data.join("assets").join(CUDA_PACK_DIR);
    checked_managed_removal(user_data, &path)?;
    Ok(path)
}

pub(super) fn engine_directory(
    user_data: Option<&Path>,
    config: &AivisConfig,
) -> CoreResult<PathBuf> {
    let path = config
        .cuda_engine_dir
        .as_deref()
        .map(Path::new)
        .ok_or_else(|| {
            CoreError::InvalidInput("请选择独立的 CUDA 兼容 AivisSpeech 引擎目录".into())
        })?;
    let path = path.canonicalize()?;
    let packaged = path.join("run.exe");
    let directml = config
        .engine_dir
        .as_deref()
        .and_then(|path| process::engine_directory(Path::new(path)).ok());
    let official = user_data.and_then(|path| path.join("aivis-engine").canonicalize().ok());
    let packaged_target = packaged.canonicalize().ok();
    if directml.as_ref().is_some_and(|directml| {
        &path == directml
            || packaged_target
                .as_ref()
                .is_some_and(|exe| exe.starts_with(directml))
    }) || official.is_some_and(|official| {
        path.starts_with(&official)
            || packaged_target
                .as_ref()
                .is_some_and(|exe| exe.starts_with(&official))
    }) {
        return Err(CoreError::InvalidInput(
            "请选择独立的 CUDA 引擎目录，官方 DirectML 目录请用于回退".into(),
        ));
    }
    let has_file = |relative: &str| {
        path.join(relative)
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
    };
    if has_file("run.exe") || (has_file("run.py") && has_file(".venv/Scripts/python.exe")) {
        Ok(path)
    } else {
        Err(CoreError::InvalidInput(format!(
            "CUDA 引擎目录需要 run.exe，或 run.py 与 .venv\\Scripts\\python.exe：{}",
            path.display()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn driver_version_requires_cuda_12_8_or_newer() {
        assert!(!supported_version(12070));
        assert!(supported_version(12080));
        assert!(supported_version(13000));
    }

    #[test]
    fn checks_both_cuda_engine_layouts_and_rejects_the_directml_directory() {
        let root = tempfile::tempdir().unwrap();
        let mut config = AivisConfig {
            cuda_engine_dir: Some(root.path().display().to_string()),
            ..Default::default()
        };
        assert!(engine_directory(None, &config).is_err());
        fs::write(root.path().join("run.py"), "fixture").unwrap();
        fs::create_dir_all(root.path().join(".venv/Scripts")).unwrap();
        fs::write(root.path().join(".venv/Scripts/python.exe"), "fixture").unwrap();
        assert!(engine_directory(None, &config).is_ok());
        fs::remove_file(root.path().join("run.py")).unwrap();
        assert!(engine_directory(None, &config).is_err());
        fs::write(root.path().join("run.exe"), "fixture").unwrap();
        assert!(engine_directory(None, &config).is_ok());
        config.engine_dir = config.cuda_engine_dir.clone();
        assert!(engine_directory(None, &config)
            .unwrap_err()
            .to_string()
            .contains("独立"));
    }
}

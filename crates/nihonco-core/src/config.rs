//! Plain-text `config.json` loading, validation, and atomic persistence.
//!
//! Track A (M1) owns the full implementation here.

use std::path::Path;

use crate::dto::AppConfig;
use crate::error::CoreResult;

pub fn load_or_default(path: &Path) -> CoreResult<AppConfig> {
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let raw = std::fs::read_to_string(path)?;
    let cfg = serde_json::from_str(&raw)?;
    Ok(cfg)
}

pub fn save(path: &Path, cfg: &AppConfig) -> CoreResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(cfg)?;
    std::fs::write(path, json)?;
    Ok(())
}

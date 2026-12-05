use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::CoreService;
use crate::assets;
use crate::data::StaticData;
use crate::dto::{AssetManifestItem, V1ImportRequest, V1ImportSummary, VoicePersonaInfo};
use crate::error::{CoreError, CoreResult};

impl CoreService {
    /// Load an injected catalog. An unsuccessful reload leaves the previous data intact.
    pub fn set_data_dir(&self, dir: PathBuf) -> CoreResult<()> {
        let data = Arc::new(StaticData::load(&dir)?);
        let mut daily = self
            .vocab_daily
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let mut patterns = self
            .pattern_daily
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        *self
            .data
            .write()
            .map_err(|err| CoreError::Config(err.to_string()))? = Some(data);
        daily.catalog_changed();
        patterns.catalog_changed();
        Ok(())
    }

    pub fn list_asset_manifest(&self) -> CoreResult<Vec<AssetManifestItem>> {
        Ok(assets::builtin_asset_definitions()
            .into_iter()
            .map(|entry| entry.manifest)
            .collect())
    }

    /// Scan the catalog in an explicit directory without downloading or changing files.
    pub fn list_asset_manifest_in(&self, dir: &Path) -> CoreResult<Vec<AssetManifestItem>> {
        assets::scan_assets(dir)
    }

    pub fn list_voice_personas(&self) -> Vec<VoicePersonaInfo> {
        assets::builtin_voice_personas()
    }

    pub fn import_v1_data(&self, req: &V1ImportRequest) -> CoreResult<V1ImportSummary> {
        let plan = crate::storage::v1_import::prepare(self.store.as_ref(), req)?;
        if req.dry_run {
            return plan.apply(self.store.as_ref(), true, |_, _| {});
        }
        let _study = self
            .vocab_daily
            .lock()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let mut memory = self
            .memory_write
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        plan.apply(self.store.as_ref(), false, |before, after| {
            memory.profile_edited(before, after, self.next_memory_revision());
        })
    }
}

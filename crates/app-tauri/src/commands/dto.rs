use std::collections::BTreeMap;

use nihonco_core::dto::WordProgress;
use specta::Type;
use tauri::ipc::{InvokeResponseBody, IpcResponse};

#[derive(Type)]
#[allow(non_snake_case)]
pub struct ScenePresetDto {
    pub id: String,
    pub titleJa: String,
    pub titleZh: String,
    pub descriptionZh: String,
    pub openingJa: String,
    pub openingZh: String,
}

#[derive(Type)]
#[specta(transparent)]
pub struct ScenePresets(pub Vec<ScenePresetDto>);

impl IpcResponse for ScenePresets {
    fn body(self) -> tauri::Result<InvokeResponseBody> {
        self.0
            .into_iter()
            .map(|scene| {
                BTreeMap::from([
                    ("id", scene.id),
                    ("titleJa", scene.titleJa),
                    ("titleZh", scene.titleZh),
                    ("descriptionZh", scene.descriptionZh),
                    ("openingJa", scene.openingJa),
                    ("openingZh", scene.openingZh),
                ])
            })
            .collect::<Vec<_>>()
            .body()
    }
}

#[derive(Type)]
pub struct WordbookPageDto {
    pub total: f64,
    pub items: Vec<WordProgress>,
}

impl IpcResponse for WordbookPageDto {
    fn body(self) -> tauri::Result<InvokeResponseBody> {
        // Tauri serializes the existing core DTOs, including their Serde field names.
        let InvokeResponseBody::Json(items) = self.items.body()? else {
            unreachable!("Tauri serializes Vec<WordProgress> as JSON");
        };
        Ok(InvokeResponseBody::Json(format!(
            r#"{{"total":{},"items":{items}}}"#,
            self.total
        )))
    }
}

#[derive(Debug, Default, Type)]
#[allow(non_snake_case)]
pub struct CacheClearSummaryDto {
    pub enrichEntries: f64,
    pub partialFiles: f64,
    pub freedBytes: f64,
}

impl IpcResponse for CacheClearSummaryDto {
    fn body(self) -> tauri::Result<InvokeResponseBody> {
        BTreeMap::from([
            ("enrichEntries", self.enrichEntries),
            ("partialFiles", self.partialFiles),
            ("freedBytes", self.freedBytes),
        ])
        .body()
    }
}

//! Domain-grouped Tauri commands exposed to `web/src/bindings.ts` via `tauri-specta`.
//!
//! Architectural rule: commands must remain thin adapters delegating business logic to
//! `nihonco_core::CoreService`.

pub(crate) mod aivis;
pub mod app;
pub mod assets;
pub mod audio;
pub mod backgrounds;
pub mod chat;
pub(crate) mod dto;
pub mod live2d;
pub mod study;
pub mod voice_clone;
pub mod voice_commands;

use nihonco_core::{ApiError, CoreError, CoreResult};
use tauri::{async_runtime::spawn_blocking, AppHandle, Manager};

use crate::AppState;

/// Run a short database mutation under the backup guard. Model calls belong before this phase.
pub(crate) async fn database_worker<T: Send + 'static>(
    app: AppHandle,
    work: impl FnOnce(&AppState) -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    Ok(spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.with_database_write(|| work(&state))
    })
    .await
    .map_err(|error| CoreError::Storage(format!("database worker failed: {error}")))??)
}

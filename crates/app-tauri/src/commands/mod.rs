//! Domain-grouped Tauri commands exposed to `web/src/bindings.ts` via `tauri-specta`.
//!
//! Architectural rule: commands must remain thin adapters delegating business logic to
//! `nihonco_core::CoreService`.

pub mod app;
pub mod assets;
pub mod audio;
pub mod chat;
pub mod study;

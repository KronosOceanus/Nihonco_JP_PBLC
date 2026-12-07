//! `nihonco-core`: 100% pure Rust, platform-agnostic business domain core.
//!
//! Architectural invariant:
//! - Zero Tauri, Windows, or desktop UI dependencies (ready for future Android target).
//! - `specta` is strictly an optional feature enabled by desktop shells for TypeScript export.

pub mod assets;
pub mod commands;
pub mod config;
pub mod data;
pub mod dto;
pub mod error;
pub mod jp;
pub mod llm;
#[doc(hidden)]
pub mod pause_comma;
pub mod service;
pub mod storage;
pub mod study;
pub mod traits;
pub mod voice_director;
pub mod wake;

#[cfg(test)]
mod test_support;

pub use error::{ApiError, CoreError, CoreResult};
pub use service::{
    CoreService, EnrichWordUpdate, MemoryExtractionKind, MemoryExtractionSnapshot,
    MemoryExtractionStart, MemoryExtractionUpdate, MemoryWorkStatus, SessionSummaryKind,
    SessionSummarySnapshot, SessionSummaryUpdate,
};

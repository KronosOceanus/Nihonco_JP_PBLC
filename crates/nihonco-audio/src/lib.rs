//! `nihonco-audio` (Track B): Local native AI inference and audio processing engines.
//!
//! Implements the platform-agnostic traits defined in `nihonco_core::traits`:
//! - `tts_voicevox`: built-in `voicevox_core` 0.16 with on-demand `.vvm` loading and idle unloading.
//! - `tts_http`: optional external VOICEVOX / AivisSpeech compatible HTTP client.
//! - `asr_whisper`: thin safe Rust FFI over official `whisper.cpp` dynamic libraries
//!   (`whisper.dll`, `ggml.dll`, `ggml-vulkan.dll`, `ggml-cpu.dll`, plus hot-pluggable `ggml-cuda.dll`).
//! - `tokenizer`: `lindera` (IPADIC) loaded strictly from an external dictionary directory
//!   (NEVER `embedded-ipadic`).
//! - `wav`: PCM16 peak normalization, 10ms fade-in/out, and 16kHz resampling.

pub mod asr_cloud;
pub mod asr_reazon;
pub mod asr_whisper;
pub mod loopback;
pub mod mic;
pub mod tokenizer;
pub mod tts_cloud;
pub mod tts_http;
pub mod tts_voicevox;
pub mod voice_clone;
pub mod wav;

pub use nihonco_core::traits::{AsrEngine, Tokenizer, TtsEngine};

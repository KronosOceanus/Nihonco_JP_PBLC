//! Thin safe Rust FFI over official `whisper.cpp` dynamic libraries
//! (`whisper.dll`, `ggml.dll`, `ggml-vulkan.dll`, `ggml-cpu.dll`, optional `ggml-cuda.dll`).
//!
//! Architectural red lines:
//! - NO default MSVC static linking.
//! - Explicitly prioritize discrete GPU and report exact active device name.
//!
//! Track B (M1) implements `nihonco_core::traits::AsrEngine` here.

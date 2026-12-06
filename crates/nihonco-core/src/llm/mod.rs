//! OpenAI-compatible LLM client, conversation/explanation prompts, turn deduplication, and memory extraction.
//!
//! Track A (M2/M3) owns the implementation here.

pub mod client;
pub(crate) mod enrich;
pub(crate) mod memory_extract;
pub(crate) mod memory_privacy;
pub(crate) mod persona_reading;
pub mod prompt;
pub mod scenes;
pub(crate) mod stream;
pub(crate) mod screen_peek;
pub(crate) mod session_summary;
pub mod turn;

#[cfg(test)]
mod tests;

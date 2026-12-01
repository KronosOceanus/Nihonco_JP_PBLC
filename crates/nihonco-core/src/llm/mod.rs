//! OpenAI-compatible LLM client, conversation/explanation prompts, turn deduplication, and memory extraction.
//!
//! Track A (M2/M3) owns the implementation here.

pub mod client;
pub mod prompt;
pub mod turn;

#[cfg(test)]
mod tests;

//! Study engine: wordbook, vocab daily (20/day), pattern daily (5/day), SRS, and drill state machines.
//!
//! Track A (M3) migrates V1 business rules here (refer to `git show v1-baseline:agent/wordbook.js` etc.).

pub mod pattern_daily;
pub mod patterns;
pub mod srs;
pub mod vocab_daily;
pub mod wordbook;

//! Japanese language rules: speech text normalization, reading helpers, example check, lang guard, lookup.
//!
//! Track A (M2) migrates V1 rules here (refer to `git show v1-baseline:agent/speech-text.js` etc.).

pub mod example_check;
pub mod lang_guard;
pub mod lookup;
pub mod mora;
pub mod reading_assist;
pub mod ruby_align;
pub mod speech_text;

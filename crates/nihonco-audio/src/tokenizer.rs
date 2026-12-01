//! `lindera` (IPADIC) Japanese morphological tokenizer & furigana aligner.
//!
//! Architectural red line:
//! - NEVER enable `embedded-ipadic`; load IPADIC dictionary from external path only.
//!
//! Track B (M1) implements `nihonco_core::traits::Tokenizer` here.

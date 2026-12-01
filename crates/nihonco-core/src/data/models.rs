use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// One row of the source vocabulary, before any de-duplication or level split.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WordEntry {
    pub level: String,
    pub ja: String,
    pub kana: String,
    pub zh: String,
    pub pos: String,
    /// Source curriculum order, including fractional ranks.
    pub order: f64,
}

/// The published split of the combined N5–N4 vocabulary level.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WordLevels {
    pub source: String,
    /// Published count; not necessarily equal to the number of distinct keys in `levels`.
    pub count: usize,
    pub levels: HashMap<String, String>,
}

/// A complete per-level grammar file, including its source metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternSet {
    pub source: String,
    pub level: String,
    pub count: usize,
    pub items: Vec<PatternEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternEntry {
    pub id: String,
    pub pattern: String,
    pub reading: String,
    pub romaji: String,
    pub level: String,
    pub meaning_zh: String,
    pub formation_zh: String,
    pub notes_zh: String,
    pub examples: Vec<PatternExample>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternExample {
    pub ja: String,
    pub zh: String,
    /// Distinguishes a missing transcription (`None`) from a supplied empty string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading: Option<String>,
}

/// One public example and usage note. User-local enrichment is not part of this dataset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnrichSeed {
    pub example: String,
    pub example_zh: String,
    pub note: String,
}

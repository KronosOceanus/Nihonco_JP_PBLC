//! Read-only, indexed JLPT vocabulary, grammar and public example assets.

mod models;

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use serde::de::DeserializeOwned;

use crate::error::{CoreError, CoreResult};

pub use models::{EnrichSeed, PatternEntry, PatternExample, PatternSet, WordEntry, WordLevels};

const COMBINED_LEVEL: &str = "N5–N4";
const PATTERN_FILES: [&str; 5] = [
    "patterns-n5.json",
    "patterns-n4.json",
    "patterns-n3.json",
    "patterns-n2.json",
    "patterns-n1.json",
];

/// A snapshot of the shipped data. `Default` creates an empty snapshot without touching disk.
#[derive(Debug, Default)]
pub struct StaticData {
    words: Vec<WordEntry>,
    words_by_ja: HashMap<String, Vec<usize>>,
    words_by_kana: HashMap<String, Vec<usize>>,
    unique_words: Vec<usize>,
    study_words: HashMap<String, Vec<usize>>,
    word_levels: WordLevels,
    pattern_sets: Vec<PatternSet>,
    patterns_by_id: HashMap<String, (usize, usize)>,
    kanji_stems: HashMap<String, String>,
    pattern_glosses: HashMap<String, String>,
    enrich_seeds: HashMap<String, EnrichSeed>,
}

impl StaticData {
    /// Load all ten shipped JSON assets from `dir`. A missing, unreadable or invalid file fails
    /// the load with its path in the error. No user-local files are read or modified.
    pub fn load(dir: &Path) -> CoreResult<Self> {
        let mut data = Self {
            words: read_json(dir, "jlpt.json")?,
            word_levels: read_json(dir, "word-levels.json")?,
            pattern_sets: PATTERN_FILES
                .into_iter()
                .map(|name| read_json(dir, name))
                .collect::<CoreResult<_>>()?,
            kanji_stems: read_json(dir, "kanji-stems.json")?,
            pattern_glosses: read_json(dir, "pattern-gloss-zh.json")?,
            enrich_seeds: read_json(dir, "enrich-cache.seed.json")?,
            ..Self::default()
        };
        data.index();
        Ok(data)
    }

    /// Vocabulary-only fallback for hosts that have not injected a data directory.
    /// Share the parsed catalog between service instances and load it only for study.
    pub(crate) fn bundled_vocab() -> CoreResult<Arc<Self>> {
        static CATALOG: OnceLock<Result<Arc<StaticData>, String>> = OnceLock::new();
        CATALOG
            .get_or_init(|| {
                let mut data = Self {
                    words: serde_json::from_str(include_str!("../../../../data/jlpt.json"))
                        .map_err(|err| format!("invalid bundled jlpt.json: {err}"))?,
                    word_levels: serde_json::from_str(include_str!(
                        "../../../../data/word-levels.json"
                    ))
                    .map_err(|err| format!("invalid bundled word-levels.json: {err}"))?,
                    ..Self::default()
                };
                data.index();
                Ok(Arc::new(data))
            })
            .clone()
            .map_err(CoreError::Asset)
    }

    /// Grammar fallback for hosts that have not injected a catalog directory.
    pub(crate) fn bundled_patterns() -> CoreResult<Arc<Self>> {
        static CATALOG: OnceLock<Result<Arc<StaticData>, String>> = OnceLock::new();
        CATALOG
            .get_or_init(|| {
                let sources = [
                    include_str!("../../../../data/patterns-n5.json"),
                    include_str!("../../../../data/patterns-n4.json"),
                    include_str!("../../../../data/patterns-n3.json"),
                    include_str!("../../../../data/patterns-n2.json"),
                    include_str!("../../../../data/patterns-n1.json"),
                ];
                let pattern_sets = sources
                    .into_iter()
                    .map(serde_json::from_str)
                    .collect::<Result<Vec<PatternSet>, _>>()
                    .map_err(|err| format!("invalid bundled patterns: {err}"))?;
                let mut data = Self {
                    pattern_sets,
                    ..Self::default()
                };
                data.index();
                Ok(Arc::new(data))
            })
            .clone()
            .map_err(CoreError::Asset)
    }

    fn index(&mut self) {
        for (i, word) in self.words.iter().enumerate() {
            let entries = self.words_by_ja.entry(word.ja.clone()).or_default();
            if entries.is_empty() {
                self.unique_words.push(i);
                self.study_words
                    .entry(word.level.clone())
                    .or_default()
                    .push(i);
                if word.level == COMBINED_LEVEL {
                    let mapped_level = self
                        .word_levels
                        .levels
                        .get(&word.ja)
                        .map_or("N4", String::as_str);
                    self.study_words
                        .entry(mapped_level.to_owned())
                        .or_default()
                        .push(i);
                }
            }
            entries.push(i);
            self.words_by_kana
                .entry(word.kana.clone())
                .or_default()
                .push(i);
        }
        for entries in self.study_words.values_mut() {
            entries.sort_by(|&a, &b| self.words[a].order.total_cmp(&self.words[b].order));
        }
        for (set, patterns) in self.pattern_sets.iter().enumerate() {
            for (row, pattern) in patterns.items.iter().enumerate() {
                self.patterns_by_id
                    .entry(pattern.id.clone())
                    .or_insert((set, row));
            }
        }
    }

    /// Every vocabulary row, including duplicate spellings and readings, in source order.
    pub fn words(&self) -> &[WordEntry] {
        &self.words
    }

    /// First source row with this exact spelling, matching the V1 curriculum dictionary.
    pub fn word_by_ja(&self, ja: &str) -> Option<&WordEntry> {
        self.words_by_ja(ja).next()
    }

    /// All rows with this exact spelling, in source order.
    pub fn words_by_ja(&self, ja: &str) -> impl ExactSizeIterator<Item = &WordEntry> + '_ {
        self.select_words(self.words_by_ja.get(ja).map_or(&[], Vec::as_slice))
    }

    /// All rows with this exact reading, in source order. No kana conversion is applied.
    pub fn words_by_kana(&self, kana: &str) -> impl ExactSizeIterator<Item = &WordEntry> + '_ {
        self.select_words(self.words_by_kana.get(kana).map_or(&[], Vec::as_slice))
    }

    /// One row per spelling: the first occurrence, keeping source order.
    pub fn unique_words(&self) -> impl ExactSizeIterator<Item = &WordEntry> + '_ {
        self.select_words(&self.unique_words)
    }

    /// The de-duplicated curriculum for the exact level, sorted by source `order` with ties
    /// retaining file order. The combined level can be queried as `N5–N4`, or split into `N5`
    /// and `N4`; rows missing a split mapping go to `N4`.
    pub fn study_words(&self, level: &str) -> impl ExactSizeIterator<Item = &WordEntry> + '_ {
        self.select_words(self.study_words.get(level).map_or(&[], Vec::as_slice))
    }

    fn select_words<'a>(
        &'a self,
        entries: &'a [usize],
    ) -> impl ExactSizeIterator<Item = &'a WordEntry> + 'a {
        entries.iter().map(move |&i| &self.words[i])
    }

    /// The explicit N5/N4 split mapping, without applying a fallback for missing entries.
    pub fn word_level(&self, ja: &str) -> Option<&str> {
        self.word_levels.levels.get(ja).map(String::as_str)
    }

    pub fn word_levels(&self) -> &WordLevels {
        &self.word_levels
    }

    /// All grammar files, in N5-to-N1 order, with their individual source metadata.
    pub fn pattern_sets(&self) -> &[PatternSet] {
        &self.pattern_sets
    }

    /// All grammar entries for a level in source order. The level is ASCII case-insensitive.
    pub fn patterns_by_level(&self, level: &str) -> &[PatternEntry] {
        self.pattern_sets
            .iter()
            .find(|set| set.level.eq_ignore_ascii_case(level))
            .map_or(&[], |set| set.items.as_slice())
    }

    /// The first grammar entry with this exact ID, searching from N5 to N1.
    pub fn pattern_by_id(&self, id: &str) -> Option<&PatternEntry> {
        let &(set, row) = self.patterns_by_id.get(id)?;
        Some(&self.pattern_sets[set].items[row])
    }

    pub fn kanji_stem(&self, stem: &str) -> Option<&str> {
        self.kanji_stems.get(stem).map(String::as_str)
    }

    pub fn kanji_stems(&self) -> &HashMap<String, String> {
        &self.kanji_stems
    }

    /// Translate a parenthesized label from the grammar data (ASCII case-insensitive).
    pub fn pattern_gloss(&self, gloss: &str) -> Option<&str> {
        if gloss.eq_ignore_ascii_case("_comment") {
            return None;
        }
        self.pattern_glosses
            .get(&gloss.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// The original gloss map, including the `_comment` metadata entry if supplied.
    pub fn pattern_glosses(&self) -> &HashMap<String, String> {
        &self.pattern_glosses
    }

    pub fn enrich_seed(&self, ja: &str) -> Option<&EnrichSeed> {
        self.enrich_seeds.get(ja)
    }

    pub fn enrich_seeds(&self) -> &HashMap<String, EnrichSeed> {
        &self.enrich_seeds
    }
}

fn read_json<T: DeserializeOwned>(dir: &Path, name: &str) -> CoreResult<T> {
    let path = dir.join(name);
    let bytes = fs::read(&path).map_err(|err| {
        io::Error::new(err.kind(), format!("cannot read {}: {err}", path.display()))
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|err| CoreError::Asset(format!("invalid JSON asset {}: {err}", path.display())))
}

#[cfg(test)]
mod tests;

use std::collections::HashSet;

use serde_json::Value;

use super::*;
use crate::test_support::TempDir;

fn assets_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data")
}

#[test]
fn real_assets_round_trip_without_dropping_fields_or_rows() {
    let dir = assets_dir();
    let data = StaticData::load(&dir).unwrap();

    let mut raw_words: Vec<Value> = read_json(&dir, "jlpt.json").unwrap();
    // The schema uses f64 for both integer and fractional ranks. Normalize the JSON number
    // representation for equality without rewriting or rounding its value.
    for row in &mut raw_words {
        row["order"] = Value::from(row["order"].as_f64().unwrap());
    }
    assert_eq!(data.words().len(), 10_169);
    assert_eq!(
        serde_json::to_value(data.words()).unwrap(),
        Value::from(raw_words)
    );

    let cases = [
        ("N5", 81, "patterns-n5.json"),
        ("N4", 98, "patterns-n4.json"),
        ("N3", 101, "patterns-n3.json"),
        ("N2", 123, "patterns-n2.json"),
        ("N1", 123, "patterns-n1.json"),
    ];
    assert_eq!(data.pattern_sets().len(), cases.len());
    for ((level, count, file), set) in cases.into_iter().zip(data.pattern_sets()) {
        let raw: Value = read_json(&dir, file).unwrap();
        assert_eq!(set.level, level);
        assert_eq!(set.count, count);
        assert_eq!(set.items.len(), count);
        assert_eq!(serde_json::to_value(set).unwrap(), raw);
        for pattern in &set.items {
            assert!(std::ptr::eq(
                data.pattern_by_id(&pattern.id).unwrap(),
                pattern
            ));
        }
    }

    let raw: Value = read_json(&dir, "word-levels.json").unwrap();
    assert_eq!(data.word_levels().count, 1_038);
    assert_eq!(data.word_levels().levels.len(), 1_022);
    assert_eq!(serde_json::to_value(data.word_levels()).unwrap(), raw);

    let raw: Value = read_json(&dir, "kanji-stems.json").unwrap();
    assert_eq!(data.kanji_stems().len(), 7_361);
    assert_eq!(serde_json::to_value(data.kanji_stems()).unwrap(), raw);

    let raw: Value = read_json(&dir, "pattern-gloss-zh.json").unwrap();
    assert_eq!(data.pattern_glosses().len(), 42);
    assert_eq!(serde_json::to_value(data.pattern_glosses()).unwrap(), raw);

    let raw: Value = read_json(&dir, "enrich-cache.seed.json").unwrap();
    assert_eq!(data.enrich_seeds().len(), 145);
    assert_eq!(serde_json::to_value(data.enrich_seeds()).unwrap(), raw);
}

#[test]
fn indexes_keep_all_matches_and_the_reference_study_order() {
    let data = StaticData::load(&assets_dir()).unwrap();
    let all_readings: Vec<_> = data
        .words_by_ja("一日")
        .map(|row| row.kana.as_str())
        .collect();
    assert_eq!(all_readings, ["いちにち", "ついたち"]);
    assert_eq!(data.word_by_ja("一日").unwrap().kana, "いちにち");

    let homophones: Vec<_> = data
        .words_by_kana("いち")
        .map(|row| row.ja.as_str())
        .collect();
    assert_eq!(homophones, ["一", "位置"]);
    assert_eq!(data.words_by_kana("イチ").len(), 0);

    let mut seen = HashSet::new();
    let first_rows = data
        .words()
        .iter()
        .filter(|&word| seen.insert(word.ja.as_str()));
    assert!(data.unique_words().eq(first_rows));
    assert_eq!(data.unique_words().len(), 10_109);

    assert_eq!(data.word_level("一"), Some("N5"));
    assert_eq!(data.word_level("二十"), None);
    assert!(data.study_words("N4").any(|word| word.ja == "二十"));
    assert_eq!(data.study_words("N5–N4").len(), 1_548);
    for (level, count) in [
        ("N5", 621),
        ("N4", 927),
        ("N3", 1_573),
        ("N2", 2_921),
        ("N1", 4_067),
    ] {
        let mut seen = HashSet::new();
        let mut reference: Vec<_> = data
            .words()
            .iter()
            .filter(|&word| seen.insert(word.ja.as_str()))
            .filter(|word| {
                if word.level == "N5–N4" {
                    data.word_level(&word.ja).unwrap_or("N4") == level
                } else {
                    word.level == level
                }
            })
            .collect();
        reference.sort_by(|a, b| a.order.total_cmp(&b.order));
        assert!(data.study_words(level).eq(reference));
        assert_eq!(data.study_words(level).len(), count);
    }
}

#[test]
fn ancillary_queries_return_unchanged_source_content() {
    let data = StaticData::load(&assets_dir()).unwrap();
    assert_eq!(data.patterns_by_level("n5")[0].id, "wa");
    let wa = data.pattern_by_id("wa").unwrap();
    assert_eq!(wa.pattern, "〜は");
    assert_eq!(wa.romaji, "wa");
    assert_eq!(
        wa.examples[0].reading.as_deref(),
        Some("わたしはがくせいです。")
    );
    assert_eq!(
        data.pattern_by_id("ka-question").unwrap().examples[0]
            .reading
            .as_deref(),
        Some("")
    );
    assert_eq!(
        data.pattern_by_id("te-kuru").unwrap().examples[2].reading,
        None
    );
    assert_eq!(data.pattern_gloss("FROM"), Some("起点"));
    assert_eq!(data.pattern_gloss("_comment"), None);
    assert_eq!(data.kanji_stem("一日"), Some("いちにち"));
    let seed = data.enrich_seed("難しい").unwrap();
    assert_eq!(seed.example, "この問題は難しすぎて、私には解けない。");
    assert_eq!(seed.example_zh, "这个问题太难了，我解不出来。");
    assert_eq!(
        seed.note,
        "否定形常用「難しくない」；口语中可说「難しいね」"
    );
}

#[test]
fn default_has_no_entries_or_matches() {
    let data = StaticData::default();
    assert!(data.words().is_empty());
    assert!(data.word_by_ja("一").is_none());
    assert_eq!(data.words_by_kana("いち").len(), 0);
    assert_eq!(data.unique_words().len(), 0);
    assert_eq!(data.study_words("N5").len(), 0);
    assert!(data.word_levels().levels.is_empty());
    assert!(data.pattern_sets().is_empty());
    assert!(data.patterns_by_level("N5").is_empty());
    assert!(data.pattern_by_id("wa").is_none());
    assert!(data.kanji_stems().is_empty());
    assert!(data.pattern_glosses().is_empty());
    assert!(data.enrich_seeds().is_empty());
    assert!(data.enrich_seed("難しい").is_none());
}

#[test]
fn missing_or_invalid_assets_report_the_offending_file() {
    let dir = TempDir::new("static-data");
    let err = StaticData::load(dir.path()).unwrap_err();
    assert!(matches!(&err, CoreError::Io(err) if err.kind() == io::ErrorKind::NotFound));
    assert!(err.to_string().contains("jlpt.json"));

    let assets = assets_dir();
    for name in PATTERN_FILES.into_iter().chain([
        "jlpt.json",
        "word-levels.json",
        "kanji-stems.json",
        "pattern-gloss-zh.json",
    ]) {
        fs::copy(assets.join(name), dir.join(name)).unwrap();
    }
    let err = StaticData::load(dir.path()).unwrap_err();
    assert!(matches!(&err, CoreError::Io(err) if err.kind() == io::ErrorKind::NotFound));
    assert!(err.to_string().contains("enrich-cache.seed.json"));

    fs::write(
        dir.join("enrich-cache.seed.json"),
        r#"{"難しい":{"example":123}}"#,
    )
    .unwrap();
    let err = StaticData::load(dir.path()).unwrap_err();
    assert!(matches!(err, CoreError::Asset(_)));
    assert!(err.to_string().contains("enrich-cache.seed.json"));
}

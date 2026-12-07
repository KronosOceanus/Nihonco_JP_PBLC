//! `lindera` (IPADIC) Japanese morphological tokenizer & kanji-aligned furigana generator.
//!
//! Architectural red line:
//! - NEVER enable `embed-ipadic` in Cargo.toml.
//! - Loads the pre-built IPADIC dictionary from an external directory on disk using `mmap`.

use std::borrow::Cow;
use std::path::Path;

use lindera::dictionary::load_dictionary;
use lindera::mode::Mode;
use lindera::segmenter::Segmenter;
use nihonco_core::dto::{RubySpan, Token};
pub use nihonco_core::jp::reading_assist::katakana_to_hiragana;
use nihonco_core::traits::{SurfaceReadingRisk, Tokenizer};
use nihonco_core::{CoreError, CoreResult};

/// Thread-safe Japanese morphological tokenizer backed by an external mmap IPADIC dictionary.
pub struct LinderaTokenizer {
    segmenter: Segmenter,
}

impl LinderaTokenizer {
    /// Loads an external `lindera-ipadic` directory (containing `dict.trie`, `metadata.json`, etc.).
    pub fn from_dir(dict_dir: impl AsRef<Path>) -> CoreResult<Self> {
        let dir = dict_dir.as_ref();
        if !dir.is_dir() {
            return Err(CoreError::Tokenizer(format!(
                "lindera IPADIC directory does not exist: {}",
                dir.display()
            )));
        }
        let dir_str = dir.to_str().ok_or_else(|| {
            CoreError::Tokenizer(format!(
                "lindera IPADIC path is not valid UTF-8: {}",
                dir.display()
            ))
        })?;
        if dir_str.starts_with("embedded://") {
            return Err(CoreError::Tokenizer(
                "embedded dictionaries are forbidden by V2 architecture; use an external IPADIC path"
                    .into(),
            ));
        }

        let dictionary = load_dictionary(dir_str).map_err(|e| {
            CoreError::Tokenizer(format!(
                "failed to load external lindera IPADIC from '{}': {e}",
                dir.display()
            ))
        })?;
        let segmenter = Segmenter::new(Mode::Normal, dictionary, None);
        Ok(Self { segmenter })
    }
}

impl Tokenizer for LinderaTokenizer {
    fn tokenize(&self, text: &str) -> CoreResult<Vec<Token>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }

        let mut raw_tokens = self
            .segmenter
            .segment(Cow::Borrowed(text))
            .map_err(|e| CoreError::Tokenizer(format!("lindera segment failed: {e}")))?;

        let mut out = Vec::with_capacity(raw_tokens.len());
        for tok in raw_tokens.iter_mut() {
            let surface = tok.surface.as_ref().to_string();
            let details = tok.details();
            let pos = details
                .first()
                .copied()
                .filter(|s| !s.is_empty() && *s != "*")
                .unwrap_or("未知語")
                .to_string();
            let base_form = details
                .get(6)
                .copied()
                .filter(|s| !s.is_empty() && *s != "*")
                .unwrap_or(surface.as_str())
                .to_string();
            let reading_raw = details
                .get(7)
                .copied()
                .filter(|s| !s.is_empty() && *s != "*")
                .unwrap_or(surface.as_str());
            let reading_kana = katakana_to_hiragana(reading_raw);

            out.push(Token {
                surface,
                base_form,
                reading_kana,
                pos,
            });
        }
        Ok(out)
    }

    fn furigana(&self, text: &str) -> CoreResult<Vec<RubySpan>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let tokens = self.tokenize(text)?;
        let mut raw_spans = Vec::with_capacity(tokens.len());
        for tok in &tokens {
            align_token_ruby(&tok.surface, &tok.reading_kana, &mut raw_spans);
        }
        Ok(merge_plain_spans(raw_spans))
    }

    fn reading_risk(&self, surface: &str) -> SurfaceReadingRisk {
        if surface.is_empty() {
            return SurfaceReadingRisk {
                dictionary_available: true,
                distinct_readings: 0,
                has_person_name: false,
            };
        }
        let dict = &self.segmenter.dictionary;
        let mut readings: Vec<String> = Vec::new();
        let mut has_person_name = false;
        for entry in dict.prefix_dictionary.find_surface_iter(surface) {
            let mut details = dict.word_details_iter(entry.word_id().id() as usize);
            let pos0 = details.next();
            let pos1 = details.next();
            let pos2 = details.next();
            if pos0 == Some("名詞") && pos1 == Some("固有名詞") && pos2 == Some("人名") {
                has_person_name = true;
            }
            // IPADIC schema details[7] is reading (after consuming 0, 1, 2 -> nth(4)).
            if let Some(raw) = details.nth(4).filter(|s| !s.is_empty() && *s != "*") {
                let hira = katakana_to_hiragana(raw);
                if !readings.iter().any(|r| r == &hira) {
                    readings.push(hira);
                }
            }
        }
        SurfaceReadingRisk {
            dictionary_available: true,
            distinct_readings: readings.len() as u32,
            has_person_name,
        }
    }
}

#[inline]
fn is_kanji(c: char) -> bool {
    let cp = c as u32;
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || c == '々'
        || c == '〆'
}

#[inline]
fn is_kana(c: char) -> bool {
    let cp = c as u32;
    (0x3041..=0x3096).contains(&cp) || (0x30A1..=0x30F6).contains(&cp) || c == 'ー'
}

fn contains_kanji(s: &str) -> bool {
    s.chars().any(is_kanji)
}

/// Aligns okurigana and prefix/interior kana against a token's hiragana reading so that
/// `<ruby>` tags attach strictly to kanji runs (e.g., `食べる` -> `食[た]` + `べる`,
/// `お買い物` -> `お` + `買[か]` + `い` + `物[もの]`, `今日` -> `今日[きょう]`).
fn align_token_ruby(surface: &str, reading_hira: &str, out: &mut Vec<RubySpan>) {
    if surface.is_empty() {
        return;
    }
    if !contains_kanji(surface) || reading_hira.is_empty() || reading_hira == surface {
        out.push(RubySpan {
            text: surface.to_string(),
            reading: None,
        });
        return;
    }

    let surf_chars: Vec<char> = surface.chars().collect();
    let surf_hira: Vec<char> = katakana_to_hiragana(surface).chars().collect();
    let read_chars: Vec<char> = katakana_to_hiragana(reading_hira).chars().collect();

    // 1. Strip matching leading kana (e.g. `お` in `お買い物`).
    let mut s_start = 0usize;
    let mut r_start = 0usize;
    while s_start < surf_chars.len()
        && r_start < read_chars.len()
        && is_kana(surf_chars[s_start])
        && surf_hira[s_start] == read_chars[r_start]
    {
        s_start += 1;
        r_start += 1;
    }

    // 2. Strip matching trailing okurigana (e.g. `べる` in `食べる`, `しい` in `新しい`).
    let mut s_end = surf_chars.len();
    let mut r_end = read_chars.len();
    while s_end > s_start
        && r_end > r_start
        && is_kana(surf_chars[s_end - 1])
        && surf_hira[s_end - 1] == read_chars[r_end - 1]
    {
        s_end -= 1;
        r_end -= 1;
    }

    if s_start > 0 {
        out.push(RubySpan {
            text: surf_chars[..s_start].iter().collect(),
            reading: None,
        });
    }

    if s_start < s_end {
        align_core_segment(
            &surf_chars[s_start..s_end],
            &surf_hira[s_start..s_end],
            &read_chars[r_start..r_end],
            out,
        );
    }

    if s_end < surf_chars.len() {
        out.push(RubySpan {
            text: surf_chars[s_end..].iter().collect(),
            reading: None,
        });
    }
}

/// Aligns a segment that starts and ends with kanji (or non-matching chars) and may contain
/// interior kana anchors (e.g. `買い物` with `かいもの`, `取り戻` with `とりもど`).
fn align_core_segment(
    surf: &[char],
    surf_hira: &[char],
    read: &[char],
    out: &mut Vec<RubySpan>,
) {
    if surf.is_empty() {
        return;
    }
    if read.is_empty() {
        out.push(RubySpan {
            text: surf.iter().collect(),
            reading: None,
        });
        return;
    }

    // Look for an interior pure-kana anchor surrounded by kanji on both sides.
    if let Some((k_start, k_end)) = find_first_interior_kana_run(surf) {
        let anchor = &surf_hira[k_start..k_end];
        // Need at least 1 reading char before anchor and 1 reading char after anchor.
        let min_r = 1usize;
        let max_r = read.len().saturating_sub(anchor.len() + 1);
        if min_r <= max_r {
            let matches: Vec<usize> = (min_r..=max_r)
                .filter(|&pos| &read[pos..pos + anchor.len()] == anchor)
                .collect();
            // Split unambiguously when there is a single match (or pick first if unambiguous left).
            if matches.len() == 1 {
                let r_pos = matches[0];
                align_core_segment(&surf[..k_start], &surf_hira[..k_start], &read[..r_pos], out);
                out.push(RubySpan {
                    text: surf[k_start..k_end].iter().collect(),
                    reading: None,
                });
                align_core_segment(
                    &surf[k_end..],
                    &surf_hira[k_end..],
                    &read[r_pos + anchor.len()..],
                    out,
                );
                return;
            }
        }
    }

    let text: String = surf.iter().collect();
    let reading: String = read.iter().collect();
    if contains_kanji(&text) && reading != text {
        out.push(RubySpan {
            text,
            reading: Some(reading),
        });
    } else {
        out.push(RubySpan {
            text,
            reading: None,
        });
    }
}

fn find_first_interior_kana_run(surf: &[char]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i < surf.len() && is_kanji(surf[i]) {
        i += 1;
    }
    if i == 0 || i >= surf.len() {
        return None;
    }
    let start = i;
    while i < surf.len() && is_kana(surf[i]) {
        i += 1;
    }
    if i > start && i < surf.len() && is_kanji(surf[i]) {
        Some((start, i))
    } else {
        None
    }
}

fn merge_plain_spans(spans: Vec<RubySpan>) -> Vec<RubySpan> {
    let mut merged: Vec<RubySpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if span.reading.is_none() {
            if let Some(last) = merged.last_mut() {
                if last.reading.is_none() {
                    last.text.push_str(&span.text);
                    continue;
                }
            }
        }
        merged.push(span);
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn dev_ipadic_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime/lindera-ipadic")
    }

    #[test]
    fn kana_classification_and_public_conversion_cover_all_scalars() {
        let all: String = (char::MIN..=char::MAX).collect();
        let expected: String = all.chars().map(|c| {
            assert!(!(is_kana(c) && is_kanji(c)), "{c:?}");
            match c {
                'ァ'..='ヶ' => char::from_u32(c as u32 - 0x60).unwrap(),
                _ => c,
            }
        }).collect();
        assert_eq!(katakana_to_hiragana(&all), expected);
        assert_eq!(katakana_to_hiragana(""), "");
        assert_eq!(katakana_to_hiragana("゠ァヶヷｶーキ\u{3099}"), "゠ぁゖヷｶーき\u{3099}");
    }

    #[test]
    fn ruby_alignment_okurigana_and_interior_kana() {
        let mut out = Vec::new();
        align_token_ruby("食べる", "たべる", &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].text, "食");
        assert_eq!(out[0].reading.as_deref(), Some("た"));
        assert_eq!(out[1].text, "べる");
        assert_eq!(out[1].reading, None);

        let mut out2 = Vec::new();
        align_token_ruby("お買い物", "おかいもの", &mut out2);
        assert_eq!(out2.len(), 4);
        assert_eq!((out2[0].text.as_str(), out2[0].reading.as_deref()), ("お", None));
        assert_eq!((out2[1].text.as_str(), out2[1].reading.as_deref()), ("買", Some("か")));
        assert_eq!((out2[2].text.as_str(), out2[2].reading.as_deref()), ("い", None));
        assert_eq!((out2[3].text.as_str(), out2[3].reading.as_deref()), ("物", Some("もの")));

        let mut out3 = Vec::new();
        align_token_ruby("今日", "きょう", &mut out3);
        assert_eq!(out3.len(), 1);
        assert_eq!((out3[0].text.as_str(), out3[0].reading.as_deref()), ("今日", Some("きょう")));
    }

    #[test]
    fn external_ipadic_tokenize_and_furigana_real() {
        let dir = dev_ipadic_dir();
        if !dir.is_dir() {
            eprintln!("skipping real lindera test: {} not present", dir.display());
            return;
        }
        let tok = LinderaTokenizer::from_dir(&dir).expect("should load external IPADIC");

        let tokens = tok
            .tokenize("今日は新しい日本語を勉強しています。")
            .expect("tokenize should succeed");
        assert!(!tokens.is_empty());

        // Check lemmatization (base_form) for inflected verb/adjective
        let has_atarashii = tokens.iter().any(|t| t.base_form == "新しい");
        assert!(has_atarashii, "expected base_form 新しい in {tokens:?}");
        let has_suru = tokens.iter().any(|t| t.base_form == "する");
        assert!(has_suru, "expected base_form する in {tokens:?}");

        let ruby = tok
            .furigana("今日は新しい日本語を食べます。")
            .expect("furigana should succeed");
        println!("Furigana spans: {ruby:?}");

        // Verify exact kanji-level alignment (not whole-word blob)
        assert!(
            ruby.iter().any(|s| s.text == "今日" && s.reading.as_deref() == Some("きょう")),
            "expected 今日[きょう] in {ruby:?}"
        );
        assert!(
            ruby.iter().any(|s| s.text == "新" && s.reading.as_deref() == Some("あたら")),
            "expected 新[あたら] in {ruby:?}"
        );
        assert!(
            ruby.iter().any(|s| s.text == "食" && s.reading.as_deref() == Some("た")),
            "expected 食[た] in {ruby:?}"
        );
        // Reconstructing plain text must be lossless!
        let reconstructed: String = ruby.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(reconstructed, "今日は新しい日本語を食べます。");
    }

    #[test]
    fn external_ipadic_reading_risk_and_cloud_speech_real() {
        let dir = dev_ipadic_dir();
        if !dir.is_dir() {
            eprintln!("skipping real lindera risk test: {} not present", dir.display());
            return;
        }
        let tok = LinderaTokenizer::from_dir(&dir).expect("should load external IPADIC");
        // Polyphonic surfaces -> >= 2 distinct readings
        for poly in ["日和", "人気", "開く", "辛い", "生物", "日本"] {
            let risk = tok.reading_risk(poly);
            assert!(risk.dictionary_available && risk.distinct_readings >= 2, "{poly}: {risk:?}");
            assert!(risk.should_spell_in_kana(poly), "{poly}");
        }
        // Single-kanji person-name surface (`栞`) -> caught by person_name + single-kanji rule
        let shiori = tok.reading_risk("栞");
        assert!(shiori.dictionary_available && shiori.has_person_name, "{shiori:?}");
        assert!(shiori.should_spell_in_kana("栞"));
        // Single-reading everyday morphemes -> stay kanji
        for safe in ["駅", "学校", "今度", "名前", "可愛い"] {
            let risk = tok.reading_risk(safe);
            assert!(risk.dictionary_available && risk.distinct_readings == 1, "{safe}: {risk:?}");
            assert!(!risk.should_spell_in_kana(safe), "{safe}: {risk:?}");
        }
        // Ordinary everyday Japanese must keep original kanji (zero over-rewrite on 見え/箱/花/話/辛い).
        for everyday in [
            "ん? 別に沈んでるようには見えないよ。普通にのんびりしてる感じ。",
            "「べつに沈んでるようには見えない」だよ。はい、言ったよ。",
            "私にはわからない",
            "今日の天気の話？",
            "箱の中に入ってるよ。",
            "花はどこに飾ろうか。",
            "そこから海は見える？",
            "このカレーは辛いよ。",
        ] {
            let ruby = tok.furigana(everyday).unwrap();
            let cloud = nihonco_core::jp::reading_assist::build_cloud_speech_text_for_persona(
                everyday,
                &ruby,
                &tok,
                &nihonco_core::dto::PersonaConfig::default(),
            );
            assert_eq!(cloud, everyday, "everyday sentence over-rewritten: {everyday}");
        }
        // Explicit LLM Light hint (`辛い → からい`) still overrides baseline (`つらい`) cleanly.
        let curry = "このカレーは辛いよ。";
        let hint = nihonco_core::jp::reading_assist::ReadingHint::new("辛い", "からい").unwrap();
        let curry_ruby = nihonco_core::jp::reading_assist::apply_reading_hints_to_ruby(
            tok.furigana(curry).unwrap(),
            std::slice::from_ref(&hint),
        );
        assert_eq!(
            nihonco_core::jp::reading_assist::build_cloud_speech_text_with_evidence(
                curry,
                &curry_ruby,
                &tok,
                &nihonco_core::dto::PersonaConfig::default(),
                nihonco_core::jp::reading_assist::CloudReadingEvidence {
                    light_hints: &[hint],
                    explicit_full_ruby: None,
                },
            ),
            "このカレーはからいよ。"
        );
        // Configured persona names (`日和` -> `ひより`) are still normalized cleanly.
        let persona = nihonco_core::dto::PersonaConfig {
            name: "日和".into(),
            reading_kana: "ひより".into(),
            ..Default::default()
        };
        let greet = "わたしは日和だよ。";
        let greet_ruby = tok.furigana(greet).unwrap();
        assert_eq!(
            nihonco_core::jp::reading_assist::build_cloud_speech_text_for_persona(
                greet,
                &greet_ruby,
                &tok,
                &persona,
            ),
            "わたしはひよりだよ。"
        );
    }
}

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
use nihonco_core::pause_comma::SyntaxBoundary;
use nihonco_core::traits::{SurfaceReadingRisk, Tokenizer};

use crate::pause_syntax::{self, Morpheme};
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

    fn pause_morphemes(&self, text: &str) -> Vec<Morpheme> {
        let Ok(mut tokens) = self.segmenter.segment(Cow::Borrowed(text)) else {
            return Vec::new();
        };
        let mut end = 0;
        let mut syntax = Vec::with_capacity(tokens.len());
        for token in &mut tokens {
            let span = token.byte_start..token.byte_end;
            if span.is_empty() || span.start != end || text.get(span.clone()) != Some(token.surface.as_ref()) {
                return Vec::new();
            }
            end = span.end;
            let oov = token.word_id.is_unknown();
            let role = pause_syntax::role(&token.details(), oov);
            syntax.push(Morpheme { span, role });
        }
        if end != text.len() {
            return Vec::new();
        }
        syntax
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
        Ok(nihonco_core::jp::ruby_align::align_tokens_to_ruby(&tokens))
    }

    fn pause_comma_boundaries(&self, text: &str) -> Vec<SyntaxBoundary> {
        pause_syntax::boundaries(text, &self.pause_morphemes(text))
    }

    fn pause_comma_model_boundaries(&self, text: &str, proposals: &[usize]) -> Vec<SyntaxBoundary> {
        pause_syntax::model_boundaries(text, &self.pause_morphemes(text), proposals)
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

#[cfg(test)]
#[inline]
fn is_kanji(c: char) -> bool {
    let cp = c as u32;
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || c == '々'
        || c == '〆'
}

#[cfg(test)]
#[inline]
fn is_kana(c: char) -> bool {
    let cp = c as u32;
    (0x3041..=0x3096).contains(&cp) || (0x30A1..=0x30F6).contains(&cp) || c == 'ー'
}

#[cfg(test)]
fn align_token_ruby_dp(surface: &str, reading_hira: &str, out: &mut Vec<RubySpan>) {
    out.extend(nihonco_core::jp::ruby_align::split_pieces(
        surface,
        reading_hira,
    ));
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
        let expected: String = all
            .chars()
            .map(|c| {
                assert!(!(is_kana(c) && is_kanji(c)), "{c:?}");
                match c {
                    'ァ'..='ヶ' => char::from_u32(c as u32 - 0x60).unwrap(),
                    _ => c,
                }
            })
            .collect();
        assert_eq!(katakana_to_hiragana(&all), expected);
        assert_eq!(katakana_to_hiragana(""), "");
        assert_eq!(
            katakana_to_hiragana("゠ァヶヷｶーキ\u{3099}"),
            "゠ぁゖヷｶーき\u{3099}"
        );
    }

    #[test]
    fn ruby_alignment_okurigana_and_interior_kana() {
        let mut out = Vec::new();
        align_token_ruby_dp("食べる", "たべる", &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].text, "食");
        assert_eq!(out[0].reading.as_deref(), Some("た"));
        assert_eq!(out[1].text, "べる");
        assert_eq!(out[1].reading, None);

        let mut out2 = Vec::new();
        align_token_ruby_dp("お買い物", "おかいもの", &mut out2);
        assert_eq!(out2.len(), 4);
        assert_eq!(
            (out2[0].text.as_str(), out2[0].reading.as_deref()),
            ("お", None)
        );
        assert_eq!(
            (out2[1].text.as_str(), out2[1].reading.as_deref()),
            ("買", Some("か"))
        );
        assert_eq!(
            (out2[2].text.as_str(), out2[2].reading.as_deref()),
            ("い", None)
        );
        assert_eq!(
            (out2[3].text.as_str(), out2[3].reading.as_deref()),
            ("物", Some("もの"))
        );

        let mut out3 = Vec::new();
        align_token_ruby_dp("今日", "きょう", &mut out3);
        assert_eq!(out3.len(), 1);
        assert_eq!(
            (out3[0].text.as_str(), out3[0].reading.as_deref()),
            ("今日", Some("きょう"))
        );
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
            ruby.iter()
                .any(|s| s.text == "今日" && s.reading.as_deref() == Some("きょう")),
            "expected 今日[きょう] in {ruby:?}"
        );
        assert!(
            ruby.iter()
                .any(|s| s.text == "新" && s.reading.as_deref() == Some("あたら")),
            "expected 新[あたら] in {ruby:?}"
        );
        assert!(
            ruby.iter()
                .any(|s| s.text == "食" && s.reading.as_deref() == Some("た")),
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
            eprintln!(
                "skipping real lindera risk test: {} not present",
                dir.display()
            );
            return;
        }
        let tok = LinderaTokenizer::from_dir(&dir).expect("should load external IPADIC");
        // Polyphonic surfaces -> >= 2 distinct readings
        for poly in ["日和", "人気", "開く", "辛い", "生物", "日本"] {
            let risk = tok.reading_risk(poly);
            assert!(
                risk.dictionary_available && risk.distinct_readings >= 2,
                "{poly}: {risk:?}"
            );
            assert!(risk.should_spell_in_kana(poly), "{poly}");
        }
        // Single-kanji person-name surface (`栞`) -> caught by person_name + single-kanji rule
        let shiori = tok.reading_risk("栞");
        assert!(
            shiori.dictionary_available && shiori.has_person_name,
            "{shiori:?}"
        );
        assert!(shiori.should_spell_in_kana("栞"));
        // Single-reading everyday morphemes -> stay kanji
        for safe in ["駅", "学校", "今度", "名前", "可愛い"] {
            let risk = tok.reading_risk(safe);
            assert!(
                risk.dictionary_available && risk.distinct_readings == 1,
                "{safe}: {risk:?}"
            );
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
            assert_eq!(
                cloud, everyday,
                "everyday sentence over-rewritten: {everyday}"
            );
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

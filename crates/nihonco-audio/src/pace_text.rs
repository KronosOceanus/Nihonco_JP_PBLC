use std::ops::Range;

use nihonco_core::dto::RubySpan;
use nihonco_core::jp::{mora, reading_assist::ruby_for_excerpt};
use nihonco_core::traits::Tokenizer;

pub(crate) struct Phrases {
    pub ranges: Vec<Range<usize>>,
    pub mora: Vec<Option<usize>>,
    pub allow_pause_split: bool,
}

impl Phrases {
    pub fn new(
        text: &str,
        ruby: Option<&[RubySpan]>,
        tokenizer: Option<&dyn Tokenizer>,
        timed: bool,
    ) -> Self {
        let mut ranges = Vec::new();
        let mut start = 0;
        for (i, ch) in text.char_indices() {
            if "、，,。．.!！?？\n".contains(ch) {
                if let Some(range) = spoken_range(text, start..i) {
                    ranges.push(range);
                }
                start = i + ch.len_utf8();
            }
        }
        if let Some(range) = spoken_range(text, start..text.len()) {
            ranges.push(range);
        }
        // For WAV-only alignment, allow one comma and any closing punctuation after the tail.
        let allow_pause_split = if let [left, right] = &ranges[..] {
            let mut commas = text.match_indices(['、', ',', '，']);
            commas.next().is_some_and(|(offset, comma)| {
                (left.end..right.start).contains(&offset)
                    && text[left.end..right.start].chars().all(|ch| {
                        comma.contains(ch) || ch.is_whitespace() || "」』）)「『（(".contains(ch)
                    })
            }) && commas.next().is_none()
        } else {
            false
        };

        let aligned = ruby.and_then(|spans| align_ruby(text, spans));
        let count_phrase = |range: &Range<usize>| {
            let phrase = &text[range.clone()];
            // Already spoken in kana. Measure those sounds even where the upstream rewriting used ruby.
            if let Some(count) = mora::count(phrase) {
                return Some(count);
            }
            if let Some(aligned) = aligned.as_deref() {
                return count_with_ruby(phrase, range, aligned, tokenizer);
            }
            let excerpt = ruby.and_then(|spans| ruby_for_excerpt(spans, phrase));
            let excerpt_bounds = excerpt
                .as_deref()
                .and_then(|spans| align_ruby(phrase, spans));
            count_with_ruby(
                phrase,
                &(0..phrase.len()),
                excerpt_bounds.as_deref().unwrap_or(&[]),
                tokenizer,
            )
        };

        // Long unpunctuated sentences can still have a safe boundary after a conjunction particle.
        if timed && ranges.len() == 1 {
            if let Some(tokenizer) = tokenizer {
                let range = ranges[0].clone();
                if let Ok(tokens) = tokenizer.tokenize(&text[range.clone()]) {
                    let mut candidate_start = range.start;
                    let mut cursor = range.start;
                    let mut groups = Vec::new();
                    for token in tokens {
                        cursor = skip_whitespace(text, cursor);
                        if !text[cursor..range.end].starts_with(&token.surface) {
                            groups.clear();
                            break;
                        }
                        cursor += token.surface.len();
                        if token.pos == "助詞"
                            && matches!(
                                token.surface.as_str(),
                                "から" | "ので" | "けれど" | "けれども" | "ながら" | "のに"
                            )
                            && count_phrase(&(candidate_start..cursor))
                                .is_some_and(|count| count >= 12)
                            && count_phrase(&(cursor..range.end)).is_some_and(|count| count >= 12)
                        {
                            groups.push(candidate_start..cursor);
                            candidate_start = cursor;
                        }
                    }
                    if !groups.is_empty() && text[cursor..range.end].trim().is_empty() {
                        groups.extend(spoken_range(text, candidate_start..range.end));
                        ranges = groups;
                    }
                }
            }
        }
        let mora = ranges.iter().map(count_phrase).collect();
        Self {
            ranges,
            mora,
            allow_pause_split,
        }
    }
}

fn spoken_range(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    let mut spoken = text[range.clone()]
        .char_indices()
        .filter(|&(_, ch)| !mora::is_reading_separator(ch));
    let (first, ch) = spoken.next()?;
    let (last, ch) = spoken.next_back().unwrap_or((first, ch));
    Some(range.start + first..range.start + last + ch.len_utf8())
}

fn skip_whitespace(text: &str, start: usize) -> usize {
    text.len() - text[start..].trim_start().len()
}

fn align_ruby<'a>(text: &str, ruby: &'a [RubySpan]) -> Option<Vec<(Range<usize>, &'a str)>> {
    let mut offset = 0;
    let mut readings = Vec::new();
    for span in ruby {
        if !text[offset..].starts_with(&span.text) {
            offset = skip_whitespace(text, offset);
        }
        if text[offset..].starts_with(&span.text) {
            let end = offset + span.text.len();
            if let Some(reading) = span
                .reading
                .as_deref()
                .filter(|reading| !reading.is_empty())
            {
                readings.push((offset..end, reading));
            }
            offset = end;
        } else {
            // Some spans were already rendered as their committed reading before this request.
            let kana = span
                .reading
                .as_deref()
                .filter(|s| !s.is_empty() && mora::count(s).is_some())?;
            if !text[offset..].starts_with(kana) {
                return None;
            }
            offset += kana.len();
        }
    }
    text[offset..].trim().is_empty().then_some(readings)
}

fn count_with_ruby(
    phrase: &str,
    range: &Range<usize>,
    reads: &[(Range<usize>, &str)],
    tokenizer: Option<&dyn Tokenizer>,
) -> Option<usize> {
    let mut reading = String::new();
    let mut cursor = 0;
    for (bounds, kana) in reads
        .iter()
        .filter(|(bounds, _)| bounds.end > range.start && bounds.start < range.end)
    {
        if bounds.start < range.start || bounds.end > range.end {
            return None;
        }
        let start = bounds.start - range.start;
        append_reading(&phrase[cursor..start], tokenizer, &mut reading)?;
        reading.push_str(kana);
        cursor = bounds.end - range.start;
    }
    append_reading(&phrase[cursor..], tokenizer, &mut reading)?;
    mora::count(&reading)
}

fn append_reading(text: &str, tokenizer: Option<&dyn Tokenizer>, out: &mut String) -> Option<()> {
    if mora::count(text).is_some() {
        out.push_str(text);
        return Some(());
    }
    let tokenizer = tokenizer?;
    let mut cursor = 0;
    for token in tokenizer.tokenize(text).ok()? {
        let start = skip_whitespace(text, cursor);
        if token.surface.is_empty() || !text[start..].starts_with(&token.surface) {
            return None;
        }
        out.push_str(&text[cursor..start]);
        cursor = start + token.surface.len();
        if mora::count(&token.surface).is_some() {
            out.push_str(&token.surface);
        } else {
            if token.surface.chars().any(|ch| {
                ch.is_ascii_alphanumeric()
                    || ('Ａ'..='Ｚ').contains(&ch)
                    || ('ａ'..='ｚ').contains(&ch)
                    || ch.is_numeric()
            }) {
                return None;
            }
            let risk = tokenizer.reading_risk(&token.surface);
            if risk.dictionary_available && (risk.distinct_readings != 1 || risk.has_person_name) {
                return None;
            }
            let _ = mora::count(&token.reading_kana).filter(|&count| count > 0)?;
            out.push_str(&token.reading_kana);
        }
    }
    if !text[cursor..].trim().is_empty() {
        return None;
    }
    out.push_str(&text[cursor..]);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use nihonco_core::dto::Token;
    use nihonco_core::traits::SurfaceReadingRisk;
    use nihonco_core::CoreResult;

    struct ReadingFixture;

    impl Tokenizer for ReadingFixture {
        fn tokenize(&self, text: &str) -> CoreResult<Vec<Token>> {
            Ok(vec![Token {
                surface: text.into(),
                base_form: text.into(),
                reading_kana: match text {
                    "新聞" => "しんぶん",
                    "佐藤" => "さとう",
                    "１２日" => "じゅうににち",
                    "AI" => "えーあい",
                    _ => "",
                }
                .into(),
                pos: "名詞".into(),
            }])
        }

        fn furigana(&self, _: &str) -> CoreResult<Vec<RubySpan>> {
            Ok(Vec::new())
        }

        fn reading_risk(&self, text: &str) -> SurfaceReadingRisk {
            SurfaceReadingRisk {
                dictionary_available: true,
                distinct_readings: u32::from(matches!(text, "新聞" | "佐藤")),
                has_person_name: text == "佐藤",
            }
        }
    }

    #[test]
    fn unannotated_text_uses_dictionary_readings_and_exempts_uncertain_words() {
        let phrases = Phrases::new(
            "新聞、AI、佐藤、１２日、未登録。",
            None,
            Some(&ReadingFixture),
            false,
        );
        assert_eq!(phrases.mora, [Some(4), None, None, None, None]);
    }

    #[test]
    fn reads_ruby_by_position_even_after_an_earlier_kana_rewrite() {
        let ruby = [
            RubySpan {
                text: "日和".into(),
                reading: Some("ひより".into()),
            },
            RubySpan {
                text: "、".into(),
                reading: None,
            },
            RubySpan {
                text: "日本語".into(),
                reading: Some("にほんご".into()),
            },
            RubySpan {
                text: "。".into(),
                reading: None,
            },
        ];
        let phrases = Phrases::new("ひより、日本語。", Some(&ruby), None, true);
        assert_eq!(phrases.mora, [Some(3), Some(4)]);
        assert!(phrases.allow_pause_split);
        assert_eq!(
            Phrases::new("AI、しんぶん。", None, None, false).mora,
            [None, Some(4)]
        );
        assert!(!Phrases::new("きょう。しんぶん。", None, None, false).allow_pause_split);
    }
}

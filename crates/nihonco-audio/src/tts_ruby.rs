use nihonco_core::dto::{RubySpan, TtsRequest};
use nihonco_core::jp::reading_assist::ruby_for_excerpt;
use nihonco_core::CoreResult;

fn normalize_voicevox_kana(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_vowel: Option<char> = None;
    for ch in raw.chars() {
        let cp = ch as u32;
        let hira = if (0x30A1..=0x30F6).contains(&cp) {
            char::from_u32(cp - 0x60).unwrap_or(ch)
        } else {
            ch
        };
        let mapped = match hira {
            'ぁ'..='ゖ' => match hira {
                'ぢ' => 'じ',
                'づ' => 'ず',
                'を' => 'お',
                other => other,
            },
            'ー' => match prev_vowel {
                Some(v) => v,
                None => continue,
            },
            _ => continue,
        };
        out.push(mapped);
        if let Some(v) = kana_vowel(mapped) {
            prev_vowel = Some(v);
        }
    }
    out
}

fn kana_vowel(ch: char) -> Option<char> {
    match ch {
        'あ' | 'か' | 'が' | 'さ' | 'ざ' | 'た' | 'だ' | 'な' | 'は' | 'ば' | 'ぱ' | 'ま'
        | 'や' | 'ら' | 'わ' | 'ぁ' | 'ゃ' => Some('あ'),
        'い' | 'き' | 'ぎ' | 'し' | 'じ' | 'ち' | 'に' | 'ひ' | 'び' | 'ぴ' | 'み' | 'り'
        | 'ぃ' => Some('い'),
        'う' | 'く' | 'ぐ' | 'す' | 'ず' | 'つ' | 'ぬ' | 'ふ' | 'ぶ' | 'ぷ' | 'む' | 'ゆ'
        | 'る' | 'ぅ' | 'ゅ' => Some('う'),
        'え' | 'け' | 'げ' | 'せ' | 'ぜ' | 'て' | 'で' | 'ね' | 'へ' | 'べ' | 'ぺ' | 'め'
        | 'れ' | 'ぇ' => Some('え'),
        'お' | 'こ' | 'ご' | 'そ' | 'ぞ' | 'と' | 'ど' | 'の' | 'ほ' | 'ぼ' | 'ぽ' | 'も'
        | 'よ' | 'ろ' | 'ぉ' | 'ょ' => Some('お'),
        _ => None,
    }
}

fn particle(c: char) -> char {
    match c {
        'は' => 'わ',
        'へ' => 'え',
        _ => c,
    }
}

fn matches(actual: &[char], expected: &[char], plain: bool) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(&a, &e)| a == e || plain && particle(a) == particle(e))
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Reading {
    Correct,
    Divergent,
    ParticleMisread,
}

struct Alignment {
    readings: Vec<Reading>,
}

impl Alignment {
    fn new(spans: &[RubySpan], kana: &str) -> Self {
        let actual: Vec<char> = normalize_voicevox_kana(kana).chars().collect();
        let expected: Vec<Vec<char>> = spans
            .iter()
            .map(|span| {
                normalize_voicevox_kana(span.reading.as_ref().unwrap_or(&span.text))
                    .chars()
                    .collect()
            })
            .collect();
        let mut cursor = 0;
        let mut readings = Vec::with_capacity(spans.len());
        for (i, span) in spans.iter().enumerate() {
            let norm = &expected[i];
            let rest = &actual[cursor..];
            let plain = span.reading.is_none();
            let segment = rest.get(..norm.len());
            if segment.is_some_and(|s| matches(s, norm, plain)) {
                readings.push(Reading::Correct);
                cursor += norm.len();
                continue;
            }
            let h_misread = segment.is_some_and(|s| {
                s.iter()
                    .zip(norm)
                    .all(|(&a, &e)| a == e || matches!((e, a), ('は', 'わ') | ('へ', 'え')))
            });
            readings.push(if h_misread {
                Reading::ParticleMisread
            } else {
                Reading::Divergent
            });
            // Re-anchor at the following span if the engine changed this word's mora count.
            let next = expected
                .iter()
                .enumerate()
                .skip(i + 1)
                .find(|(_, n)| !n.is_empty());
            let consumed = next
                .and_then(|(j, n)| {
                    rest.windows(n.len())
                        .enumerate()
                        .take(norm.len() + 7)
                        .filter(|(_, s)| matches(s, n, spans[j].reading.is_none()))
                        .min_by_key(|(offset, _)| offset.abs_diff(norm.len()))
                        .map(|(offset, _)| offset)
                })
                .unwrap_or(norm.len().min(rest.len()));
            cursor += consumed;
        }
        Self { readings }
    }

    fn patched_text(&self, spans: &[RubySpan], retry: Option<&Alignment>) -> String {
        let mut out = String::new();
        for (i, span) in spans.iter().enumerate() {
            if let Some(reading) = span
                .reading
                .as_ref()
                .filter(|_| self.readings[i] != Reading::Correct)
            {
                if retry.is_some_and(|a| a.readings[i] == Reading::ParticleMisread) {
                    out.extend(reading.chars().map(|c| {
                        if ('ぁ'..='ゖ').contains(&c) {
                            char::from_u32(c as u32 + 0x60).unwrap()
                        } else {
                            c
                        }
                    }));
                } else {
                    out.push_str(reading);
                }
            } else {
                out.push_str(&span.text);
            }
        }
        out
    }
}

fn query_kana(query: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(query).ok()?;
    // Some HTTP engines return the original text in kana. Moras describe the actual synthesis.
    if let Some(phrases) = value["accent_phrases"]
        .as_array()
        .or_else(|| value["accentPhrases"].as_array())
    {
        let moras: Option<String> = phrases
            .iter()
            .map(|phrase| {
                phrase["moras"]
                    .as_array()?
                    .iter()
                    .map(|mora| mora["text"].as_str())
                    .collect::<Option<String>>()
            })
            .collect();
        if let Some(moras) = moras.filter(|s| !s.is_empty()) {
            return Some(moras);
        }
    }
    value["kana"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(crate) fn align_audio_query_with_ruby(
    req: &TtsRequest,
    initial: String,
    mut query: impl FnMut(&str) -> CoreResult<String>,
) -> String {
    let Some(spans) = req
        .expected_ruby
        .as_deref()
        .and_then(|s| ruby_for_excerpt(s, &req.text))
    else {
        return initial;
    };
    let Some(kana) = query_kana(&initial) else {
        return initial;
    };
    let first = Alignment::new(&spans, &kana);
    let patched = first.patched_text(&spans, None);
    if patched.trim() == req.text.trim() || normalize_voicevox_kana(&kana).is_empty() {
        return initial;
    }
    let Ok(retry) = query(&patched) else {
        return initial;
    };
    if let Some(kana) = query_kana(&retry) {
        let second = Alignment::new(&spans, &kana);
        let katakana = first.patched_text(&spans, Some(&second));
        if katakana != patched {
            return query(&katakana).unwrap_or(retry);
        }
    }
    retry
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn surgical_ruby_patch_fixes_openjtalk_misreads_and_keeps_valid_kanji() {
        let spans = vec![
            RubySpan {
                text: "「".into(),
                reading: None,
            },
            RubySpan {
                text: "人気".into(),
                reading: Some("にんき".into()),
            },
            RubySpan {
                text: "」はふつう「にんき」。でも「".into(),
                reading: None,
            },
            RubySpan {
                text: "人".into(),
                reading: Some("ひと".into()),
            },
            RubySpan {
                text: "がいない」って".into(),
                reading: None,
            },
            RubySpan {
                text: "意味".into(),
                reading: Some("いみ".into()),
            },
            RubySpan {
                text: "の「".into(),
                reading: None,
            },
            RubySpan {
                text: "人気".into(),
                reading: Some("ひとけ".into()),
            },
            RubySpan {
                text: "がない」は「ひとけがない」って".into(),
                reading: None,
            },
            RubySpan {
                text: "読".into(),
                reading: Some("よ".into()),
            },
            RubySpan {
                text: "むよ。".into(),
                reading: None,
            },
        ];
        // Actual OpenJTalk misread reproduced from user screenshot:
        // `人がいない` -> `ジンガイナイ`, second `人気がない` -> `ニンキガナイ`
        let openjtalk_kana =
            "ニンキ'、ワ'/_フツウ'、ニ'ンキ、デ'モ、ジンガイ'/ナ'イ、ッテ'/イ'ミノ、ニンキガ'/ナ'イ、ワ'、_ヒトケガ'/ナ'イ、ッテ'/ヨ'ムヨ";
        let alignment = Alignment::new(&spans, openjtalk_kana);
        let patched = alignment.patched_text(&spans, None);
        // 1st 人気 (にんき), 意味, 読 stay kanji for native pitch accent;
        // misread 人 (ひと) and 2nd 人気 (ひとけ) are surgically replaced with kana!
        assert!(patched.contains("「人気」はふつう"), "patched={patched}");
        assert!(patched.contains("「ひとがいない」"), "patched={patched}");
        assert!(patched.contains("意味の"), "patched={patched}");
        assert!(patched.contains("「ひとけがない」は"), "patched={patched}");
        assert!(patched.contains("読むよ"), "patched={patched}");
    }

    #[test]
    fn ruby_alignment_corrects_kanji_without_rewriting_particles() {
        let cases = [
            (
                "なんでもない話",
                vec![("なんでもない", None), ("話", Some("はなし"))],
                "ナンデモナイワナシ",
                "ナンデモナイハナシ",
            ),
            (
                "今の話",
                vec![("今", Some("いま")), ("の", None), ("話", Some("はなし"))],
                "イマノワナシ",
                "イマノハナシ",
            ),
            (
                "今はなし",
                vec![("今", Some("いま")), ("はなし", None)],
                "イマワナシ",
                "イマワナシ",
            ),
            (
                "これは話にならない",
                vec![
                    ("これは", None),
                    ("話", Some("はなし")),
                    ("にならない", None),
                ],
                "コレワワナシニナラナイ",
                "コレワハナシニナラナイ",
            ),
        ];
        for (text, values, initial_kana, expected_kana) in cases {
            let spans = values
                .into_iter()
                .map(|(text, reading)| RubySpan {
                    text: text.into(),
                    reading: reading.map(str::to_owned),
                })
                .collect::<Vec<_>>();
            let req = TtsRequest {
                text: text.into(),
                expected_ruby: Some(spans),
                ..serde_json::from_value(serde_json::json!({"text":text,"speakerId":0})).unwrap()
            };
            let initial = serde_json::json!({"kana":initial_kana}).to_string();
            let corrected = serde_json::json!({"kana":expected_kana}).to_string();
            for persistent in [false, true] {
                let mut queries = Vec::new();
                let aligned = align_audio_query_with_ruby(&req, initial.clone(), |query| {
                    queries.push(query.to_owned());
                    if query == text.replace("話", "ハナシ") || !persistent {
                        Ok(corrected.clone())
                    } else {
                        Ok(initial.clone())
                    }
                });
                assert_eq!(
                    query_kana(&aligned).as_deref(),
                    Some(expected_kana),
                    "{text}"
                );
                let mut expected = Vec::new();
                if text.contains('話') {
                    expected.push(text.replace("話", "はなし"));
                    if persistent {
                        expected.push(text.replace("話", "ハナシ"));
                    }
                }
                assert_eq!(queries, expected);
            }
        }
    }
    #[test]
    fn sentence_ruby_never_replaces_the_query_with_the_full_reply() {
        let spans = vec![
            RubySpan {
                text: "五月".into(),
                reading: Some("ごがつ".into()),
            },
            RubySpan {
                text: "です。".into(),
                reading: None,
            },
            RubySpan {
                text: "図書館".into(),
                reading: Some("としょかん".into()),
            },
            RubySpan {
                text: "へ行きます。".into(),
                reading: None,
            },
        ];
        let sentence = ruby_for_excerpt(&spans, "五月です。").unwrap();
        assert_eq!(
            sentence
                .iter()
                .map(|s| s.reading.as_ref().unwrap_or(&s.text).as_str())
                .collect::<String>(),
            "ごがつです。"
        );
        assert!(ruby_for_excerpt(&spans, "月です。").is_none());
        assert!(ruby_for_excerpt(&spans, "違う文。").is_none());
    }
}

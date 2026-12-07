//! Shared surface-to-reading alignment, numeral/counter merging, and invariant enforcement
//! for both IPADIC and Sudachi tokenizers as well as reading-assist paths.
use crate::dto::{RubySpan, Token};

type Alignment = Vec<(usize, usize, usize, usize)>;
type Memo = Vec<Vec<Option<Option<Alignment>>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Kanji,
    Kana,
    Other,
}
fn class(c: char) -> Class {
    let n = c as u32;
    if (0x4e00..=0x9fff).contains(&n)
        || (0x3400..=0x4dbf).contains(&n)
        || (0xf900..=0xfaff).contains(&n)
        || c == '々'
        || c == '〆'
        || c.is_ascii_digit()
        || ('０'..='９').contains(&c)
    {
        Class::Kanji
    } else if (0x3041..=0x3096).contains(&n) || (0x30a1..=0x30f6).contains(&n) || c == 'ー' {
        Class::Kana
    } else {
        Class::Other
    }
}
fn hira(c: char) -> char {
    if ('ァ'..='ヶ').contains(&c) {
        char::from_u32(c as u32 - 0x60).unwrap_or(c)
    } else {
        c
    }
}

#[inline]
fn is_reading_kana(c: char) -> bool {
    (0x3041..=0x3096).contains(&(c as u32)) || c == 'ー'
}

fn is_valid_reading(reading: &str) -> bool {
    !reading.is_empty() && reading.chars().all(is_reading_kana)
}

fn parse_number_token(surface: &str) -> Option<u32> {
    if surface.is_empty() {
        return None;
    }
    let normalized: String = surface
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32((c as u32) - ('０' as u32) + ('0' as u32)).unwrap_or(c),
            _ => c,
        })
        .collect();
    if normalized.chars().all(|c| c.is_ascii_digit()) {
        return normalized.parse::<u32>().ok().filter(|&n| n < 10_000);
    }
    let chars: Vec<char> = surface.chars().collect();
    let digit = |c: char| -> Option<u32> {
        match c {
            '零' | '〇' => Some(0),
            '一' => Some(1),
            '二' => Some(2),
            '三' => Some(3),
            '四' => Some(4),
            '五' => Some(5),
            '六' => Some(6),
            '七' => Some(7),
            '八' => Some(8),
            '九' => Some(9),
            _ => None,
        }
    };
    match chars.as_slice() {
        ['十'] => Some(10),
        [c] => digit(*c).filter(|&n| n > 0),
        ['十', b] => digit(*b).filter(|&n| n > 0).map(|n| 10 + n),
        [a, '十'] => digit(*a).filter(|&n| n > 0).map(|n| n * 10),
        [a, '十', b] => Some(digit(*a)?.checked_mul(10)? + digit(*b)?).filter(|&n| n >= 20),
        _ => None,
    }
}

/// Exact Japanese reading for 0..=9999.
pub fn numeral_reading(n: u32) -> Option<String> {
    if n == 0 {
        return Some("れい".to_owned());
    }
    if n >= 10_000 {
        return None;
    }
    let base = |d: u32| -> &'static str {
        match d {
            1 => "いち",
            2 => "に",
            3 => "さん",
            4 => "よん",
            5 => "ご",
            6 => "ろく",
            7 => "なな",
            8 => "はち",
            9 => "きゅう",
            _ => "",
        }
    };
    let mut out = String::new();
    let sen = n / 1000;
    let rest = n % 1000;
    if sen > 0 {
        match sen {
            1 => out.push_str("せん"),
            3 => out.push_str("さんぜん"),
            8 => out.push_str("はっせん"),
            _ => {
                out.push_str(base(sen));
                out.push_str("せん");
            }
        }
    }
    let hyaku = rest / 100;
    let rest = rest % 100;
    if hyaku > 0 {
        match hyaku {
            1 => out.push_str("ひゃく"),
            3 => out.push_str("さんびゃく"),
            6 => out.push_str("ろっぴゃく"),
            8 => out.push_str("はっぴゃく"),
            _ => {
                out.push_str(base(hyaku));
                out.push_str("ひゃく");
            }
        }
    }
    let juu = rest / 10;
    let ichi = rest % 10;
    if juu > 0 {
        if juu > 1 {
            out.push_str(base(juu));
        }
        out.push_str("じゅう");
    }
    if ichi > 0 {
        out.push_str(base(ichi));
    }
    Some(out)
}

/// Computes the exact reading for `number + counter` (0..=99).
/// Intentionally returns `None` for `日` (date vs duration ambiguity must stay with tokenizer).
pub fn counter_reading(num: u32, counter: &str) -> Option<String> {
    if num > 99 || counter == "日" {
        return None;
    }
    if num == 0 {
        return match counter {
            "時" => Some("れいじ".to_owned()),
            "分" => Some("れいふん".to_owned()),
            "秒" => Some("れいびょう".to_owned()),
            "円" => Some("ぜろえん".to_owned()),
            "人" => Some("ぜろにん".to_owned()),
            "回" => Some("ぜろかい".to_owned()),
            "個" => Some("ぜろこ".to_owned()),
            _ => None,
        };
    }
    // Single-kanji / kana counters with special or irregular sound changes (euphony/rendaku).
    let exact: Option<&'static str> = match (counter, num) {
        ("つ", 1) => Some("ひとつ"),
        ("つ", 2) => Some("ふたつ"),
        ("つ", 3) => Some("みっつ"),
        ("つ", 4) => Some("よっつ"),
        ("つ", 5) => Some("いつつ"),
        ("つ", 6) => Some("むっつ"),
        ("つ", 7) => Some("ななつ"),
        ("つ", 8) => Some("やっつ"),
        ("つ", 9) => Some("ここのつ"),
        ("人", 1) => Some("ひとり"),
        ("人", 2) => Some("ふたり"),
        ("人", 4) => Some("よにん"),
        ("月", 4) => Some("しがつ"),
        ("月", 7) => Some("しちがつ"),
        ("月", 9) => Some("くがつ"),
        ("時", 4) => Some("よじ"),
        ("時", 7) => Some("しちじ"),
        ("時", 9) => Some("くじ"),
        ("年", 4) => Some("よねん"),
        ("年", 9) => Some("きゅうねん"),
        ("羽", 3) => Some("さんば"),
        ("羽", 6) => Some("ろっぱ"),
        ("羽", 8) => Some("はっぱ"),
        ("羽", 10) => Some("じゅっぱ"),
        _ => None,
    };
    if let Some(r) = exact {
        return Some(r.to_owned());
    }
    if counter == "つ" {
        return None;
    }
    // Prefix for tens (e.g. 20 -> にじゅう, 24 -> にじゅう + unit(4))
    let tens = num / 10;
    let ones = num % 10;
    let tens_prefix = if tens > 0 {
        numeral_reading(tens * 10)?
    } else {
        String::new()
    };

    // Counter groups with recurring unit euphony (1, 3, 4, 6, 8, 10)
    match counter {
        "人" => {
            if ones == 4 {
                return Some(format!("{tens_prefix}よにん"));
            }
            Some(format!("{}にん", numeral_reading(num)?))
        }
        "月" if num <= 12 => Some(format!("{}がつ", numeral_reading(num)?)),
        "時" if num <= 24 => {
            if ones == 4 {
                return Some(format!("{tens_prefix}よじ"));
            }
            Some(format!("{}じ", numeral_reading(num)?))
        }
        "分" => {
            if ones == 0 {
                let head = if tens == 1 {
                    "じゅっ".to_owned()
                } else {
                    format!("{}じゅっ", numeral_reading(tens)?)
                };
                return Some(format!("{head}ぷん"));
            }
            let tail = match ones {
                1 => "いっぷん",
                2 => "にふん",
                3 => "さんぷん",
                4 => "よんぷん",
                5 => "ごふん",
                6 => "ろっぷん",
                7 => "ななふん",
                8 => "はっぷん",
                9 => "きゅうふん",
                _ => return None,
            };
            Some(format!("{tens_prefix}{tail}"))
        }
        "本" | "匹" | "杯" => {
            let (h, b, p) = match counter {
                "本" => ("ほん", "ぼん", "ぽん"),
                "匹" => ("ひき", "びき", "ぴき"),
                _ => ("はい", "ばい", "ぱい"),
            };
            if ones == 0 {
                let head = if tens == 1 {
                    "じゅっ".to_owned()
                } else {
                    format!("{}じゅっ", numeral_reading(tens)?)
                };
                return Some(format!("{head}{p}"));
            }
            let tail = match ones {
                1 => format!("いっ{p}"),
                3 => format!("さん{b}"),
                6 => format!("ろっ{p}"),
                8 => format!("はっ{p}"),
                _ => format!("{}{h}", numeral_reading(ones)?),
            };
            Some(format!("{tens_prefix}{tail}"))
        }
        "回" | "階" | "個" => {
            let (base_tail, voiced_three) = match counter {
                "回" => ("かい", "さんがい"), // 3回 is さんかい, override below
                "階" => ("かい", "さんがい"),
                _ => ("こ", "さんこ"),
            };
            let three = if counter == "回" {
                "さんかい"
            } else {
                voiced_three
            };
            if ones == 0 {
                let head = if tens == 1 {
                    "じゅっ".to_owned()
                } else {
                    format!("{}じゅっ", numeral_reading(tens)?)
                };
                return Some(format!("{head}{base_tail}"));
            }
            let tail = match ones {
                1 => format!("いっ{base_tail}"),
                3 => three.to_owned(),
                6 => format!("ろっ{base_tail}"),
                8 => format!("はっ{base_tail}"),
                _ => format!("{}{base_tail}", numeral_reading(ones)?),
            };
            Some(format!("{tens_prefix}{tail}"))
        }
        "歳" | "才" => {
            if num == 20 {
                return Some("はたち".to_owned());
            }
            if ones == 0 {
                let head = if tens == 1 {
                    "じゅっ".to_owned()
                } else {
                    format!("{}じゅっ", numeral_reading(tens)?)
                };
                return Some(format!("{head}さい"));
            }
            let tail = match ones {
                1 => "いっさい".to_owned(),
                8 => "はっさい".to_owned(),
                _ => format!("{}さい", numeral_reading(ones)?),
            };
            Some(format!("{tens_prefix}{tail}"))
        }
        "羽" => Some(format!("{}わ", numeral_reading(num)?)),
        "年" => Some(format!("{}ねん", numeral_reading(num)?)),
        "円" => Some(format!("{}えん", numeral_reading(num)?)),
        "枚" => Some(format!("{}まい", numeral_reading(num)?)),
        "台" => Some(format!("{}だい", numeral_reading(num)?)),
        "番" => Some(format!("{}ばん", numeral_reading(num)?)),
        "秒" => Some(format!("{}びょう", numeral_reading(num)?)),
        "度" => Some(format!("{}ど", numeral_reading(num)?)),
        "名" => Some(format!("{}めい", numeral_reading(num)?)),
        "件" => {
            if ones == 0 {
                let head = if tens == 1 {
                    "じゅっ".to_owned()
                } else {
                    format!("{}じゅっ", numeral_reading(tens)?)
                };
                return Some(format!("{head}けん"));
            }
            let tail = match ones {
                1 => "いっけん".to_owned(),
                6 => "ろっけん".to_owned(),
                8 => "はっけん".to_owned(),
                _ => format!("{}けん", numeral_reading(ones)?),
            };
            Some(format!("{tens_prefix}{tail}"))
        }
        "冊" => {
            if ones == 0 {
                let head = if tens == 1 {
                    "じゅっ".to_owned()
                } else {
                    format!("{}じゅっ", numeral_reading(tens)?)
                };
                return Some(format!("{head}さつ"));
            }
            let tail = match ones {
                1 => "いっさつ".to_owned(),
                8 => "はっさつ".to_owned(),
                _ => format!("{}さつ", numeral_reading(ones)?),
            };
            Some(format!("{tens_prefix}{tail}"))
        }
        "軒" => {
            if ones == 0 {
                let head = if tens == 1 {
                    "じゅっ".to_owned()
                } else {
                    format!("{}じゅっ", numeral_reading(tens)?)
                };
                return Some(format!("{head}けん"));
            }
            let tail = match ones {
                1 => "いっけん".to_owned(),
                3 => "さんげん".to_owned(),
                6 => "ろっけん".to_owned(),
                8 => "はっけん".to_owned(),
                _ => format!("{}けん", numeral_reading(ones)?),
            };
            Some(format!("{tens_prefix}{tail}"))
        }
        _ => None,
    }
}

fn is_pure_ascii_or_fullwidth_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || ('０'..='９').contains(&c))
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

/// Shared tokenizer-to-furigana pipeline:
/// 1) Merges adjacent `number + counter` token pairs (`2人`, `3本`, `24歳`, `八月`, etc.),
///    leaving `number + 日` untouched for tokenizer judgment, and fixes bare Arabic numerals (`33`).
/// 2) Aligns each piece with DP `split_pieces` (dropping ruby on invariant violation).
/// 3) Merges adjacent plain spans and guarantees `concat(span.text) == concat(token.surface)`.
pub fn align_tokens_to_ruby(tokens: &[Token]) -> Vec<RubySpan> {
    if tokens.is_empty() {
        return Vec::new();
    }
    let mut raw: Vec<RubySpan> = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let cur = &tokens[i];
        // 1. Try merging `number + counter` across two adjacent tokens.
        if let (Some(num), Some(nxt)) = (parse_number_token(&cur.surface), tokens.get(i + 1)) {
            if let Some(reading) = counter_reading(num, &nxt.surface) {
                if is_valid_reading(&reading) {
                    let combined = format!("{}{}", cur.surface, nxt.surface);
                    raw.extend(split_pieces(&combined, &reading));
                    i += 2;
                    continue;
                }
            }
        }
        // 2. Fix single-token combined `digits + counter` (e.g. Sudachi Mode B emitting `2人` or `3本`)
        //    and bare Arabic numerals (`33` -> `さんじゅうさん`, instead of `サンサン` or unannotated).
        //    Only override when the leading numeral is Arabic/fullwidth digits so lexical kanji words
        //    like `十分` (じゅうぶん) or `一分` (いちぶ) keep the tokenizer's dictionary reading.
        if let Some((num_part, counter_part)) = split_leading_digit_counter(&cur.surface) {
            if let Some(num) = parse_number_token(num_part) {
                if let Some(reading) = counter_reading(num, counter_part) {
                    if is_valid_reading(&reading) {
                        raw.extend(split_pieces(&cur.surface, &reading));
                        i += 1;
                        continue;
                    }
                }
            }
        }
        if is_pure_ascii_or_fullwidth_digits(&cur.surface) && !has_leading_zero(&cur.surface) {
            if let Some(num) = parse_number_token(&cur.surface) {
                if let Some(reading) = numeral_reading(num) {
                    raw.push(RubySpan {
                        text: cur.surface.clone(),
                        reading: Some(reading),
                    });
                    i += 1;
                    continue;
                }
            }
        }
        raw.extend(split_pieces(&cur.surface, &cur.reading_kana));
        i += 1;
    }
    merge_plain_spans(raw)
}

fn has_leading_zero(surface: &str) -> bool {
    let mut chars = surface.chars();
    matches!(chars.next(), Some('0' | '０')) && chars.next().is_some()
}

fn split_leading_digit_counter(surface: &str) -> Option<(&str, &str)> {
    let mut split_idx = 0;
    for (idx, ch) in surface.char_indices() {
        if ch.is_ascii_digit() || ('０'..='９').contains(&ch) {
            split_idx = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if split_idx > 0 && split_idx < surface.len() {
        Some((&surface[..split_idx], &surface[split_idx..]))
    } else {
        None
    }
}

/// Verifies strict ruby alignment invariants against the original surface text.
pub fn check_ruby_invariants(original: &str, spans: &[RubySpan]) -> bool {
    let reconstructed: String = spans.iter().map(|s| s.text.as_str()).collect();
    if reconstructed != original {
        return false;
    }
    spans.iter().all(|span| {
        if let Some(ref r) = span.reading {
            !span.text.is_empty()
                && is_valid_reading(r)
                && span.text.chars().any(|c| class(c) == Class::Kanji)
        } else {
            true
        }
    })
}

/// Aligns grouped kanji/numeric chunks with a strictly consumed kana reading.
/// Kana and other characters are literal anchors. If any full alignment is impossible,
/// the entire token is emitted without ruby rather than risking a shifted annotation.
pub fn split_pieces(surface: &str, reading: &str) -> Vec<RubySpan> {
    if surface.is_empty() {
        return Vec::new();
    }
    let s: Vec<char> = surface.chars().collect();
    let r: Vec<char> = reading.chars().map(hira).collect();
    let mut runs = Vec::<(usize, usize, Class)>::new();
    let mut i = 0;
    while i < s.len() {
        let k = i + 1;
        let c = class(s[i]);
        let mut j = k;
        while j < s.len() && class(s[j]) == c {
            j += 1;
        }
        runs.push((i, j, c));
        i = j;
    }
    fn solve(
        ix: usize,
        ri: usize,
        runs: &[(usize, usize, Class)],
        s: &[char],
        r: &[char],
        memo: &mut Memo,
    ) -> Option<Alignment> {
        if ix == runs.len() {
            return (ri == r.len()).then(Vec::new);
        }
        if let Some(cached) = &memo[ix][ri] {
            return cached.clone();
        }
        let (a, b, kind) = runs[ix];
        let result = match kind {
            Class::Kanji => {
                // Digits can read shorter than their character count (e.g. `09時` -> `くじ`,
                // `1000` -> `せん`), whereas each CJK kanji consumes at least one kana.
                let non_digit_kanji = s[a..b]
                    .iter()
                    .filter(|&&c| !c.is_ascii_digit() && !('０'..='９').contains(&c))
                    .count();
                let min = non_digit_kanji.max(1);
                let max = (8 * (b - a)).min(r.len().saturating_sub(ri));
                (min..=max)
                    .filter(|&n| r[ri..ri + n].iter().all(|&c| is_reading_kana(c)))
                    .find_map(|n| {
                        solve(ix + 1, ri + n, runs, s, r, memo).map(|mut tail| {
                            tail.insert(0, (a, b, ri, ri + n));
                            tail
                        })
                    })
            }
            _ => {
                let expected: Vec<char> = s[a..b].iter().copied().map(hira).collect();
                if r.get(ri..ri + expected.len()) == Some(expected.as_slice()) {
                    solve(ix + 1, ri + expected.len(), runs, s, r, memo).map(|mut tail| {
                        tail.insert(0, (a, b, ri, ri + expected.len()));
                        tail
                    })
                } else {
                    None
                }
            }
        };
        memo[ix][ri] = Some(result.clone());
        result
    }
    let mut memo = vec![vec![None; r.len() + 1]; runs.len() + 1];
    let Some(parts) = solve(0, 0, &runs, &s, &r, &mut memo) else {
        return vec![RubySpan {
            text: surface.to_owned(),
            reading: None,
        }];
    };
    let mut out = Vec::new();
    for (a, b, ra, rb) in parts {
        let text: String = s[a..b].iter().collect();
        let reading: String = r[ra..rb].iter().collect();
        let ruby = runs
            .iter()
            .any(|(x, y, k)| *x == a && *y == b && *k == Class::Kanji);
        out.push(RubySpan {
            text,
            reading: (ruby && !reading.is_empty()).then_some(reading),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aligns_repeated_okurigana_without_drift() {
        for (s, r) in [
            ("恋煩い", "こいわずらい"),
            ("取り扱い", "とりあつかい"),
            ("お買い物", "おかいもの"),
            ("満タン", "まんたん"),
        ] {
            let spans = split_pieces(s, r);
            assert!(check_ruby_invariants(s, &spans), "{s}");
            assert!(spans.iter().any(|x| x.reading.is_some()), "{s}");
        }
    }
    #[test]
    fn malformed_reading_never_becomes_ruby() {
        let spans = split_pieces("漢字", "xzy");
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, "漢字");
        assert_eq!(spans[0].reading, None);
    }

    #[test]
    fn failed_alignment_is_unannotated() {
        let v = split_pieces("食べる", "べる");
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].reading, None);
    }

    #[test]
    fn merges_counters_fixes_numerals_and_preserves_day_ambiguity() {
        let tok = |surface: &str, reading: &str| Token {
            surface: surface.into(),
            base_form: surface.into(),
            reading_kana: reading.into(),
            pos: "名詞".into(),
        };
        let tokens = vec![
            tok("2", "2"),
            tok("人", "じん"),
            tok("で", "で"),
            tok("3", "3"),
            tok("本", "ほん"),
            tok("と", "と"),
            tok("33", "33"),
            tok("、", "、"),
            tok("24", "24"),
            tok("歳", "さい"),
            tok("、", "、"),
            tok("3", "さん"),
            tok("日", "にち"),
        ];
        let spans = align_tokens_to_ruby(&tokens);
        assert!(check_ruby_invariants("2人で3本と33、24歳、3日", &spans));
        assert!(spans.iter().any(|s| s.text == "2人" && s.reading.as_deref() == Some("ふたり")));
        assert!(spans.iter().any(|s| s.text == "3本" && s.reading.as_deref() == Some("さんぼん")));
        assert!(spans.iter().any(|s| s.text == "33" && s.reading.as_deref() == Some("さんじゅうさん")));
        assert!(spans.iter().any(|s| s.text == "24歳" && s.reading.as_deref() == Some("にじゅうよんさい")));
        // 3日 must NOT be merged into a single forced reading.
        assert!(!spans.iter().any(|s| s.text == "3日"));
    }

    #[test]
    fn preserves_lexical_kanji_words_and_edge_numerals() {
        let tok = |surface: &str, reading: &str| Token {
            surface: surface.into(),
            base_form: surface.into(),
            reading_kana: reading.into(),
            pos: "名詞".into(),
        };
        let tokens = vec![
            tok("十分", "じゅうぶん"),
            tok("ある", "ある"),
            tok("、", "、"),
            tok("10分", "10ぶん"),
            tok("、", "、"),
            tok("0", "0"),
            tok("時", "とき"),
            tok("、", "、"),
            tok("14", "14"),
            tok("時", "じ"),
            tok("、", "、"),
            tok("24", "24"),
            tok("時", "じ"),
            tok("、", "、"),
            tok("09", "09"),
            tok("時", "じ"),
            tok("、", "、"),
            tok("090", "090"),
        ];
        let spans = align_tokens_to_ruby(&tokens);
        assert!(check_ruby_invariants("十分ある、10分、0時、14時、24時、09時、090", &spans));
        assert!(spans.iter().any(|s| s.text == "十分" && s.reading.as_deref() == Some("じゅうぶん")));
        assert!(spans.iter().any(|s| s.text == "10分" && s.reading.as_deref() == Some("じゅっぷん")));
        assert!(spans.iter().any(|s| s.text == "0時" && s.reading.as_deref() == Some("れいじ")));
        assert!(spans.iter().any(|s| s.text == "14時" && s.reading.as_deref() == Some("じゅうよじ")));
        assert!(spans.iter().any(|s| s.text == "24時" && s.reading.as_deref() == Some("にじゅうよじ")));
        assert!(spans.iter().any(|s| s.text == "09時" && s.reading.as_deref() == Some("くじ")));
        // Leading-zero code `090` must NOT be annotated as `きゅうじゅう`.
        assert!(!spans.iter().any(|s| s.reading.as_deref() == Some("きゅうじゅう")));
    }
}

//! Shared surface-to-reading alignment for tokenizer and reading-assist paths.
use crate::dto::RubySpan;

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
                let min = (b - a).max(1);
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
            assert_eq!(spans.iter().map(|x| x.text.as_str()).collect::<String>(), s);
            assert!(spans
                .iter()
                .all(|x| x.reading.as_ref().is_none_or(|r| !r.is_empty())));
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
}

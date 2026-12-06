use crate::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct WakeKeywordEntry {
    pub id: String,
    pub label: String,
    pub reading: String,
    pub score: f32,
    pub threshold: f32,
    pub enabled: bool,
}
impl Default for WakeKeywordEntry {
    fn default() -> Self {
        Self {
            id: "ja-default".into(),
            label: "にほんこちゃん".into(),
            reading: "にほんこちゃん".into(),
            score: 1.5,
            threshold: 0.25,
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct WakeWordConfig {
    pub enabled: bool,
    pub follow_persona_reading: bool,
    pub ja_enabled: bool,
    pub ja_keywords: Vec<WakeKeywordEntry>,
    pub ja_reazon_verify: bool,
    pub zh_enabled: bool,
    pub zh_keywords: Vec<WakeKeywordEntry>,
    pub chime_enabled: bool,
    pub barge_in_enabled: bool,
    pub barge_in_delta_db: u8,
}
impl Default for WakeWordConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            follow_persona_reading: false,
            ja_enabled: true,
            ja_keywords: vec![Default::default()],
            ja_reazon_verify: true,
            zh_enabled: false,
            zh_keywords: vec![WakeKeywordEntry {
                id: "zh-default".into(),
                label: "小日和".into(),
                reading: "xiao3 ri4 he2".into(),
                score: 1.0,
                threshold: 0.25,
                enabled: true,
            }],
            chime_enabled: true,
            barge_in_enabled: false,
            barge_in_delta_db: 9,
        }
    }
}

pub fn normalized_kana(input: &str) -> String {
    input
        .nfkc()
        .map(|c| match c {
            'ァ'..='ヶ' => char::from_u32(c as u32 - 0x60).unwrap(),
            _ => c,
        })
        .collect()
}
const PHONEMES:&str="I N U a b by ch cl d dy e f fy g gw gy h hy i j k kw ky m my n ny o p py r ry s sh t ts ty u v w y z";
fn mora(kana: &str) -> Option<(&'static str, &'static str)> {
    Some(match kana {
        "あ" => ("", "a"),
        "い" => ("", "i"),
        "う" => ("", "u"),
        "え" => ("", "e"),
        "お" => ("", "o"),
        "か" => ("k", "a"),
        "き" => ("k", "i"),
        "く" => ("k", "u"),
        "け" => ("k", "e"),
        "こ" => ("k", "o"),
        "が" => ("g", "a"),
        "ぎ" => ("g", "i"),
        "ぐ" => ("g", "u"),
        "げ" => ("g", "e"),
        "ご" => ("g", "o"),
        "さ" => ("s", "a"),
        "し" => ("sh", "i"),
        "す" => ("s", "u"),
        "せ" => ("s", "e"),
        "そ" => ("s", "o"),
        "ざ" => ("z", "a"),
        "じ" => ("j", "i"),
        "ず" => ("z", "u"),
        "ぜ" => ("z", "e"),
        "ぞ" => ("z", "o"),
        "た" => ("t", "a"),
        "ち" => ("ch", "i"),
        "つ" => ("ts", "u"),
        "て" => ("t", "e"),
        "と" => ("t", "o"),
        "だ" => ("d", "a"),
        "ぢ" => ("j", "i"),
        "づ" => ("z", "u"),
        "で" => ("d", "e"),
        "ど" => ("d", "o"),
        "な" => ("n", "a"),
        "に" => ("n", "i"),
        "ぬ" => ("n", "u"),
        "ね" => ("n", "e"),
        "の" => ("n", "o"),
        "は" => ("h", "a"),
        "ひ" => ("h", "i"),
        "ふ" => ("f", "u"),
        "へ" => ("h", "e"),
        "ほ" => ("h", "o"),
        "ば" => ("b", "a"),
        "び" => ("b", "i"),
        "ぶ" => ("b", "u"),
        "べ" => ("b", "e"),
        "ぼ" => ("b", "o"),
        "ぱ" => ("p", "a"),
        "ぴ" => ("p", "i"),
        "ぷ" => ("p", "u"),
        "ぺ" => ("p", "e"),
        "ぽ" => ("p", "o"),
        "ま" => ("m", "a"),
        "み" => ("m", "i"),
        "む" => ("m", "u"),
        "め" => ("m", "e"),
        "も" => ("m", "o"),
        "ら" => ("r", "a"),
        "り" => ("r", "i"),
        "る" => ("r", "u"),
        "れ" => ("r", "e"),
        "ろ" => ("r", "o"),
        "や" => ("y", "a"),
        "ゆ" => ("y", "u"),
        "よ" => ("y", "o"),
        "わ" => ("w", "a"),
        "ゐ" => ("w", "i"),
        "ゑ" => ("w", "e"),
        "を" => ("", "o"),
        "ゔ" => ("v", "u"),
        "きゃ" => ("ky", "a"),
        "きゅ" => ("ky", "u"),
        "きぇ" => ("ky", "e"),
        "きょ" => ("ky", "o"),
        "ぎゃ" => ("gy", "a"),
        "ぎゅ" => ("gy", "u"),
        "ぎぇ" => ("gy", "e"),
        "ぎょ" => ("gy", "o"),
        "しゃ" => ("sh", "a"),
        "しゅ" => ("sh", "u"),
        "しぇ" => ("sh", "e"),
        "しょ" => ("sh", "o"),
        "じゃ" => ("j", "a"),
        "じゅ" => ("j", "u"),
        "じぇ" => ("j", "e"),
        "じょ" => ("j", "o"),
        "ちゃ" => ("ch", "a"),
        "ちゅ" => ("ch", "u"),
        "ちぇ" => ("ch", "e"),
        "ちょ" => ("ch", "o"),
        "ぢゃ" => ("j", "a"),
        "ぢゅ" => ("j", "u"),
        "ぢぇ" => ("j", "e"),
        "ぢょ" => ("j", "o"),
        "にゃ" => ("ny", "a"),
        "にゅ" => ("ny", "u"),
        "にぇ" => ("ny", "e"),
        "にょ" => ("ny", "o"),
        "ひゃ" => ("hy", "a"),
        "ひゅ" => ("hy", "u"),
        "ひぇ" => ("hy", "e"),
        "ひょ" => ("hy", "o"),
        "びゃ" => ("by", "a"),
        "びゅ" => ("by", "u"),
        "びぇ" => ("by", "e"),
        "びょ" => ("by", "o"),
        "ぴゃ" => ("py", "a"),
        "ぴゅ" => ("py", "u"),
        "ぴぇ" => ("py", "e"),
        "ぴょ" => ("py", "o"),
        "みゃ" => ("my", "a"),
        "みゅ" => ("my", "u"),
        "みぇ" => ("my", "e"),
        "みょ" => ("my", "o"),
        "りゃ" => ("ry", "a"),
        "りゅ" => ("ry", "u"),
        "りぇ" => ("ry", "e"),
        "りょ" => ("ry", "o"),
        "ふゅ" => ("fy", "u"),
        "てゅ" => ("ty", "u"),
        "でゅ" => ("dy", "u"),
        "ふぁ" => ("f", "a"),
        "ふぃ" => ("f", "i"),
        "ふぇ" => ("f", "e"),
        "ふぉ" => ("f", "o"),
        "つぁ" => ("ts", "a"),
        "つぃ" => ("ts", "i"),
        "つぇ" => ("ts", "e"),
        "つぉ" => ("ts", "o"),
        "ゔぁ" => ("v", "a"),
        "ゔぃ" => ("v", "i"),
        "ゔぇ" => ("v", "e"),
        "ゔぉ" => ("v", "o"),
        "うぃ" => ("w", "i"),
        "うぇ" => ("w", "e"),
        "うぉ" => ("w", "o"),
        "とぅ" => ("t", "u"),
        "どぅ" => ("d", "u"),
        "てぃ" => ("t", "i"),
        "でぃ" => ("d", "i"),
        "いぇ" => ("y", "e"),
        "くぁ" => ("kw", "a"),
        "くぃ" => ("kw", "i"),
        "くぇ" => ("kw", "e"),
        "くぉ" => ("kw", "o"),
        "くゎ" => ("kw", "a"),
        "ぐぁ" => ("gw", "a"),
        "ぐぃ" => ("gw", "i"),
        "ぐぇ" => ("gw", "e"),
        "ぐぉ" => ("gw", "o"),
        "ぐゎ" => ("gw", "a"),
        "すぃ" => ("s", "i"),
        "ずぃ" => ("z", "i"),
        _ => return None,
    })
}

pub fn kana_to_ja_phonemes(kana: &str) -> CoreResult<Vec<String>> {
    let invalid = || CoreError::InvalidInput("请填写纯平假名或片假名读音".into());
    let word = normalized_kana(kana);
    let word = match word.as_str() {
        "こんにちは" => "こんにちわ",
        "こんばんは" => "こんばんわ",
        other => other,
    };
    let mut remaining = word;
    let mut out: Vec<&str> = Vec::new();
    while let Some(ch) = remaining.chars().next() {
        let first = ch.len_utf8();
        let tail = &remaining[first..];
        match ch {
            'ん' => out.push("N"),
            'っ' if !out.is_empty() && !tail.is_empty() => out.push("cl"),
            'ー' => {
                let vowel = out
                    .last()
                    .copied()
                    .filter(|s| matches!(*s, "a" | "i" | "u" | "e" | "o"))
                    .ok_or_else(invalid)?;
                out.push(vowel);
            }
            _ => {
                let pair = tail.chars().next().and_then(|next| {
                    mora(&remaining[..first + next.len_utf8()]).map(|m| (m, next.len_utf8()))
                });
                let ((cons, mut vowel), extra) = pair
                    .or_else(|| mora(&remaining[..first]).map(|m| (m, 0)))
                    .ok_or_else(invalid)?;
                if cons.is_empty() {
                    match (out.last(), ch) {
                        (Some(&"e"), 'い') => vowel = "e",
                        (Some(&"o"), 'う') => vowel = "o",
                        _ => {}
                    }
                } else {
                    out.push(cons);
                }
                out.push(vowel);
                remaining = &tail[extra..];
                continue;
            }
        }
        remaining = tail;
    }
    if out.is_empty()
        || out
            .iter()
            .any(|p| !PHONEMES.split_whitespace().any(|v| v == *p))
    {
        return Err(invalid());
    }
    Ok(out.into_iter().map(String::from).collect())
}

// Phonetic units in the verified WenetSpeech 3.3M tokens.txt, excluding control symbols and English letters.
const ZH_UNITS:&str="f ù ǔ zh y ī sh ēng uè p iàn j q s ān b ā l íng iǔ ch ǐ ì èr w r án én ó g uǎn c āng ǎn x iān ōng àng òng d ài iù ìng ū m àn ǎ í z k ǒu ūn uó èng òu ú éng à iào āo ào h uáng t iáo è iǎn er n èi ǐng uā ēi ǎo iú uàng uí ǜ āi óu ià ǎng īn uà uǐ ái ò ē óng uàn é ìn ùn uò ún uì uān ǐn iāo ōu uán iǎo á ér èn ěi ián ēn iā ǚ áng iě ǒng éi iāng ín ié īng ō ěr ué iǎng uō ǎi ěn en i ǒ uǒ iè iū iàng uāng uá ě e iǎ iáng iē uī ěng uài áo a ou ǔn uái uāi ióng ei ń iá iōng üè uē uǎng uǎ o uǎi uě ǘ uo iǒng ang ia u üě";
const VOWELS: [&str; 6] = ["aāáǎà", "eēéěè", "iīíǐì", "oōóǒò", "uūúǔù", "üǖǘǚǜ"];
// Mandarin spelling constraints. The acoustic vocabulary contains finals independently
// of initials, so membership alone would accept impossible syllables such as "biong".
fn legal_final(initial: &str, rhyme: &str) -> bool {
    let allowed = match initial {
        "" => "a o e ai ei ao ou an en ang eng er",
        "b" => "a o ai ei ao an en ang eng i ie iao ian in ing u",
        "p" => "a o ai ei ao ou an en ang eng i ie iao ian in ing u",
        "m" => "a o e ai ei ao ou an en ang eng i ie iao iu ian in ing u",
        "f" => "a o ei ou an en ang eng u",
        "d" => "a e ai ei ao ou an ang eng ong i ia ie iao iu ian ing u uo ui uan un",
        "t" => "a e ai ei ao ou an ang eng ong i ie iao ian ing u uo ui uan un",
        "n" => "a e ai ei ao ou an en ang eng ong i ie iao iu ian in iang ing u uo uan un ü üe",
        "l" => "a o e ai ei ao ou an ang eng ong i ia ie iao iu ian in iang ing u uo uan un ü üe",
        "g" | "k" | "h" => "a e ai ei ao ou an en ang eng ong u ua uo uai ui uan un uang",
        "j" | "q" | "x" => "i ia ie iao iu ian in iang ing iong u ue uan un",
        "zh" | "ch" | "sh" => "a e i ai ei ao ou an en ang eng ong u ua uo uai ui uan un uang",
        "r" => "e i ao ou an en ang eng ong u ua uo ui uan un",
        "z" | "c" | "s" => "a e i ai ei ao ou an en ang eng ong u uo ui uan un",
        "y" => "a o e i ao ou an in ang ing ong u ue uan un",
        "w" => "a o ai ei an en ang eng u",
        _ => return false,
    };
    allowed.split_whitespace().any(|s| s == rhyme)
}
pub fn pinyin_to_zh_ppinyin(reading: &str) -> CoreResult<Vec<String>> {
    let mut out = Vec::new();
    for syllable in reading
        .nfkc()
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
    {
        let bad = || CoreError::InvalidInput(format!("无效拼音或模型未收录该声调：{syllable}"));
        let mut plain = syllable.replace("u:", "ü").replace('v', "ü");
        let number = plain.chars().last().and_then(|c| c.to_digit(10));
        if number.is_some() {
            plain.pop();
        }
        let mut tone = None;
        let mut base = String::new();
        for c in plain.chars() {
            if let Some((row, pos)) = VOWELS
                .iter()
                .find_map(|row| row.chars().position(|v| v == c).map(|pos| (row, pos)))
            {
                if pos > 0 && tone.replace(pos).is_some() {
                    return Err(bad());
                }
                base.push(row.chars().next().unwrap());
            } else if c.is_ascii_lowercase() {
                base.push(c)
            } else {
                return Err(bad());
            }
        }
        if number.is_some_and(|n| n > 5) || number.is_some() && tone.is_some() {
            return Err(bad());
        }
        let tone = number.map(|n| n as usize).or(tone).unwrap_or(0) % 5;
        let initial = [
            "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x",
            "r", "z", "c", "s", "y", "w",
        ]
        .into_iter()
        .find(|c| base.starts_with(c))
        .unwrap_or("");
        let mut rhyme = base[initial.len()..].to_owned();
        if matches!(initial, "j" | "q" | "x" | "y") {
            rhyme = rhyme.replace('ü', "u");
        }
        if !legal_final(initial, &rhyme) {
            return Err(bad());
        }
        let index = rhyme
            .find('a')
            .or_else(|| rhyme.find('e'))
            .or_else(|| rhyme.find("ou"))
            .or_else(|| rhyme.rfind(['i', 'o', 'u', 'ü']))
            .ok_or_else(bad)?;
        let c = rhyme[index..].chars().next().unwrap();
        let marked = VOWELS
            .iter()
            .find(|row| row.starts_with(c))
            .unwrap()
            .chars()
            .nth(tone)
            .unwrap();
        rhyme.replace_range(index..index + c.len_utf8(), &marked.to_string());
        if !ZH_UNITS.split_whitespace().any(|t| t == rhyme) {
            return Err(bad());
        }
        if !initial.is_empty() {
            out.push(initial.to_owned())
        }
        out.push(rhyme);
    }
    if out.is_empty() {
        return Err(CoreError::InvalidInput("请填写空格分隔的拼音读音".into()));
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakePrefixOutcome {
    NoPrefix,
    WakeOnly,
    Remainder(String),
}
pub fn strip_wake_prefix_with_tokens(
    text: &str,
    registered_prefixes: &[String],
    tokens: &[crate::dto::Token],
) -> WakePrefixOutcome {
    match strip_wake_prefix(text, registered_prefixes) {
        WakePrefixOutcome::NoPrefix => {}
        other => return other,
    }
    let trimmed = text.trim();
    if trimmed.is_empty() || tokens.is_empty() {
        return WakePrefixOutcome::NoPrefix;
    }
    let normalized_prefixes: Vec<String> = registered_prefixes
        .iter()
        .map(|p| normalized_kana(p.trim()))
        .filter(|p| !p.is_empty())
        .collect();
    if normalized_prefixes.is_empty() {
        return WakePrefixOutcome::NoPrefix;
    }
    let mut offset = 0usize;
    let mut acc_kana = String::new();
    let mut best_end: Option<usize> = None;
    for tok in tokens {
        if !trimmed[offset..].starts_with(tok.surface.as_str()) {
            let ws_len = trimmed[offset..]
                .char_indices()
                .take_while(|&(_, ch)| ch.is_whitespace())
                .map(|(i, ch)| i + ch.len_utf8())
                .last()
                .unwrap_or(0);
            offset += ws_len;
        }
        let end = offset + tok.surface.len();
        if trimmed.get(offset..end) != Some(tok.surface.as_str()) {
            break;
        }
        offset = end;
        let reading = if tok.reading_kana.trim().is_empty() {
            tok.surface.as_str()
        } else {
            tok.reading_kana.as_str()
        };
        acc_kana.push_str(&normalized_kana(reading));
        if normalized_prefixes.iter().any(|p| p == &acc_kana) {
            best_end = Some(offset);
        }
    }
    let Some(end) = best_end else {
        return WakePrefixOutcome::NoPrefix;
    };
    let rest = trimmed[end..]
        .trim_start_matches(|c: char| c.is_whitespace() || "、,，。!！.？?".contains(c));
    if rest.is_empty() {
        WakePrefixOutcome::WakeOnly
    } else {
        WakePrefixOutcome::Remainder(rest.into())
    }
}

pub fn strip_wake_prefix(text: &str, registered_prefixes: &[String]) -> WakePrefixOutcome {
    let norm = normalized_kana(text);
    let Some(prefix) = registered_prefixes
        .iter()
        .map(|p| normalized_kana(p))
        .filter(|p| !p.is_empty() && norm.starts_with(p))
        .max_by_key(String::len)
    else {
        return WakePrefixOutcome::NoPrefix;
    };
    // Map the normalized match back to an original character boundary, preserving the transcript.
    for end in text.char_indices().map(|(i, c)| i + c.len_utf8()) {
        let part = normalized_kana(&text[..end]);
        if part == prefix {
            let rest = text[end..]
                .trim_start_matches(|c: char| c.is_whitespace() || "、,，。!！.？?".contains(c));
            return if rest.is_empty() {
                WakePrefixOutcome::WakeOnly
            } else {
                WakePrefixOutcome::Remainder(rest.into())
            };
        }
        if part.len() > prefix.len() {
            break;
        }
    }
    WakePrefixOutcome::NoPrefix
}

pub fn validate_wake_word_config(cfg: &WakeWordConfig, persona_reading: &str) -> CoreResult<()> {
    if !matches!(cfg.barge_in_delta_db, 6 | 9 | 12) {
        return Err(CoreError::Config("打断门限须为 6、9 或 12 dB".into()));
    }
    let mut ids = HashSet::new();
    for (ja, entries) in [(true, &cfg.ja_keywords), (false, &cfg.zh_keywords)] {
        let mut seen = HashSet::new();
        for e in entries {
            if e.id.trim().is_empty()
                || !ids.insert(&e.id)
                || e.label.trim().is_empty()
                || !(0.0..=5.0).contains(&e.score)
                || !(0.05..=0.95).contains(&e.threshold)
            {
                return Err(CoreError::Config("唤醒词名称、标识或灵敏度无效".into()));
            }
            let tokens = if ja {
                kana_to_ja_phonemes(&e.reading)?
            } else {
                pinyin_to_zh_ppinyin(&e.reading)?
            };
            if e.enabled && !seen.insert(tokens) {
                return Err(CoreError::Config("同一语言的启用词条读音重复".into()));
            }
        }
    }
    if cfg.ja_enabled && cfg.follow_persona_reading {
        kana_to_ja_phonemes(persona_reading)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn japanese_model_goldens() {
        for (kana, expected) in [
            ("こんにちは", "k o N n i ch i w a"),
            ("ありがとう", "a r i g a t o o"),
            ("せかい", "s e k a i"),
            ("だいがく", "d a i g a k u"),
            ("もんだい", "m o N d a i"),
            ("とうきょう", "t o o ky o o"),
            ("にほんご", "n i h o N g o"),
            ("えいご", "e e g o"),
            ("おんがく", "o N g a k u"),
            ("でんわ", "d e N w a"),
            ("でんしゃ", "d e N sh a"),
            ("じかん", "j i k a N"),
            ("ばしょ", "b a sh o"),
            ("なまえ", "n a m a e"),
            ("がっこう", "g a cl k o o"),
            ("せんせい", "s e N s e e"),
            ("ともだち", "t o m o d a ch i"),
            ("かぞく", "k a z o k u"),
            ("しごと", "sh i g o t o"),
            ("てんき", "t e N k i"),
            ("にほんこ", "n i h o N k o"),
            ("にほんこちゃん", "n i h o N k o ch a N"),
            ("カフェー", "k a f e e"),
            ("パーティー", "p a a t i i"),
            ("ﾃｨｱﾗ", "t i a r a"),
        ] {
            assert_eq!(
                kana_to_ja_phonemes(kana).unwrap().join(" "),
                expected,
                "{kana}"
            );
        }
        for s in ["日本語", "ん!", "っこっ", "っこ", "こっ", "ー", "んー"] {
            assert!(kana_to_ja_phonemes(s).is_err())
        }
    }
    #[test]
    fn chinese_model_goldens() {
        for (p, t) in [
            ("xiǎo rì hé", "x iǎo r ì h é"),
            ("xiao3 ri4 he2", "x iǎo r ì h é"),
            ("nǐ hǎo", "n ǐ h ǎo"),
            ("zhong1 guo2", "zh ōng g uó"),
            (
                "a1 o1 e1 ai1 an1 ang1 er2 yi1 wo3",
                "ā ō ē āi ān āng ér y ī w ǒ",
            ),
            ("ju4 qü3 xu1 yü2 lv4 nü3", "j ù q ǔ x ū y ú l ǜ n ǚ"),
            ("chi1 shi2 de5 ma", "ch ī sh í d e m a"),
        ] {
            assert_eq!(pinyin_to_zh_ppinyin(p).unwrap().join(" "), t, "{p}");
        }
        for p in ["", "biong3", "xiao8", "ni3hao3", "汉字", "nǐ3", "zhh2"] {
            assert!(pinyin_to_zh_ppinyin(p).is_err());
        }
    }
    #[test]
    fn prefix() {
        use WakePrefixOutcome::*;
        let names = vec!["にほんこ".into(), "にほんこちゃん".into()];
        for (s, r) in [
            ("にほんこちゃん、次の曲", Remainder("次の曲".into())),
            ("にほんこちゃん！", WakeOnly),
            ("にほんこちゃん？", WakeOnly),
            ("にほんこちゃん?", WakeOnly),
            (
                "ニホンコチャン今日天気いいね",
                Remainder("今日天気いいね".into()),
            ),
            ("にほん", NoPrefix),
            ("日本語を勉強する", NoPrefix),
        ] {
            assert_eq!(strip_wake_prefix(s, &names), r);
        }
        let kanji_only = vec![crate::dto::Token {
            surface: "日和".into(),
            base_form: "日和".into(),
            reading_kana: "ひより".into(),
            pos: "名詞".into(),
        }];
        assert_eq!(
            strip_wake_prefix_with_tokens("日和。", &["ひより".into()], &kanji_only),
            WakeOnly
        );
        let kanji_joined = vec![
            kanji_only[0].clone(),
            crate::dto::Token {
                surface: "、".into(),
                base_form: "、".into(),
                reading_kana: "、".into(),
                pos: "記号".into(),
            },
            crate::dto::Token {
                surface: "元気".into(),
                base_form: "元気".into(),
                reading_kana: "げんき".into(),
                pos: "名詞".into(),
            },
        ];
        assert_eq!(
            strip_wake_prefix_with_tokens("日和、元気", &["ひより".into()], &kanji_joined),
            Remainder("元気".into())
        );
    }
    #[test]
    fn validate_and_migrate() {
        let mut old = serde_json::to_value(crate::dto::AppConfig::default()).unwrap();
        old.as_object_mut().unwrap().remove("wakeWord");
        let c: crate::dto::AppConfig = serde_json::from_value(old).unwrap();
        assert!(!c.wake_word.enabled && !c.wake_word.barge_in_enabled);
        let mut cfg = c.wake_word;
        assert!(validate_wake_word_config(&cfg, "").is_ok());
        cfg.ja_keywords.push(cfg.ja_keywords[0].clone());
        assert!(validate_wake_word_config(&cfg, "").is_err());
        cfg.ja_keywords.pop();
        cfg.zh_keywords[0].score = f32::NAN;
        assert!(validate_wake_word_config(&cfg, "").is_err());
    }
}

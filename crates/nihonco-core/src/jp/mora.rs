//! Counts morae in a known Japanese reading, with conservative handling of unknown sounds.

use unicode_normalization::UnicodeNormalization;

pub fn is_reading_separator(ch: char) -> bool {
    ch.is_whitespace() || "、。，．！？!?…‥「」『』（）()【】［］[]・,.;:：；〜～~\"'".contains(ch)
}

pub fn count(reading: &str) -> Option<usize> {
    let normalized: String = reading.nfkc().collect();
    let kana = super::reading_assist::hiragana_to_katakana(&normalized);
    let mut count = 0;
    let mut previous = None;
    for ch in kana.chars() {
        match ch {
            'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' | 'ャ' | 'ュ' | 'ョ' | 'ヮ' => {
                if !previous.is_some_and(|base| combines(base, ch)) {
                    return None;
                }
                previous = None;
            }
            'ッ' | 'ン' | 'ー' => {
                count += 1;
                previous = None;
            }
            'ア'..='ヴ' | 'ヷ'..='ヺ' => {
                count += 1;
                previous = Some(ch);
            }
            ch if is_reading_separator(ch) => previous = None,
            _ => return None,
        }
    }
    Some(count)
}

fn combines(base: char, small: char) -> bool {
    let bases = match small {
        'ャ' | 'ュ' | 'ョ' if "キギシジチヂニヒビピミリ".contains(base) => {
            return true
        }
        'ャ' | 'ョ' => "フヴ",
        'ュ' => "テデフヴ",
        'ァ' => "ウクグツフヴ",
        'ィ' => "ウキギクグスズテデトドツフヴ",
        'ゥ' => "トド",
        'ェ' => "イウキギクグシジチツフヴ",
        'ォ' => "ウクグツフヴ",
        'ヮ' => "クグ",
        _ => return false,
    };
    bases.contains(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn japanese_mora_and_normalized_kana() {
        for (reading, expected) in [
            ("きょう", 2),
            ("きって", 3),
            ("しんぶん", 4),
            ("パーティー", 4),
            ("ｼﾝﾌﾞﾝ", 4),
            ("ﾊﾟｰﾃｨｰ", 4),
            ("は\u{309a}あき\u{3099}ゃ", 3),
            ("きゃ、しゅ、ティ、ファ。", 4),
            ("ヴォクヮ", 2),
        ] {
            assert_eq!(count(reading), Some(expected), "{reading}");
        }
        for reading in [
            "AIとしんぶん",
            "山本",
            "3月",
            "ぁ",
            "あゃ",
            "ティェ",
            "ンャ",
        ] {
            assert_eq!(count(reading), None, "{reading}");
        }
    }
}

//! Checks Japanese fields for Chinese script contamination; not a language detector.

use std::sync::LazyLock;

use regex::Regex;

use crate::dto::PersonaConfig;

/// Characters that V1 treats as simplified Chinese rather than standard Japanese.
pub const SIMPLIFIED_ONLY: &[char] = &[
    '这', '说', '时', '们', '个', '么', '还', '过', '对', '开', '发', '关', '话', '见', '让', '为',
    '东', '车', '长', '门', '问', '间', '题', '买', '卖', '读', '书', '记', '认', '识', '语', '词',
    '听', '声', '儿', '头', '没', '很', '吗', '呢', '吧', '你', '输', '测', '试', '爱', '觉', '从',
    '样', '种', '应', '该', '现', '实', '际', '电', '脑', '网', '络', '软', '据', '错', '误', '转',
    '换', '简', '单',
];

/// Additional markers, including traditional spellings such as `測試`, in V1 order.
pub const CHINESE_MARKERS: &[&str] = &[
    "测试", "測試", "软件", "軟件", "网络", "網絡", "简体", "簡體", "学习", "學習", "单词", "單詞",
    "日語", "这个", "這個", "什么", "什麼", "可以", "没有", "沒有",
];

static HAN_KANA_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]").unwrap()
});

/// The number of kana in V1's explicit ranges divided by the number of Han,
/// Hiragana or Katakana script characters. Only characters in the denominator
/// can count toward the numerator, and neither count uses Script_Extensions.
pub fn kana_ratio(text: &str) -> f64 {
    if text.is_empty() {
        return 0.0;
    }
    let mut total = 0usize;
    let mut kana = 0usize;
    for ch in HAN_KANA_RE.find_iter(text) {
        total += 1;
        if matches!(
            ch.as_str().chars().next(),
            Some('\u{3040}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{ff66}'..='\u{ff9f}')
        ) {
            kana += 1;
        }
    }
    if total == 0 {
        0.0
    } else {
        kana as f64 / total as f64
    }
}

/// Returns each matching marker once, in marker-list order, using literal substring matching.
pub fn marker_hits(text: &str) -> Vec<&'static str> {
    CHINESE_MARKERS
        .iter()
        .copied()
        .filter(|marker| text.contains(*marker))
        .collect()
}

/// Returns distinct simplified characters in order of first appearance in the input.
pub fn simplified_hits(text: &str) -> Vec<char> {
    let mut hits = Vec::new();
    for ch in text.chars() {
        if SIMPLIFIED_ONLY.contains(&ch) && !hits.contains(&ch) {
            hits.push(ch);
        }
    }
    hits
}

#[derive(Debug, Clone, PartialEq)]
pub struct JapaneseCheck {
    pub ok: bool,
    pub reason: &'static str,
    pub hits: Vec<char>,
    /// Empty when no marker matched or the input was empty (where V1 omits the field).
    pub markers: Vec<&'static str>,
    pub kana_ratio: f64,
}

/// Checks whether a field expected to be Japanese contains V1 contamination markers.
/// `ok == false` does not establish the language, and `ok == true` does not guarantee Japanese.
pub fn check_japanese(text: &str) -> JapaneseCheck {
    // ECMAScript String.trim differs from Rust str::trim (e.g. BOM and NEL).
    let text = text.trim_matches(|ch| {
        matches!(
            ch,
            '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' |
            '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' |
            '\u{205f}' | '\u{3000}' | '\u{feff}'
        )
    });
    let hits = simplified_hits(text);
    let markers = marker_hits(text);
    let kana_ratio = kana_ratio(text);
    let (ok, reason) = if text.is_empty() {
        (false, "empty")
    } else if !hits.is_empty() {
        (false, "simplified-chars")
    } else if !markers.is_empty() {
        (false, "chinese-markers")
    } else if kana_ratio > 0.0 {
        (true, "kana")
    } else {
        (true, "all-kanji")
    };
    JapaneseCheck {
        ok,
        reason,
        hits,
        markers,
        kana_ratio,
    }
}

/// Checks for contamination markers and established Chinese-only phrase shapes.
pub fn looks_chinese(text: &str) -> bool {
    let check = check_japanese(text);
    !check.hits.is_empty()
        || !check.markers.is_empty()
        || (check.kana_ratio == 0.0
            && [
                "我想",
                "我明天",
                "我今天",
                "我是",
                "我喜歡",
                "您好",
                "謝謝",
                "早上好",
            ]
            .iter()
            .any(|phrase| text.contains(phrase)))
}

/// User input can be Chinese even when every character is also used in Japanese.
pub(crate) fn looks_chinese_input(text: &str) -> bool {
    looks_chinese(text)
        || (kana_ratio(text) == 0.0
            && [
                "好累",
                "太累了",
                "好困",
                "有点累",
                "有點累",
                "今天真",
                "今天很",
                "怎麼講",
                "怎麼說",
                "有何區別",
            ]
            .iter()
            .any(|phrase| text.contains(phrase)))
}

/// Like the V1 guard, empty or apparently Chinese text cannot fill a Japanese field.
pub(crate) fn allows_japanese(text: &str) -> bool {
    !text.trim().is_empty() && !looks_chinese(text)
}

/// Exempt the configured proper name from contamination checks on dialogue fields.
pub(crate) fn allows_japanese_for_persona(text: &str, persona: &PersonaConfig) -> bool {
    allows_japanese(text)
        || (!persona.name.is_empty()
            && text.contains(&persona.name)
            && allows_japanese(&text.replace(&persona.name, &persona.reading_kana)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_simplified_chinese() {
        let result = check_japanese("这个式子是全然わからない");
        assert!(!result.ok);
        assert_eq!(result.reason, "simplified-chars");
        assert!(result.hits.contains(&'这'));
    }

    #[test]
    fn blocks_traditional_chinese_phrases() {
        let result = check_japanese("中文輸入測試");
        assert!(!result.ok);
        assert_eq!(result.reason, "chinese-markers");
        assert!(result.markers.contains(&"測試"));
    }

    #[test]
    fn routes_common_shared_kanji_chinese_phrases_without_blocking_japanese() {
        for text in ["我明天想去学校", "您好", "謝謝", "中文輸入測試"] {
            assert!(looks_chinese(text), "{text}");
        }
        for text in ["日本語", "東京駅", "学校", "我思う、ゆえに我あり"] {
            assert!(!looks_chinese(text), "{text}");
        }
    }

    #[test]
    fn input_phrases_do_not_expand_the_output_guard() {
        for text in ["今天好累", "好累", "今天真好"] {
            assert!(looks_chinese_input(text));
            assert!(allows_japanese(text));
        }
    }

    #[test]
    fn allows_all_kanji_japanese() {
        for text in ["日本語", "東京駅", "輸入", "学生", "今日"] {
            let result = check_japanese(text);
            assert!(result.ok, "{text}");
            assert_eq!(result.reason, "all-kanji", "{text}");
        }
    }

    #[test]
    fn allows_japanese_with_kana() {
        let result = check_japanese("学生は学校に行きます");
        assert!(result.ok);
        assert!(result.kana_ratio > 0.0);
        assert_eq!(result.reason, "kana");
    }

    #[test]
    fn does_not_mistake_noise_or_empty_text_for_chinese() {
        assert!(check_japanese("包括、死鼓猟").ok);
        assert_eq!(check_japanese("").reason, "empty");
    }

    #[test]
    fn kana_ratio_counts_only_han_and_kana_scripts() {
        assert_eq!(kana_ratio("日本語のテスト"), 4.0 / 7.0);
        assert_eq!(kana_ratio("abc 123"), 0.0);
    }

    #[test]
    fn preserves_hit_order_and_simplified_precedence_without_a_kana_threshold() {
        let result = check_japanese("あいうえお可以你这个你測試这个测试");
        assert!(!result.ok);
        assert_eq!(result.reason, "simplified-chars");
        assert_eq!(result.hits, ['你', '这', '个', '测', '试']);
        assert_eq!(result.markers, ["测试", "測試", "这个", "可以"]);
        assert!(result.kana_ratio > 0.0);
    }

    #[test]
    fn uses_script_not_script_extensions_and_keeps_explicit_kana_ranges() {
        // The long sound mark and dakuten are excluded (Common or Inherited).
        assert_eq!(kana_ratio("東京ﾃｰｽﾞー\u{3099}"), 0.5);
        // An archaic Katakana letter is in the denominator but outside V1's kana ranges.
        assert_eq!(kana_ratio("あ\u{1b000}"), 0.5);
    }

    #[test]
    fn matches_javascript_trim_and_allows_ascii_noise() {
        let empty = check_japanese(" \u{feff}\u{3000}\n");
        assert!(!empty.ok);
        assert_eq!(empty.reason, "empty");
        assert!(empty.hits.is_empty());
        assert!(empty.markers.is_empty());
        assert_eq!(empty.kana_ratio, 0.0);
        assert_eq!(check_japanese("\u{0085}").reason, "all-kanji");
        assert!(check_japanese("abc 123").ok);
    }
}

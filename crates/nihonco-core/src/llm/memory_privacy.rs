//! Deterministic source and output checks for background memory requests.

use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

fn compact(text: &str) -> String {
    text.nfkc()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

// Keep the M5.4 exclusions and recognize labelled credentials before removing labels
// or truncating the original turn. The foreground chat still receives the user's input.
pub(super) fn sensitive(text: &str) -> bool {
    const MARKERS: &[&str] = &[
        "年龄",
        "年齢",
        "年纪",
        "歲",
        "歳",
        "岁",
        "生日",
        "生年月日",
        "誕生日",
        "住址",
        "地址",
        "住所",
        "账号",
        "帳號",
        "アカウント",
        "密码",
        "密碼",
        "パスワード",
        "暗証番号",
        "password",
        "apikey",
        "api_key",
        "api-key",
        "apiキー",
        "密钥",
        "密鑰",
        "秘钥",
        "验证码",
        "認証コード",
        "病史",
        "診断",
        "诊断",
        "健康状况",
        "宗教",
        "政治倾向",
        "政治傾向",
        "身份证",
        "身分證",
        "マイナンバー",
        "手机号",
        "電話番号",
        "电话号码",
        "邮箱",
        "メールアドレス",
    ];
    static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:sk-[a-z0-9_-]{12,}|bearer[a-z0-9._~+/-]{10,}|[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z]{2,})").unwrap()
    });
    let text = compact(text);
    MARKERS.iter().any(|m| text.contains(m)) || CREDENTIAL.is_match(&text)
}

pub(super) fn only_study_progress(source: &str) -> bool {
    static ZH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:我|今天|今日|昨天|昨日|刚刚|剛剛|又|一共|总共|總共|已经|已經|完成了?)*",
            r"(?:(?:学习|學習|每日|每天)?(?:打卡|签到|簽到)(?:了|成功)?|",
            r"(?:背|背诵|背誦|学|學|记|記|复习|複習|练习|練習|做|刷)(?:了|完了?|过|過)?",
            r"[0-9零〇一二两兩三四五六七八九十百千]+(?:个|個|道)?(?:单词|單詞|词|詞|题|題))$"
        ))
        .unwrap()
    });
    static JA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"^(?:(?:私|僕)[はも])?(?:(?:今日|本日|昨日)[はも]?)?(?:合計|全部で)?",
        r"(?:(?:単語|語彙|漢字|問題)(?:を)?[0-9零〇一二三四五六七八九十百千]+(?:個|語|問|字|つ)?|",
        r"[0-9零〇一二三四五六七八九十百千]+(?:個|問|つ)?(?:の)?(?:単語|語彙|漢字|問題)(?:を)?)",
        r"(?:覚え(?:た|ました)|解(?:いた|きました)|(?:復習|暗記|学習|勉強|練習)(?:した|しました))$"
    )).unwrap()
    });
    source
        .split([
            '。', '！', '？', '，', '、', '.', '!', '?', ',', ';', '；', '\n', '\r',
        ])
        .map(compact)
        .filter(|clause| !clause.is_empty())
        .all(|clause| ZH.is_match(&clause) || JA.is_match(&clause))
}

pub(super) fn eligible_for_extraction(source: &str) -> bool {
    !sensitive(source) && !only_study_progress(source)
}

// A small run-local list catches later quotes with the label removed. It never
// enters a request, database row or error. Clear it with its conversation.
#[derive(Clone, Default)]
pub(super) struct PrivateTerms(std::collections::VecDeque<String>);

impl PrivateTerms {
    pub(super) fn observe(&mut self, text: &str) -> bool {
        if !sensitive(text) {
            return false;
        }
        static ASSIGNED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
            r"(?:密码|密碼|パスワード|password|暗証番号|api[\s_-]?(?:key|キー)|密钥|密鑰|验证码|認証コード|住址|地址|住所|账号|帳號|邮箱|手机号|電話番号|电话号码|メールアドレス)",
            r"\s*(?:是|为|為|は|が|is)?\s*[:=：]?\s*[「『\x22']?([^，。！？、\s「」『』\x22';；]{2,128})"
        )).unwrap()
        });
        static TOKEN: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"[a-z0-9][a-z0-9_.@/+~=-]{3,127}").unwrap());
        let text = text.nfkc().flat_map(char::to_lowercase).collect::<String>();
        let mut changed = false;
        for value in ASSIGNED
            .captures_iter(&text)
            .filter_map(|c| c.get(1))
            .map(|m| {
                m.as_str()
                    .trim_end_matches(['.', '!', '?'])
                    .trim_end_matches("です")
            })
            .chain(TOKEN.find_iter(&text).map(|m| m.as_str()).filter(|s| {
                s.chars()
                    .any(|c| c.is_ascii_digit() || matches!(c, '-' | '_' | '@' | '='))
            }))
        {
            if !value.is_empty() && !self.0.iter().any(|v| v == value) {
                if self.0.len() == 64 {
                    self.0.pop_front();
                }
                self.0.push_back(value.to_owned());
                changed = true;
            }
        }
        changed
    }

    pub(super) fn matches(&self, text: &str) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let text = compact(text);
        self.0.iter().any(|term| text.contains(term.as_str()))
    }
}

fn comparable(text: &str) -> String {
    text.nfkc()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

// Compare against the bounded candidate's windows, scanning each input only once.
// Permit short shared facts (places, dates, names). Reject whole utterances and
// long contiguous spans even when surrounded by invented introductory text.
pub(super) fn obvious_copy<'a>(
    summary: &str,
    mut originals: impl Iterator<Item = &'a str>,
) -> bool {
    const SPAN: usize = 18;
    let summary = comparable(summary);
    let chars: Vec<char> = summary.chars().collect();
    let windows: HashSet<&[char]> = chars.windows(SPAN).collect();
    originals.any(|text| {
        let source = comparable(text);
        let chars: Vec<char> = source.chars().collect();
        (chars.len() >= 4 && source == summary)
            || (chars.len() >= 8 && summary.contains(&source))
            || chars.windows(SPAN).any(|w| windows.contains(w))
    })
}

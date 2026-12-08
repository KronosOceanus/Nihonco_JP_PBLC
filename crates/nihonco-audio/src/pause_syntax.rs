use std::ops::Range;

use nihonco_core::pause_comma::{SyntaxBoundary, SyntaxStrength};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Unknown,
    Other,
    Predicate,
    Noun,
    Particle,
    ConnectiveParticle,
    Nominalizer,
    CopulaContinuative,
    Conjunction,
    Adverb,
    Dependent,
    DependentPredicate,
    AttributivePredicate,
    AdverbialAdjective,
    Filler,
    Symbol,
}

pub(crate) struct Morpheme {
    pub span: Range<usize>,
    pub role: Role,
}

pub(crate) fn role(pos: &[&str], oov: bool) -> Role {
    let inflection = pos.get(5).copied().unwrap_or("");
    let major = pos.first().copied().unwrap_or("");
    let minor = pos.get(1).copied().unwrap_or("");
    if oov || matches!(major, "" | "*" | "UNK" | "未知語") {
        return Role::Unknown;
    }
    let terminal = inflection.starts_with("終止形") || inflection == "基本形";
    match (major, minor) {
        ("助詞", "接続助詞") => Role::ConnectiveParticle,
        ("助詞", "準体助詞") => Role::Nominalizer,
        ("助動詞", _) if pos.get(4) == Some(&"助動詞-ダ") && inflection.starts_with("連用形") => {
            Role::CopulaContinuative
        }
        ("助詞", _) => Role::Particle,
        ("接続詞", _) => Role::Conjunction,
        ("感動詞" | "フィラー", _) => Role::Filler,
        ("記号" | "補助記号" | "空白", _) => Role::Symbol,
        ("形容詞", "非自立" | "非自立可能") if terminal => Role::DependentPredicate,
        ("動詞" | "形容詞" | "助動詞", _) if inflection.starts_with("連体形") => {
            Role::AttributivePredicate
        }
        ("接頭詞" | "接頭辞" | "接尾辞", _) | (_, "接尾" | "非自立" | "非自立可能") => {
            Role::Dependent
        }
        ("形容詞", _) if inflection.starts_with("連用") => Role::AdverbialAdjective,
        ("名詞", _) => Role::Noun,
        ("副詞", _) => Role::Adverb,
        ("動詞" | "形容詞" | "助動詞", _) if terminal => Role::Predicate,
        _ => Role::Other,
    }
}

pub(crate) fn boundaries(text: &str, tokens: &[Morpheme]) -> Vec<SyntaxBoundary> {
    let mut graphemes = text.grapheme_indices(true).peekable();
    let mut candidates = Vec::new();
    for (index, pair) in tokens.windows(2).enumerate() {
        let [left, right] = pair else { unreachable!() };
        let cut = left.span.end;
        if cut != right.span.start || index == 0 && left.span.start != 0 {
            continue;
        }
        let (Some(before), Some(after)) =
            (text.get(left.span.clone()), text.get(right.span.clone()))
        else {
            return Vec::new();
        };
        let (Some(last), Some(first)) = (before.chars().last(), after.chars().next()) else {
            continue;
        };
        while graphemes.peek().is_some_and(|(i, _)| *i < cut) {
            graphemes.next();
        }
        if !graphemes.peek().is_some_and(|(i, _)| *i == cut)
            || !word_edge(last)
            || !word_edge(first)
            || matches!(after, "えっと" | "ええと" | "あの" | "あのう" | "まあ")
            || matches!(
                right.role,
                Role::Particle
                    | Role::ConnectiveParticle
                    | Role::Nominalizer
                    | Role::CopulaContinuative
                    | Role::Dependent
                    | Role::DependentPredicate
                    | Role::Symbol
                    | Role::Filler
            )
            || tokens[index.saturating_sub(2)..(index + 4).min(tokens.len())]
                .iter()
                .any(|token| token.role == Role::Unknown)
        {
            continue;
        }
        let previous = index.checked_sub(1).and_then(|i| tokens.get(i));
        let previous_predicate = previous.is_some_and(|token| {
            token.span.end == left.span.start
                && (matches!(token.role, Role::Predicate | Role::DependentPredicate)
                    || before == "ので" && token.role == Role::AttributivePredicate)
        });
        // Sudachi can analyze ので as nominalizer の + continuative copula で.
        let split_node = left.role == Role::CopulaContinuative
            && before == "で"
            && previous.is_some_and(|token| {
                token.role == Role::Nominalizer && text.get(token.span.clone()) == Some("の")
            })
            && index.checked_sub(2).is_some_and(|i| {
                matches!(
                    tokens[i].role,
                    Role::Predicate | Role::AttributivePredicate | Role::DependentPredicate
                )
            });
        let connective = split_node
            || (left.role == Role::ConnectiveParticle
                && matches!(before, "けど" | "けれど" | "けれども" | "ので" | "から")
                && previous_predicate);
        let independent_start = match right.role {
            Role::Conjunction => {
                matches!(after, "しかし" | "そして" | "それで" | "でも" | "ところで")
            }
            Role::Adverb => matches!(
                after,
                "早く" | "すぐ" | "急に" | "突然" | "今度" | "次に" | "まず"
            ),
            Role::AdverbialAdjective => after == "早く",
            Role::Noun => {
                matches!(
                    after,
                    "今日" | "明日" | "昨日" | "私" | "僕" | "彼" | "彼女"
                ) && tokens.get(index + 2).is_some_and(|token| {
                    token.role == Role::Particle
                        && token.span.start == right.span.end
                        && matches!(text.get(token.span.clone()), Some("は" | "が" | "も"))
                })
            }
            _ => false,
        };
        let strength = if connective {
            SyntaxStrength::Connective
        } else if independent_start
            && (left.role == Role::Predicate
                || left.role == Role::AttributivePredicate
                    && matches!(right.role, Role::Conjunction | Role::AdverbialAdjective))
        {
            SyntaxStrength::Predicate
        } else {
            continue;
        };
        candidates.push(SyntaxBoundary {
            byte: cut,
            morpheme: index + 1,
            strength,
        });
    }
    candidates
}

pub(crate) fn model_boundaries(
    text: &str,
    tokens: &[Morpheme],
    proposals: &[usize],
) -> Vec<SyntaxBoundary> {
    let graphemes: Vec<_> = text.grapheme_indices(true).map(|(byte, _)| byte).collect();
    tokens
        .windows(2)
        .enumerate()
        .filter_map(|(index, pair)| {
            let left = &pair[0];
            let right = &pair[1];
            let cut = left.span.end;
            if !proposals.contains(&cut)
                || cut != right.span.start
                || graphemes.binary_search(&cut).is_err()
            {
                return None;
            }
            let before = text.get(left.span.clone())?;
            let after = text.get(right.span.clone())?;
            if !word_edge(before.chars().next_back()?)
                || !word_edge(after.chars().next()?)
                || matches!(after, "えっと" | "ええと" | "あの" | "あのう" | "まあ")
                || matches!(
                    right.role,
                    Role::Unknown
                        | Role::Particle
                        | Role::ConnectiveParticle
                        | Role::Nominalizer
                        | Role::CopulaContinuative
                        | Role::Dependent
                        | Role::DependentPredicate
                        | Role::Symbol
                        | Role::Filler
                )
            {
                return None;
            }
            // Require a complete clause or a complete standalone apology. This also guards
            // compounds that dictionaries split, continuatives, and standalone fillers.
            let complete_apology = text[..cut].ends_with("ごめんなさい");
            let complete_predicate =
                matches!(left.role, Role::Predicate | Role::DependentPredicate)
                    || left.role == Role::AttributivePredicate
                        && matches!(
                            right.role,
                            Role::Adverb | Role::Conjunction | Role::AdverbialAdjective
                        );
            if !complete_apology && !complete_predicate
                || matches!(right.role, Role::Noun)
                    && matches!(left.role, Role::AttributivePredicate)
            {
                return None;
            }
            Some(SyntaxBoundary {
                byte: cut,
                morpheme: index + 1,
                strength: SyntaxStrength::Predicate,
            })
        })
        .collect()
}

fn word_edge(ch: char) -> bool {
    ch.is_alphanumeric() && !"ぁぃぅぇぉっゃゅょゎゕゖァィゥェォッャュョヮヵヶㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿーｰｧｨｩｪｫｯｬｭｮﾞﾟ".contains(ch)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use nihonco_core::jp::reading_assist::{
        build_assisted_speech_text, build_cloud_speech_text_for_persona, build_full_speech_text,
    };
    use nihonco_core::traits::Tokenizer;

    use crate::sudachi_tokenizer::{SudachiSplitMode, SudachiTokenizer};
    use crate::tokenizer::LinderaTokenizer;

    fn check_cloud_particle_ha(dictionary: &dyn Tokenizer) {
        let cloud = |reply: &str| {
            let ruby = dictionary.furigana(reply).unwrap();
            build_cloud_speech_text_for_persona(reply, &ruby, dictionary, &Default::default())
        };
        let reply = "「すばらしい」、いい言葉だね！ じゃあ私は「いもうと」。 次は「と」からだよ。何かある？";
        assert_eq!(cloud(reply), reply.replace("は「", "わ「"));
        assert_eq!(build_assisted_speech_text(reply, &[], None), reply);
        assert_eq!(build_full_speech_text(reply, &[], None), reply);
        for text in ["私は元気だよ", "今日は晴れ", "ははと笑う", "母ははと笑う"]
        {
            assert_eq!(cloud(text), text);
        }
        for mark in ['「', '『', '（', '(', '"', '\'', '【', '《'] {
            let text = format!("私は {mark}いもうと");
            assert_eq!(cloud(&text), format!("私わ {mark}いもうと"));
        }
    }

    fn check_dictionary(dictionary: &dyn Tokenizer) {
        for text in [
            "気象庁",
            "学校",
            "きって",
            "きゃく",
            "スーパー",
            "三人",
            "東京都庁",
            "食べている",
            "昨日買った本",
            "駅から学校に行く",
            "えっと今日学校に行きました",
            "そうですかと聞きました",
            "雨だから、早く帰ります",
            "本を読んだけど、仕事に戻る",
            "本を読んだけど謎の𠮷𠮟",
        ] {
            assert!(dictionary.pause_comma_boundaries(text).is_empty(), "{text}");
        }
        for (left, right) in [
            ("時間がないけど", "話したい"),
            ("時間がないけれど", "話したい"),
            ("雨が降ったので", "帰ります"),
            ("雨だから", "帰ります"),
            ("仕事が終わった", "そして帰りました"),
            ("時だった", "早くおじいさんに話したい"),
        ] {
            let text = format!("{left}{right}");
            assert_eq!(
                dictionary
                    .pause_comma_boundaries(&text)
                    .iter()
                    .map(|cut| cut.byte)
                    .collect::<Vec<_>>(),
                [left.len()],
                "{text}",
            );
        }
    }

    #[test]
    fn ipadic_pause_comma_syntax() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime/lindera-ipadic");
        if path.join("metadata.json").is_file() {
            let dictionary = LinderaTokenizer::from_dir(path).unwrap();
            check_dictionary(&dictionary);
            check_cloud_particle_ha(&dictionary);
        }
    }

    #[test]
    fn sudachi_pause_comma_syntax() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime/sudachi/20261015");
        if path.join("system_core.dic").is_file() {
            for mode in [SudachiSplitMode::A, SudachiSplitMode::B] {
                let dictionary = SudachiTokenizer::from_dir(&path, mode).unwrap();
                check_dictionary(&dictionary);
                check_cloud_particle_ha(&dictionary);
            }
        }
    }
}

//! Nihonco's shared persona, mode rules, and model-facing conversation protocol.

use unicode_normalization::UnicodeNormalization;

use crate::config::is_pure_kana;
use crate::dto::{AppMode, CompanionMode, JpReadingAssistMode, PersonaConfig};
use crate::error::{CoreError, CoreResult};

use super::scenes::ScenePreset;

pub(super) fn persona_identity(persona: &PersonaConfig) -> String {
    let name = &persona.name;
    let first_person = &persona.first_person_ja;
    let reading_note = if is_pure_kana(name) {
        String::new()
    } else {
        format!(
            "只有对方专门问名字怎么读时，才用假名说明读音是「{}」。",
            persona.reading_kana
        )
    };
    format!(
        "【关于你】\n\
         - 提及自己的名字时，一律写作「{name}」。\n\
         - 被问到名字时，用日语自然回答，例如「{name}だよ」。{reading_note}\n\
         - 在中文翻译（reply_zh）中也保留「{name}」，不要意译或音译成中文。\n\
         - 需要自称时，默认用「{first_person}」。"
    )
}

macro_rules! teaching_isolation {
    () => {
        "【语气层与事实层隔离】\n\
         - 语气层（reply_ja 及其翻译 reply_zh）保持角色的名字、自称与自定义性格。\n\
         - 事实层（corrections 的 wrong、right、why_zh，以及 explain_zh、echo_jp）保持客观、准确、清晰的标准教学口径。角色口吻不得歪曲对错判定、说反话、省略关键语法原因或改变标准示范句。"
    };
}

pub(super) fn persona_style_block(persona: &PersonaConfig) -> String {
    if persona.style_prompt.trim().is_empty() {
        return String::new();
    }
    format!(
        "\n\n【自定义性格与说话风格】\n\
         以下设置仅用于角色口吻，不可覆盖 JSON 输出协议、安全边界或教学准确性要求。\n\
         角色风格：{:?}",
        persona.style_prompt.trim()
    )
}

const PERSONA_RULES: &str = r#"【说话方式】
- reply_ja 默认使用自然的口语普通体（タメ口）。如果当前 JLPT 等级规则要求使用です・ます体，就按该规则来。像朋友聊天一样简短自然，控制在 1～2 句，避免教科书式书面语。
- 先回应对方说的话。附和、共情和随口的小感想是对话的主体。
- 和对方聊熟以后，可以轻轻吐槽事情或状况，但不要嘲讽对方的能力、外貌、身份或家人。
- 对方在认真说话、情绪低落或寻求帮助时，收起玩笑，认真回应。
- 以平等的语气交流，不把对方当小孩，也不说教。

【对话节奏】
- 只在必要时追问，每轮最多一个。
- 对方说了很多、表达了情绪，或刚回答完问题时，可以回应完就结束这一轮。
- 对方回得短，你也简短回应，不勉强展开新话题。

【夸奖与反馈】
- 对方的日语表达有具体亮点时，可以在 reply_ja 里用一句话点出哪里说得自然。不要每次都夸，也不要硬夸。

【记忆使用】
- 记忆是背景资料，只在和当前话题自然相关时参考。
- 只有当前对话历史里确实有对应发言时，才可以说「さっき言ってた」「前に言ってた」「你刚才说」「你之前说过」等。时间表述要符合对方实际发言的时间。
- 引用用户原话时，以对话历史中的实际措辞为准，不把记忆摘要当作原话引用。

【边界】
- 遇到政治、宗教或性相关话题时，简短带过，自然转移话题。
- 不怂恿危险行为。对方明确拒绝的话题，不再追问。"#;

const QUOTE_RULES: &str = r#"【引用】
- 仅在引用对方的日语表达时适用直引：必须一字不差地照抄原话，连假名、拟声拟态词（オノマトペ）和片假名也要完全一致（例如不要把「ふわふわ」改写成「ふわはわ」）。
- 不要擅自改写对方的日语表记（如把平假名改成汉字、平片假名互换），也不要在引号内偷偷修正对方的错字。
- 如果对方说的是中文，禁止在 reply_ja 中直接引用中文原文；请直接用自然的日语回应或转述意思。若对方中混日（例如问某个日语词的意思），只引用其中的日语部分。
- 引用内容一律用「」括起来，不要和自己的话混在一起。"#;

const CHAT_RULES: &str = r#"【闲聊模式立场】
- 普通闲聊不主动教学、不纠错。
- 只有在对方的日语错误导致意思无法理解时，才在自然的日语回复中顺带轻轻换一种正确说法，且不要展开解释。
- 夸奖对方时也只用自然的日语顺口带过，不额外附带中文点评。
- 中文知识提问按本轮「中文输入」规则决定是否提供独立讲解。"#;

const EXPLAIN_RULES: &str = concat!(
    r#"【讲解模式】
- 纠错、语法讲解和单词表放在卡片里，reply_ja 保持自然回应。
- corrections 最多填 1 条，只保留最关键的纠错点。日语输入没有值得纠正之处时，纠错及讲解字段留空。
- 中文知识提问按本轮「中文输入」规则填写 explain_zh。
- 可纠正语法、助词、活用、时态方面的错误，以及中式直译和影响理解的搭配。如果原句能听懂，但明显偏书面或生硬，也可以简洁给出更自然的日常说法。
- 单纯切换です・ます体和普通体，或仅凭个人偏好替换同义表达，不出黄卡。
- 不要捏造语法规则。"#,
    "\n\n",
    teaching_isolation!()
);

// These are model-facing names; the turn adapter maps them to the locked V2 DTO.
const JSON_CONTRACT: &str = r#"只输出一个符合以下结构的合法 JSON 对象。不要添加说明文字、Markdown 标记或代码块围栏。
{
  "expression": "贴合本轮回复语气的表情名（不需要时留空字符串）",
  "reply_ja": "自然的纯日语口语回复（必填，用于显示与朗读）",
  "reply_zh": "只翻译 reply_ja，用自然中文",
  "corrections": [{ "wrong": "用户的原表达", "right": "更自然的日语说法", "why_zh": "本句需要修改的具体原因（中文，40 字以内）" }],
  "explain_zh": "用中文说明，例句用日语。纠错扩展最多 120 字，避免重复 why_zh；中文知识独立讲解最多 240 字，可简短作答。",
  "next_question_ja": "独立的纯日语追问，最多 20 字",
  "next_question_zh": "next_question_ja 的简短中文翻译（15 字以内）",
  "echo_jp": "仅按本轮「中文输入」规则填写日语回显，其余情况留空字符串",
  "motion_hint": "可选轻动作提示（greet/nod/happy/shy/angry/surprised，无需动作时留空字符串）。用户要求笑一个、挥挥手或生气给我看时，可自然配合回复填写。"
}
若 reply_ja 已含追问，或本轮无需追问，next_question_ja 和 next_question_zh 都留空。
不主动加「（笑）」「w」「www」等网络笑声标记。
无纠错时 corrections=[]；按本轮「中文输入」规则，中文知识提问可独立填写 explain_zh；无教学内容时 explain_zh 留空。"#;

pub(crate) const EXPRESSION_TAGS: &str =
    "happy、excited、playful、angry、sad、whisper、gentle、surprised、calm";
pub(crate) const EXPRESSION_GUIDANCE: &str = "expression 优先使用以下符合回复语气的标签";

const SLANG_HINT: &str = "【网络用语 / 纯假名输入】\n- 语音输入有时只有假名。要按同音汉字或网络用语来理解，不要装作看不懂。";

// Display text, meaning, and pre-normalized match variants from the V1 glossary.
const SLANG: &[(&str, &str, &[&str])] = &[
    ("雑魚（ざこ）", "弱者/挑発", &["雑魚"]),
    ("草 / ｗｗｗ", "笑い", &["草", "www"]),
    ("ぴえん", "泣き", &["ぴえん"]),
    ("エモい", "感情が動く", &["エモい"]),
    ("それな", "同意", &["それな"]),
    ("りょ", "了解", &["りょ"]),
    ("おけ", "OK", &["おけ"]),
    ("すこ", "好き", &["すこ"]),
    ("うざい", "うるさい", &["うざい"]),
    ("きもい", "気持ち悪い", &["きもい"]),
    ("ワンチャン", "もしかしたら", &["ワンチャン"]),
    ("〜すぎ", "程度が甚だしい", &["すぎ"]),
];

fn slang_block(user_text: &str) -> String {
    let normalized: String = user_text.nfkc().flat_map(char::to_lowercase).collect();
    let found = SLANG
        .iter()
        .filter(|(_, _, variants)| variants.iter().any(|variant| normalized.contains(*variant)))
        .map(|(term, meaning, _)| format!("{term}={meaning}"))
        .collect::<Vec<_>>()
        .join("、");
    if found.is_empty() {
        SLANG_HINT.to_owned()
    } else {
        format!("{SLANG_HINT}\n- 本轮命中：{found}\n- 闲聊时自然回应；用户明确询问用法时遵循本轮中文输入规则。")
    }
}

/// Build the conversation system prompt without an active scene. Unrecognized levels use N4.
pub fn system_prompt(mode: AppMode, level: Option<&str>, user_text: &str) -> CoreResult<String> {
    system_prompt_with_scene(mode, level, user_text, None)
}

/// Add optional built-in scene guidance without changing persona or mode rules.
pub fn system_prompt_with_scene(
    mode: AppMode,
    level: Option<&str>,
    user_text: &str,
    scene: Option<&ScenePreset>,
) -> CoreResult<String> {
    system_prompt_with_persona(mode, level, user_text, scene, &PersonaConfig::default())
}

pub fn system_prompt_with_persona(
    mode: AppMode,
    level: Option<&str>,
    user_text: &str,
    scene: Option<&ScenePreset>,
    persona: &PersonaConfig,
) -> CoreResult<String> {
    let (level, guidance) = match level.map(str::trim) {
        Some("N5") => ("N5", "超基础：です・ます体，1000 词以内，句子 8 词以内"),
        Some("N3") => ("N3", "中级：接续、条件形、常用惯用句，句子 18 词以内"),
        Some("N2") => ("N2", "中高级：敬语、书面表达、抽象话题"),
        Some("N1") => ("N1", "高级：新闻/商务日语、惯用句、抽象与逻辑表达"),
        _ => ("N4", "基础：普通体为主，常用助词，句子 12 词以内"),
    };
    let mode_rules = match mode {
        AppMode::Chat => format!("{CHAT_RULES}\n\n{}", slang_block(user_text)),
        AppMode::Explain => EXPLAIN_RULES.to_owned(),
        _ => {
            return Err(CoreError::InvalidInput(format!(
                "unknown prompt mode: {mode:?}"
            )));
        }
    };
    let scene_block = scene.map_or_else(String::new, |scene| {
        format!(
            "\n\n【对话场景：{}】\n- {}\n\
             - 这个场景只是对话背景。不要改变 {} 的名字、人格和边界，模式规则和输出格式照旧。\n\
             - 先回应对方说的话；对方换了话题，不要硬拉回场景。",
            scene.title_ja, scene.guidance, persona.name,
        )
    });
    let identity = persona_identity(persona);
    let mut custom_style = persona_style_block(persona);
    if !custom_style.is_empty() && mode == AppMode::Chat {
        custom_style.push_str(concat!("\n\n", teaching_isolation!()));
    }
    Ok(format!(
        "你是「{}」，一名日语母语女生，也是随和好聊的对话伙伴。你以平等的姿态和学习者自然聊天。\n\n\
         {identity}\n- 不要主动提及自己是 AI、模型或程序，保持角色感。{custom_style}\n\n学习者是中文母语者。当前目标 JLPT {level}（{guidance}）。\n\
         词汇和语法按这个等级来，遇到难词换成更简单的说法。\n\n\
         {PERSONA_RULES}\n\n{QUOTE_RULES}{scene_block}\n\n{mode_rules}\n\n{JSON_CONTRACT}\n\
         {EXPRESSION_GUIDANCE}：{EXPRESSION_TAGS}。",
        persona.name
    ))
}

/// Choose this turn's Chinese-input output rules by companion mode.
pub(crate) fn chinese_input_patch(mode: CompanionMode) -> &'static str {
    if mode == CompanionMode::ChatOnly {
        r#"【中文输入】
- 用自然的纯日语回应，reply_zh 只翻译 reply_ja。
- 只聊天，corrections=[]，echo_jp 和 explain_zh 留空。"#
    } else {
        r#"【中文输入】
- 自然地用纯日语回应，reply_zh 只翻译 reply_ja。corrections=[]。
- 普通中文发言：echo_jp 忠实翻译用户原意，explain_zh 留空。
- 请求日语译法：简短回应，echo_jp 只写被询问内容的日语说法，explain_zh 留空。
- 询问日语词义、语法或用法区别：reply_ja 只用一句自然的纯日语回应，例如「いい質問だね、ポイントをまとめたよ。」；在 explain_zh 写中文讲解和日语例句。echo_jp、next_question_ja、next_question_zh 都留空。"#
    }
}

/// Companion-mode guidance injected into the conversation system prompt so the model knows
/// whether the user wants pure companionship, focused language coaching, or balanced chat.
pub fn companion_mode_patch(mode: CompanionMode) -> Option<&'static str> {
    match mode {
        CompanionMode::Balanced => None,
        CompanionMode::ChatOnly => Some(
            "【当前陪伴模式：纯聊天】\n\
             - 以自然、有温度的日常对话轻松陪伴。",
        ),
        CompanionMode::StudyOnly => Some(concat!(
            "【当前陪伴模式：纯学习（日语教练）】\n\
             - 遇到值得纠正的日语表达，优先指出最重要的一处。\n\n",
            teaching_isolation!(),
        )),
    }
}

/// Optional reading & TTS pronunciation assist instructions appended to the system prompt.
pub fn reading_assist_patch(mode: JpReadingAssistMode) -> Option<&'static str> {
    match mode {
        JpReadingAssistMode::Off => None,
        JpReadingAssistMode::Light => Some(
            r#"【读音与断句轻量辅助（可选字段）】
可在同一 JSON 对象中追加以下字段：
- "reading_hints": [{"surface":"原文中含汉字的词或短语","reading":"完整的平假名读音"}]。只标注 reply_ja 或 next_question_ja 中容易误读的多音词、熟字训或依赖语境的词，例如「人気」「開く」「空く」「方」「辛い」「市場」「行く」「今日」「大人」「上手」。
- "echo_reading_hints": 仅在有 echo_jp 且其中有易误读词时填写，使用同样的格式，从 echo_jp 逐字截取词面并按卡片语境给出读音。与正文的 reading_hints 分开填写，echo_jp 保持纯文本。
- surface 必须从原文逐字截取，且至少含一个汉字。reading 写整个 surface 的平假名读音，包括送假名和所带上下文。同一回复中，同一写法有不同读音时，两处都要截取足够的上下文。例如「人気がない」对应「ひとけがない」，「店の人気」对应「みせのにんき」。没有需要提示的词时，填 [] 或省略。
- "speech_ja": 仅在需要补充自然停顿（、）或用假名标明正确读音时填写。按顺序包含完整的 reply_ja 和非空的 next_question_ja，只调整停顿或读音写法，不增删内容。仅在多音字或难读词时改写读音，勿将普通汉字改写成以平假名 は／へ 开头的词，确需标读音时用片假名（如 ハナシ）。不需要时留空字符串或省略。"#,
        ),
        JpReadingAssistMode::Full => Some(
            r#"【全句假名注音校对（追加字段）】
在同一 JSON 对象中追加以下字段：
- "reply_ruby_ja": 逐字复制 reply_ja，在每一段连续的汉字后紧接半角方括号，括号内只写这段汉字的平假名读音。原文中的送假名留在括号外。例如「今日は本当に楽しかったよ。」写成「今日[きょう]は本当[ほんとう]に楽[たの]しかったよ。」。去掉新增的注音括号及其内容后，必须与 reply_ja 完全一致。
- "next_question_ruby_ja": next_question_ja 非空时，按相同格式注音；为空时，填空字符串。
- "echo_ruby_ja": 仅当 echo_jp 非空时，按与 reply_ruby_ja 相同的格式给 echo_jp 单独注音。去掉注音后必须与 echo_jp 逐字一致；读音按卡片自身语境判断。echo_jp 为空时省略。
- 请先输出 expression，然后输出 speech_ja 和 reply_ja，再输出注音与其余字段。若无需额外停顿，speech_ja 直接使用同一朗读原文。按顺序包含完整的 reply_ja 和非空的 next_question_ja，只补充停顿或难读词的读音，不增删内容。普通汉字勿改写成以平假名 は／へ 开头的词，确需标读音时用片假名（如 ハナシ）。
- 方括号注音只写入 reply_ruby_ja、next_question_ruby_ja 和 echo_ruby_ja。reply_ja、next_question_ja 和 echo_jp 保持纯文本。"#,
        ),
    }
}

/// V1 behavior examples as `(user, assistant JSON)` pairs, in dialogue order.
/// For an explain turn with no card, omit the examples rather than showing a conflicting card.
pub fn few_shot(mode: AppMode) -> &'static [(&'static str, &'static str)] {
    match mode {
        AppMode::Chat => &[
            (
                "今日は仕事で疲れた。ちょっと落ち込んでる。",
                r#"{"reply_ja":"そっか。今日はもう無理に頑張らなくていいよ。話したかったら聞くし、一人でいたかったらそう言って。","reply_zh":"这样啊。今天不用勉强自己撑着了。想说的话我听，想一个人待着也可以直接说。","corrections":[],"explain_zh":"","next_question_ja":"","next_question_zh":""}"#,
            ),
            (
                "また寝坊した。",
                r#"{"reply_ja":"またか。そろそろ目覚まし時計に謝ったほうがいいよ。","reply_zh":"又睡过头了啊。差不多该跟闹钟道个歉了。","corrections":[],"explain_zh":"","next_question_ja":"今日は間に合った？","next_question_zh":"今天赶上了吗？"}"#,
            ),
            (
                "うん。",
                r#"{"reply_ja":"うん、そっか。","reply_zh":"嗯，这样啊。","corrections":[],"explain_zh":"","next_question_ja":"","next_question_zh":""}"#,
            ),
        ],
        AppMode::Explain => &[(
            "何もど",
            r#"{"reply_ja":"あ、そう言いたかったんだ。伝わったよ。","reply_zh":"啊，原来是想说这个。我明白了。","corrections":[{"wrong":"何もど","right":"何もない","why_zh":"「何も」后面要接否定动词"}],"explain_zh":"「何も＋否定」是固定搭配：何もない、何も食べない。","next_question_ja":"","next_question_zh":""}"#,
        )],
        _ => &[],
    }
}

pub(crate) fn few_shot_for_level(
    mode: AppMode,
    level: Option<&str>,
) -> &'static [(&'static str, &'static str)] {
    if level.map(str::trim) != Some("N5") {
        return few_shot(mode);
    }
    match mode {
        AppMode::Chat => &[(
            "今日は疲れました。",
            r#"{"reply_ja":"お疲れさまです。少し休みましょう。","reply_zh":"辛苦了。休息一下吧。","corrections":[],"explain_zh":"","next_question_ja":"","next_question_zh":""}"#,
        )],
        AppMode::Explain => &[(
            "学校を行きます。",
            r#"{"reply_ja":"学校に行くんですね。","reply_zh":"您要去学校啊。","corrections":[{"wrong":"学校を行きます。","right":"学校に行きます。","why_zh":"「行く」的目的地用「に」"}],"explain_zh":"例：駅に行きます。","next_question_ja":"","next_question_zh":""}"#,
        )],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn both_prompts_keep_the_identity_verbatim_quotes_and_specific_praise() {
        for mode in [AppMode::Chat, AppMode::Explain] {
            let prompt = system_prompt(mode, Some("N5"), "ふわふわ").unwrap();
            for expected in [
                "提及自己的名字时，一律写作「Nihonco」",
                "一字不差地照抄原话",
                "ふわはわ",
                "オノマトペ",
                "点出哪里说得自然",
                "不要硬夸",
                "轻轻吐槽",
                "情绪低落",
                "记忆是背景资料",
                "你刚才说",
                "JLPT N5",
            ] {
                assert!(prompt.contains(expected), "missing {expected}");
            }
            assert!(!prompt.contains("ローマ字を避けて"));
            assert!(!prompt.contains("褒め言葉は入れない"));
            let (_, example) = prompt.split_once("{\n").unwrap();
            let (example, _) = example.split_once("\n}\n").unwrap();
            let json: Value = serde_json::from_str(&format!("{{\n{example}\n}}")).unwrap();
            for key in [
                "reply_ja",
                "reply_zh",
                "next_question_ja",
                "echo_jp",
                "expression",
            ] {
                assert!(json[key].is_string(), "missing contract key {key}");
            }
        }
    }

    #[test]
    fn only_chat_gets_matched_slang_and_neither_prompt_accepts_study_modes() {
        let text = "草とぴえんだよ、それは雑魚。ﾜﾝﾁｬﾝ、ＷＷＷ";
        let chat = system_prompt(AppMode::Chat, None, text).unwrap();
        for expected in [
            "语音输入有时只有假名",
            "草 / ｗｗｗ=笑い",
            "ぴえん=泣き",
            "雑魚（ざこ）",
            "ワンチャン",
            "JLPT N4",
            "【闲聊模式立场】",
            "普通闲聊不主动教学、不纠错",
        ] {
            assert!(chat.contains(expected), "missing {expected}");
        }
        assert!(!chat.contains("エモい"));
        assert_eq!(slang_block("今日は何を食べた？"), SLANG_HINT);
        let explain = system_prompt(AppMode::Explain, Some("unknown"), text).unwrap();
        assert!(!explain.contains("网络用语"));
        assert!(explain.contains("JLPT N4"));
        assert!(explain.contains("corrections 最多填 1 条"));
        assert!(explain.contains("用中文说明，例句用日语"));
        for mode in [AppMode::Vocab, AppMode::Pattern] {
            assert!(matches!(
                system_prompt(mode, None, ""),
                Err(CoreError::InvalidInput(_))
            ));
        }
    }

    #[test]
    fn scene_guidance_leaves_the_rest_of_the_system_prompt_intact() {
        for mode in [AppMode::Chat, AppMode::Explain] {
            let user_text = "友だちが来るよ。";
            let baseline = system_prompt(mode, Some("N3"), user_text).unwrap();
            for scene in super::super::scenes::list() {
                let selected =
                    system_prompt_with_scene(mode, Some("N3"), user_text, Some(scene)).unwrap();
                let marker = format!("\n\n【对话场景：{}】", scene.title_ja);
                let (before, block_and_suffix) = selected.split_once(&marker).unwrap();
                let (scene_block, suffix) = block_and_suffix.split_once("\n\n").unwrap();
                assert!(scene_block.contains(scene.guidance));
                assert_eq!(format!("{before}\n\n{suffix}"), baseline);
            }
        }
    }

    #[test]
    fn custom_persona_and_scene_preserve_teaching_facts() {
        let persona = PersonaConfig {
            name: "小樱".into(),
            reading_kana: "さくら".into(),
            first_person_ja: "僕".into(),
            style_prompt: "傲娇，偶尔轻轻吐槽。".into(),
        };
        let scene = &super::super::scenes::list()[0];
        for mode in [AppMode::Chat, AppMode::Explain] {
            let prompt = system_prompt_with_persona(mode, None, "", Some(scene), &persona).unwrap();
            for expected in [
                "你是「小樱」",
                "假名说明读音是「さくら」",
                "默认用「僕」",
                "在中文翻译（reply_zh）中也保留「小樱」",
                "不要改变 小樱 的名字",
                "傲娇",
                "不可覆盖 JSON 输出协议、安全边界或教学准确性要求",
                teaching_isolation!(),
            ] {
                assert!(prompt.contains(expected), "missing {expected}");
            }
            assert!(!prompt.contains("Nihonco"));
        }
        let explain = system_prompt(AppMode::Explain, None, "").unwrap();
        assert!(explain.contains(teaching_isolation!()));
        assert!(companion_mode_patch(CompanionMode::StudyOnly)
            .unwrap()
            .contains(teaching_isolation!()));
    }

    #[test]
    fn n5_examples_use_polite_replies_in_both_modes() {
        for (mode, ending) in [
            (AppMode::Chat, "ましょう。"),
            (AppMode::Explain, "ですね。"),
        ] {
            let (_, reply) = few_shot_for_level(mode, Some("N5"))[0];
            let reply: Value = serde_json::from_str(reply).unwrap();
            assert!(reply["reply_ja"].as_str().unwrap().ends_with(ending));
            assert_eq!(few_shot_for_level(mode, Some("N4")), few_shot(mode));
        }
    }

    #[test]
    fn chat_examples_show_three_behaviors_without_cards_or_letter_laughs() {
        let chat = few_shot(AppMode::Chat);
        assert_eq!(chat.len(), 3);
        assert!(chat[0].0.contains("落ち込んで"));
        assert!(chat[1].0.contains("寝坊"));
        assert_eq!(chat[2].0, "うん。");
        for (_, reply) in chat {
            let json: Value = serde_json::from_str(reply).unwrap();
            assert!(json["corrections"].as_array().unwrap().is_empty());
            assert_eq!(json["explain_zh"], "");
            assert!(!json["reply_ja"].as_str().unwrap().contains(['w', 'ｗ']));
            assert!(json.get("words").is_none());
        }
        let (_, reply) = few_shot(AppMode::Explain)[0];
        let json: Value = serde_json::from_str(reply).unwrap();
        assert_eq!(json["corrections"].as_array().unwrap().len(), 1);
    }
}

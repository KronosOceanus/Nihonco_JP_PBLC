//! Generate a single level-appropriate example for a local dictionary entry.

use serde::Deserialize;
use serde_json::json;

use crate::dto::LookupResult;
use crate::error::{CoreError, CoreResult};
use crate::jp::{
    example_check::example_matches,
    lang_guard::{allows_japanese, kana_ratio},
    lookup::CachedExample,
};
use crate::traits::Tokenizer;

use super::client::{LlmClient, Message};

pub(crate) const CACHE_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1_000;
const MAX_GENERATIONS: usize = 2;
const MAX_SENTENCE_CHARS: usize = 200;
const SYSTEM_PROMPT: &str = r#"你是一位日语教师。给用户消息中的一个目标词写一条短小、自然、日常可用的日语例句和一条简体中文翻译。
只输出一个 JSON 对象：{"example":"日语例句","example_zh":"中文翻译"}。不需要词义解释、标注假名或 Markdown。
例句必须自然包含目标词本身或其常见活用形，不能换成同义词。复合词、带〜或读音标记的词，保留核心部分。
语法和词汇不要超过目标 JLPT 等级：N5、N4 分别使用对应的基础语法和常用词；N3、N2、N1 不超过指定等级；N5-N4 使用初级语法。等级未知时使用简单的词汇和语法。"#;

#[derive(Deserialize)]
struct ModelExample {
    #[serde(alias = "jp", alias = "example_jp", alias = "exampleJp")]
    example: String,
    #[serde(alias = "zh", alias = "exampleZh")]
    example_zh: String,
}

pub(crate) fn generate(
    client: &LlmClient<'_>,
    word: &LookupResult,
    tokenizer: &dyn Tokenizer,
) -> CoreResult<CachedExample> {
    let target = json!({
        "word": word.base_form,
        "reading": word.reading_kana,
        "gloss_zh": word.gloss_zh,
        "jlpt_level": word.jlpt_level,
    })
    .to_string();
    let retry = format!(
        "{target}\n请重写：检查例句实际使用了目标词或活用形，并按要求返回中文翻译与 JSON 格式。"
    );
    for attempt in 0..MAX_GENERATIONS {
        let user = if attempt == 0 { &target } else { &retry };
        let raw = client.complete(&[
            Message {
                role: "system",
                content: SYSTEM_PROMPT,
            },
            Message {
                role: "user",
                content: user,
            },
        ])?;
        if let Some(model) = parse_example(&raw, word, tokenizer) {
            return Ok(CachedExample {
                example: model.example,
                example_zh: model.example_zh,
                // Grade is our dictionary metadata, never untrusted model output.
                level: word.jlpt_level.clone(),
            });
        }
    }
    Err(CoreError::Llm(
        "模型未返回包含目标词或其活用形的有效例句和中文翻译".into(),
    ))
}

fn parse_example(
    raw: &str,
    word: &LookupResult,
    tokenizer: &dyn Tokenizer,
) -> Option<ModelExample> {
    let raw = raw.trim();
    // Accept a single (optionally labelled) Markdown code fence, not arbitrary surrounding prose.
    let json = if let Some(fence) = raw.strip_prefix("```") {
        let (lang, body) = fence.split_once('\n')?;
        if !lang.trim().is_empty() && !lang.trim().eq_ignore_ascii_case("json") {
            return None;
        }
        body.trim_end().strip_suffix("```")?.trim()
    } else {
        raw
    };
    let model: ModelExample = serde_json::from_str(json).ok()?;
    let example = model.example.trim();
    let example_zh = model.example_zh.trim();
    if example.chars().count() > MAX_SENTENCE_CHARS
        || example_zh.chars().count() > MAX_SENTENCE_CHARS
        || example_zh.is_empty()
        || kana_ratio(example) == 0.0
        || !allows_japanese(example)
        || !example_matches(&word.base_form, &word.reading_kana, example, tokenizer)
    {
        return None;
    }
    Some(ModelExample {
        example: example.into(),
        example_zh: example_zh.into(),
    })
}

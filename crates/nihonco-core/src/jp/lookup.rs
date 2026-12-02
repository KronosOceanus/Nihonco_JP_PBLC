//! Local dictionary lookup. Morphology, static assets, and the optional SQLite cache are injected.

use serde::{Deserialize, Serialize};

use crate::data::{StaticData, WordEntry};
use crate::dto::{LookupExample, LookupResult, RubySpan, Token};
use crate::error::{CoreError, CoreResult};
use crate::jp::example_check::example_matches;
use crate::storage::SqliteStudyStore;
use crate::traits::{StudyStore, Tokenizer};

const WORDBOOK_PAGE_SIZE: u32 = 128;
const V1_TEXT_LIMIT: usize = 2_000;

/// Optional access to unexpired enrichment JSON (`word:{base_form}`).
///
/// This is separate from `StudyStore` so consumers can use any study store without a cache.
pub trait LookupCache: Send + Sync {
    fn get_enrich_cache(&self, cache_key: &str, now_ms: i64) -> CoreResult<Option<String>>;

    /// Explicitly opt in to writes; existing read-only cache implementations remain valid.
    fn put_enrich_cache(
        &self,
        _cache_key: &str,
        _payload_json: &str,
        _expires_at_ms: Option<i64>,
    ) -> CoreResult<()> {
        Ok(())
    }
}

impl LookupCache for SqliteStudyStore {
    fn get_enrich_cache(&self, cache_key: &str, now_ms: i64) -> CoreResult<Option<String>> {
        SqliteStudyStore::get_enrich_cache(self, cache_key, now_ms)
    }

    fn put_enrich_cache(
        &self,
        cache_key: &str,
        payload_json: &str,
        expires_at_ms: Option<i64>,
    ) -> CoreResult<()> {
        SqliteStudyStore::put_enrich_cache(self, cache_key, payload_json, expires_at_ms)
    }
}

/// Internal V1-style token result. `ok` means a dictionary match with a Chinese gloss.
#[derive(Debug, PartialEq, Eq)]
pub struct LookupToken {
    pub surface: String,
    pub reading: String,
    pub base_form: String,
    pub dictionary_kana: String,
    pub gloss_zh: String,
    pub level: String,
    pub pos: String,
    pub ok: bool,
}

/// Annotates all tokens in order, with exact `base_form` before exact `surface` as in V1.
/// Unlike single-word lookup, contextual annotation must not guess a word from homophones.
pub fn lookup_tokens(
    text: &str,
    tokenizer: &dyn Tokenizer,
    data: &StaticData,
) -> CoreResult<Vec<LookupToken>> {
    // Match V1's 2,000 UTF-16-unit bound, but never cut a Unicode scalar in half.
    let mut units = 0;
    let end = text
        .char_indices()
        .find(|&(_, ch)| {
            units += ch.len_utf16();
            units > V1_TEXT_LIMIT
        })
        .map_or(text.len(), |(index, _)| index);

    Ok(tokenizer
        .tokenize(&text[..end])?
        .into_iter()
        .map(|token| {
            let base = token_base(&token);
            let hit = data
                .word_by_ja(base)
                .or_else(|| data.word_by_ja(&token.surface));
            LookupToken {
                surface: token.surface.clone(),
                reading: present(&token.reading_kana)
                    .or_else(|| hit.map(|word| word.kana.as_str()))
                    .unwrap_or_default()
                    .to_owned(),
                base_form: hit.map_or(base, |word| &word.ja).to_owned(),
                dictionary_kana: hit.map_or("", |word| &word.kana).to_owned(),
                gloss_zh: hit.map_or("", |word| &word.zh).to_owned(),
                level: hit.map_or("", |word| &word.level).to_owned(),
                pos: hit.map_or("", |word| &word.pos).to_owned(),
                ok: hit.is_some_and(|word| !word.zh.trim().is_empty()),
            }
        })
        .collect())
}

/// Looks up a single word: exact tokenizer base, then exact surface.
/// An unknown word has empty glosses/examples; it does not become a synthetic dictionary entry.
pub fn lookup_word(
    query: &str,
    tokenizer: &dyn Tokenizer,
    data: &StaticData,
    store: &dyn StudyStore,
    cache: Option<&dyn LookupCache>,
    now_ms: i64,
) -> CoreResult<LookupResult> {
    let query = query.trim();
    if query.is_empty() {
        return Err(CoreError::InvalidInput(
            "lookup query cannot be empty".into(),
        ));
    }

    let surface = data.word_by_ja(query);
    let tokens = match tokenizer.tokenize(query) {
        Ok(tokens) => tokens,
        Err(_) if surface.is_some() => Vec::new(),
        Err(error) => return Err(error),
    };
    let head = word_head(query, &tokens);
    let hit = head
        .and_then(|token| data.word_by_ja(token_base(token)))
        .or(surface)
        .or_else(|| head.and_then(|token| data.word_by_ja(&token.surface)));

    let base_form = hit
        .map(|word| word.ja.as_str())
        .or_else(|| head.map(token_base))
        .unwrap_or(query);
    let reading_kana = hit
        .and_then(|word| present(&word.kana))
        .or_else(|| head.and_then(|token| present(&token.reading_kana)))
        .unwrap_or(query);
    let in_wordbook = is_in_wordbook(store, base_form)?;
    let jlpt_level = hit.and_then(|word| {
        data.word_level(&word.ja)
            .or_else(|| present(&word.level))
            .map(str::to_owned)
    });
    let gloss_zh = hit
        .into_iter()
        .flat_map(|word| word.zh.split(['；', ';']))
        .map(str::trim)
        .filter(|gloss| !gloss.is_empty())
        .map(str::to_owned)
        .collect();
    let examples = hit
        .and_then(|word| {
            lookup_example(
                tokenizer,
                data,
                cache,
                now_ms,
                word,
                reading_kana,
                jlpt_level.as_deref(),
            )
        })
        .into_iter()
        .collect();

    Ok(LookupResult {
        query: query.to_owned(),
        base_form: base_form.to_owned(),
        reading_kana: reading_kana.to_owned(),
        jlpt_level,
        gloss_zh,
        examples,
        in_wordbook,
    })
}

fn present(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty() && text != "*").then_some(text)
}

fn token_base(token: &Token) -> &str {
    present(&token.base_form).unwrap_or(&token.surface)
}

/// A whole word may be split into a stem and inflection tokens (e.g. 見 + た).
/// Never pick a dictionary match from an arbitrary sentence or from a truncated token stream.
fn word_head<'a>(query: &str, tokens: &'a [Token]) -> Option<&'a Token> {
    let (head, tail) = tokens.split_first()?;
    let mut remaining = query.strip_prefix(&head.surface)?;
    for token in tail {
        if !(token.pos.starts_with("助動詞") || token.pos.starts_with("助詞,接続助詞"))
            || token.surface.is_empty()
        {
            return None;
        }
        remaining = remaining.strip_prefix(&token.surface)?;
    }
    (!head.surface.is_empty() && remaining.is_empty()).then_some(head)
}

fn is_in_wordbook(store: &dyn StudyStore, base_form: &str) -> CoreResult<bool> {
    let mut offset = 0_u32;
    loop {
        let page = store.list_words(WORDBOOK_PAGE_SIZE, offset)?;
        // Wordbook membership is exact, never a match on reading, alias, or substring.
        if page.iter().any(|entry| entry.word == base_form) {
            return Ok(true);
        }
        if page.len() < WORDBOOK_PAGE_SIZE as usize {
            return Ok(false);
        }
        offset = offset.checked_add(WORDBOOK_PAGE_SIZE).ok_or_else(|| {
            CoreError::Storage("wordbook pagination exceeded its offset range".into())
        })?;
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) struct CachedExample {
    #[serde(alias = "jp", alias = "exampleJp", alias = "example_jp")]
    pub(crate) example: String,
    #[serde(default, alias = "zh", alias = "exampleZh")]
    pub(crate) example_zh: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) level: Option<String>,
}

pub(crate) fn enrich_cache_key(base_form: &str) -> String {
    format!("word:{base_form}")
}

fn lookup_example(
    tokenizer: &dyn Tokenizer,
    data: &StaticData,
    cache: Option<&dyn LookupCache>,
    now_ms: i64,
    word: &WordEntry,
    reading: &str,
    level: Option<&str>,
) -> Option<LookupExample> {
    // Cache is optional: malformed payloads, expired rows and read errors leave the seed usable.
    let local = cache
        .and_then(|cache| {
            cache
                .get_enrich_cache(&enrich_cache_key(&word.ja), now_ms)
                .ok()
                .flatten()
        })
        .and_then(|json| serde_json::from_str::<CachedExample>(&json).ok())
        .filter(|value| {
            value
                .level
                .as_deref()
                .and_then(present)
                .is_none_or(|cached| Some(cached) == level)
                && example_matches(&word.ja, reading, &value.example, tokenizer)
        });
    let (jp, zh) = match local {
        Some(local) => (local.example, local.example_zh),
        None => {
            let seed = data.enrich_seed(&word.ja)?;
            if seed.example.trim().is_empty() {
                return None;
            }
            (seed.example.clone(), seed.example_zh.clone())
        }
    };
    Some(example_with_ruby(jp, zh, tokenizer))
}

pub(crate) fn example_with_ruby(
    jp: String,
    zh: String,
    tokenizer: &dyn Tokenizer,
) -> LookupExample {
    // Enrichment is useful even when the tokenizer cannot produce ruby.
    let ruby = tokenizer.furigana(&jp).unwrap_or_else(|_| {
        vec![RubySpan {
            text: jp.clone(),
            reading: None,
        }]
    });
    LookupExample { jp, zh, ruby }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::OnceLock};

    use super::*;
    use crate::dto::{WordProgress, WordStage};
    use crate::service::InMemoryStudyStore;

    fn dictionary() -> &'static StaticData {
        static DATA: OnceLock<StaticData> = OnceLock::new();
        DATA.get_or_init(|| {
            StaticData::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data")).unwrap()
        })
    }

    fn token(surface: &str, base: &str, kana: &str, pos: &str) -> Token {
        Token {
            surface: surface.into(),
            base_form: base.into(),
            reading_kana: kana.into(),
            pos: pos.into(),
        }
    }

    struct FixtureTokenizer;

    impl Tokenizer for FixtureTokenizer {
        fn tokenize(&self, text: &str) -> CoreResult<Vec<Token>> {
            let movie = || token("映画", "映画", "えいが", "名詞");
            let see = || token("見", "見る", "み", "動詞");
            let past = || token("た", "た", "た", "助動詞");
            Ok(match text {
                "映画を見た" => vec![movie(), token("を", "を", "を", "助詞"), see(), past()],
                "見た" => vec![see(), past()],
                "行き" => vec![token("行き", "行く", "いき", "動詞")],
                "映画" => vec![token("映画", "未知原形", "", "名詞")],
                "架空語った" => vec![token(text, "架空語る", "かくうごった", "動詞")],
                "をは、ほげほげぴよぴよ" => vec![
                    token("を", "を", "を", "助詞"),
                    token("は", "は", "は", "助詞"),
                    token("、", "、", "", "記号"),
                    token("ほげほげぴよぴよ", "*", "*", "未知語"),
                ],
                _ => vec![token(text, text, "", "未知語")],
            })
        }

        fn furigana(&self, text: &str) -> CoreResult<Vec<RubySpan>> {
            Ok(vec![RubySpan {
                text: text.into(),
                reading: Some("fixture".into()),
            }])
        }
    }

    fn word_progress(word: &str) -> WordProgress {
        WordProgress {
            word: word.into(),
            reading: "かくうごった".into(),
            gloss_zh: "not a dictionary gloss".into(),
            jlpt_level: None,
            stage: WordStage::New,
            streak: 0,
            interval_days: 0.0,
            due_at_ms: 0,
            alts: vec!["架空語る".into()],
            mastery_stage: 0,
            read_ok: 0,
            write_ok: 0,
            listen_ok: 0,
            speak_ok: 0,
            active_skill: crate::dto::VocabSkill::Read,
            pos_hint: None,
            is_consolidation: false,
        }
    }

    #[test]
    fn v1_sentence_tokens_use_base_and_only_mark_glossed_words() {
        let data = dictionary();
        let tokens = lookup_tokens("映画を見た", &FixtureTokenizer, data).unwrap();
        let movie = &tokens[0];
        assert_eq!(movie.surface, "映画");
        assert_eq!(movie.reading, "えいが");
        assert_eq!(movie.dictionary_kana, "えいが");
        assert_eq!(movie.gloss_zh, "电影");
        let sees = &tokens[2];
        assert_eq!(sees.base_form, "見る");
        assert_eq!(sees.reading, "み");
        assert_eq!(sees.dictionary_kana, "みる");
        assert_eq!(sees.gloss_zh, "看");
        assert!(tokens
            .iter()
            .all(|token| !token.ok || !token.gloss_zh.is_empty()));
        assert!(movie.ok && sees.ok && !tokens[1].ok && !tokens[3].ok);

        let misses = lookup_tokens("をは、ほげほげぴよぴよ", &FixtureTokenizer, data).unwrap();
        assert_eq!(misses.len(), 4);
        assert!(misses.iter().all(|token| !token.ok));
        assert_eq!(misses[3].base_form, "ほげほげぴよぴよ");
        assert!(misses[3].reading.is_empty());
    }

    #[test]
    fn word_lookup_prefers_base_then_surface_without_guessing_homophones() {
        let data = dictionary();
        let store = InMemoryStudyStore::default();
        let lookup = |query| lookup_word(query, &FixtureTokenizer, data, &store, None, 0).unwrap();
        let hit = lookup("　見た ");
        assert_eq!(hit.query, "見た");
        assert_eq!(hit.base_form, "見る");
        assert_eq!(hit.reading_kana, "みる");
        assert_eq!(hit.jlpt_level.as_deref(), Some("N5"));
        assert_eq!(hit.gloss_zh, ["看"]);
        assert!(!hit.in_wordbook);

        // Both 行き and 行く exist; the tokenizer's exact base wins.
        assert_eq!(lookup("行き").base_form, "行く");
        let movie = lookup("映画");
        assert_eq!(movie.base_form, "映画");
        assert_eq!(movie.reading_kana, "えいが");
        assert_eq!(lookup("映画を見た").gloss_zh.len(), 0);
        let reading_only = lookup("えいが");
        assert_eq!(reading_only.base_form, "えいが");
        assert!(reading_only.gloss_zh.is_empty());
        assert_eq!(lookup("十").reading_kana, "じゅう"); // First duplicate as in V1.
        assert_eq!(lookup("知る").gloss_zh, ["知道", "了解"]);
    }

    #[test]
    fn unknown_terms_keep_morphology_and_read_all_wordbook_pages_exactly() {
        let store = InMemoryStudyStore::default();
        for index in 0..WORDBOOK_PAGE_SIZE {
            store
                .upsert_word(&word_progress(&format!("架空語る{index}")))
                .unwrap();
        }
        store.upsert_word(&word_progress("架空語った")).unwrap();
        let data = StaticData::default();
        let lookup =
            || lookup_word("架空語った", &FixtureTokenizer, &data, &store, None, 0).unwrap();
        let miss = lookup();
        assert_eq!(miss.base_form, "架空語る");
        assert_eq!(miss.reading_kana, "かくうごった");
        assert!(miss.gloss_zh.is_empty());
        assert!(miss.examples.is_empty());
        assert!(miss.jlpt_level.is_none());
        assert!(!miss.in_wordbook); // Ignore same reading, aliases, prefixes and inflected surface.

        store.upsert_word(&word_progress("架空語る")).unwrap();
        assert!(lookup().in_wordbook);

        store.upsert_word(&word_progress("見る")).unwrap();
        assert!(
            lookup_word("見た", &FixtureTokenizer, dictionary(), &store, None, 0)
                .unwrap()
                .in_wordbook
        );
    }

    #[test]
    fn sqlite_example_precedes_seed_and_expires_without_hiding_seed() {
        let store = SqliteStudyStore::open_in_memory().unwrap();
        let data = dictionary();
        let key = "word:朝ご飯";
        let lookup = |now| {
            lookup_word("朝ご飯", &FixtureTokenizer, data, &store, Some(&store), now).unwrap()
        };
        let seed = "朝ご飯はもう食べた？";
        assert_eq!(lookup(0).examples[0].jp, seed);
        store
            .put_enrich_cache(
                key,
                r#"{"example":"朝ご飯を作った。","example_zh":"做了早餐。"}"#,
                Some(10),
            )
            .unwrap();
        let cached = lookup(9).examples.remove(0);
        assert_eq!(cached.jp, "朝ご飯を作った。");
        assert_eq!(cached.zh, "做了早餐。");
        assert_eq!(cached.ruby[0].text, cached.jp);
        assert_eq!(cached.ruby[0].reading.as_deref(), Some("fixture"));
        assert_eq!(lookup(10).examples[0].jp, seed);

        for bad in [
            "not json",
            r#"{"example":" "}"#,
            r#"{"example":"犬が好きです。"}"#,
            r#"{"example":"朝ご飯です。","level":"N1"}"#,
        ] {
            store.put_enrich_cache(key, bad, None).unwrap();
            assert_eq!(lookup(0).examples[0].jp, seed);
        }
    }

    struct UnavailableTokenizer {
        fails: bool,
    }

    impl Tokenizer for UnavailableTokenizer {
        fn tokenize(&self, _: &str) -> CoreResult<Vec<Token>> {
            if self.fails {
                Err(CoreError::Tokenizer("offline".into()))
            } else {
                Ok(Vec::new())
            }
        }

        fn furigana(&self, _: &str) -> CoreResult<Vec<RubySpan>> {
            Err(CoreError::Tokenizer("offline".into()))
        }
    }

    #[test]
    fn whitespace_empty_tokens_and_tokenizer_failures() {
        let data = dictionary();
        let store = InMemoryStudyStore::default();
        let fails = UnavailableTokenizer { fails: true };
        assert!(matches!(
            lookup_word("　", &fails, data, &store, None, 0),
            Err(CoreError::InvalidInput(_))
        ));
        assert!(matches!(
            lookup_word("見た", &fails, data, &store, None, 0),
            Err(CoreError::Tokenizer(_))
        ));
        let hit = lookup_word("朝ご飯", &fails, data, &store, None, 0).unwrap();
        assert_eq!(hit.base_form, "朝ご飯");
        assert_eq!(hit.examples[0].ruby[0].text, hit.examples[0].jp);
        assert!(hit.examples[0].ruby[0].reading.is_none());

        let empty = UnavailableTokenizer { fails: false };
        let miss = lookup_word("架空語", &empty, data, &store, None, 0).unwrap();
        assert_eq!(miss.base_form, "架空語");
        assert!(miss.gloss_zh.is_empty());
    }

    #[test]
    fn v1_limit_respects_scalar_boundary() {
        let input = format!("{}𠮷x", "あ".repeat(V1_TEXT_LIMIT - 1));
        let tokens = lookup_tokens(&input, &FixtureTokenizer, &StaticData::default()).unwrap();
        assert_eq!(tokens[0].surface, "あ".repeat(V1_TEXT_LIMIT - 1));
    }
}

use std::sync::Arc;

use super::{CoreService, now_ms};
use crate::data::StaticData;
use crate::dto::LookupResult;
use crate::error::{CoreError, CoreResult};
use crate::jp::lookup::{self, LookupCache};
use crate::llm::client::LlmClient;

/// Generated example and pending cache entry for a local commit.
pub struct EnrichWordUpdate {
    word: LookupResult,
    cache_write: Option<(Arc<dyn LookupCache>, String, String)>,
}

impl CoreService {
    /// Opt into the mutable enrich cache independently of the read-only static seed.
    /// Hosts using SQLite can pass the same `Arc<SqliteStudyStore>` as for `new`.
    pub fn set_lookup_cache(&self, cache: Arc<dyn LookupCache>) -> CoreResult<()> {
        *self
            .lookup_cache
            .write()
            .map_err(|err| CoreError::Storage(err.to_string()))? = Some(cache);
        Ok(())
    }

    /// Look up a word and any valid cached or seeded example without accessing the network.
    pub fn lookup_word(&self, query: &str) -> CoreResult<LookupResult> {
        self.lookup_word_impl(query, false)
            .map(|update| update.word)
    }

    /// Generate or refresh a dictionary word's example via the configured LLM.
    /// Call this from a blocking worker. A successful refresh replaces the SQLite cache entry
    /// when a writable lookup cache is installed; failed generations leave it untouched.
    pub fn enrich_word(&self, query: &str) -> CoreResult<LookupResult> {
        self.apply_word_enrichment(self.generate_word_enrichment(query)?)
    }

    /// Generate an example on a blocking worker without writing the lookup cache.
    pub fn generate_word_enrichment(&self, query: &str) -> CoreResult<EnrichWordUpdate> {
        self.lookup_word_impl(query, true)
    }

    pub fn apply_word_enrichment(&self, update: EnrichWordUpdate) -> CoreResult<LookupResult> {
        if let Some((cache, key, payload)) = update.cache_write {
            cache.put_enrich_cache(
                &key,
                &payload,
                Some(now_ms().saturating_add(crate::llm::enrich::CACHE_TTL_MS)),
            )?;
        }
        Ok(update.word)
    }

    fn lookup_word_impl(&self, query: &str, refresh: bool) -> CoreResult<EnrichWordUpdate> {
        let tokenizer = self
            .tokenizer
            .read()
            .map_err(|err| CoreError::Tokenizer(err.to_string()))?
            .clone();
        let data = self
            .data
            .read()
            .map_err(|err| CoreError::Config(err.to_string()))?
            .clone();
        if refresh && data.is_none() {
            return Err(CoreError::Config("请先加载词表数据，再补充例句".into()));
        }
        let cache = self
            .lookup_cache
            .read()
            .map_err(|err| CoreError::Storage(err.to_string()))?
            .clone();
        let mut word = lookup::lookup_word(
            query,
            tokenizer.as_ref(),
            data.as_deref().unwrap_or(&StaticData::default()),
            self.store.as_ref(),
            if refresh { None } else { cache.as_deref() },
            now_ms(),
        )?;
        if !refresh {
            return Ok(EnrichWordUpdate {
                word,
                cache_write: None,
            });
        }
        if word.gloss_zh.is_empty() {
            return Err(CoreError::NotFound("词表中没有该词的中文释义".into()));
        }

        let cfg = self.get_config()?;
        let client = LlmClient::new(&cfg.llm)?;
        let generated = crate::llm::enrich::generate(&client, &word, tokenizer.as_ref())?;
        let cache_write = match cache {
            Some(cache) => Some((
                cache,
                lookup::enrich_cache_key(&word.base_form),
                serde_json::to_string(&generated)?,
            )),
            None => None,
        };
        word.examples = vec![lookup::example_with_ruby(
            generated.example,
            generated.example_zh,
            tokenizer.as_ref(),
        )];
        Ok(EnrichWordUpdate { word, cache_write })
    }
}

use std::sync::Arc;

use super::{CoreService, now_ms};
use crate::data::StaticData;
use crate::dto::{
    PatternAnswerRequest, PatternAnswerResult, PatternDailyBatch, VocabAnswerRequest,
    VocabAnswerResult, VocabDailyBatch, VocabDrillMode,
};
use crate::error::{CoreError, CoreResult};
use crate::study::pattern_daily::PatternDaily;

impl CoreService {
    fn vocab_data(&self) -> CoreResult<Arc<StaticData>> {
        let injected = self
            .data
            .read()
            .map_err(|err| CoreError::Config(err.to_string()))?
            .clone();
        injected.map_or_else(StaticData::bundled_vocab, Ok)
    }

    pub fn get_vocab_daily_batch(&self) -> CoreResult<VocabDailyBatch> {
        self.get_vocab_daily_batch_with_options(None, None)
    }

    pub fn get_vocab_daily_batch_with_options(
        &self,
        drill_mode: Option<VocabDrillMode>,
        no_speaking_mode: Option<bool>,
    ) -> CoreResult<VocabDailyBatch> {
        let mut daily = self
            .vocab_daily
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let data = self.vocab_data()?;
        let cfg_pet_ui = self.get_config()?.pet_ui;
        let effective_drill_mode = drill_mode.unwrap_or(cfg_pet_ui.vocab_drill_mode);
        let effective_no_speaking = no_speaking_mode.unwrap_or(cfg_pet_ui.vocab_no_speaking_mode);
        daily.get_with_options(
            self.store.as_ref(),
            data.as_ref(),
            effective_drill_mode,
            effective_no_speaking,
            now_ms(),
        )
    }

    pub fn submit_vocab_answer(&self, req: &VocabAnswerRequest) -> CoreResult<VocabAnswerResult> {
        let mut daily = self
            .vocab_daily
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let data = self.vocab_data()?;
        daily.submit(self.store.as_ref(), data.as_ref(), req, now_ms())
    }

    pub fn advance_vocab_day(
        &self,
        drill_mode: Option<VocabDrillMode>,
        no_speaking_mode: Option<bool>,
    ) -> CoreResult<VocabDailyBatch> {
        let mut daily = self
            .vocab_daily
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let data = self.vocab_data()?;
        let cfg_pet_ui = self.get_config()?.pet_ui;
        let effective_drill_mode = drill_mode.unwrap_or(cfg_pet_ui.vocab_drill_mode);
        let effective_no_speaking = no_speaking_mode.unwrap_or(cfg_pet_ui.vocab_no_speaking_mode);
        daily.advance_day(
            self.store.as_ref(),
            data.as_ref(),
            effective_drill_mode,
            effective_no_speaking,
            now_ms(),
        )
    }

    fn pattern_data(&self) -> CoreResult<Arc<StaticData>> {
        self.data
            .read()
            .map_err(|err| CoreError::Config(err.to_string()))?
            .clone()
            .map_or_else(StaticData::bundled_patterns, Ok)
    }

    pub fn get_pattern_daily_batch(&self) -> CoreResult<PatternDailyBatch> {
        let mut daily = self
            .pattern_daily
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let data = self.pattern_data()?;
        let tokenizer = self
            .tokenizer
            .read()
            .map_err(|err| CoreError::Tokenizer(err.to_string()))?
            .clone();
        daily.get(
            self.store.as_ref(),
            data.as_ref(),
            tokenizer.as_ref(),
            now_ms(),
        )
    }

    pub fn submit_pattern_answer(
        &self,
        req: &PatternAnswerRequest,
    ) -> CoreResult<PatternAnswerResult> {
        self.apply_pattern_answer(self.generate_pattern_answer(req)?)
    }

    /// Grade on a blocking worker. The model call does not hold the batch lock.
    pub fn generate_pattern_answer(
        &self,
        req: &PatternAnswerRequest,
    ) -> CoreResult<PatternAnswerResult> {
        let data = self.pattern_data()?;
        let tokenizer = self
            .tokenizer
            .read()
            .map_err(|err| CoreError::Tokenizer(err.to_string()))?
            .clone();
        PatternDaily::generate_answer(
            self.store.as_ref(),
            data.as_ref(),
            tokenizer.as_ref(),
            &self.get_config()?.llm,
            req,
        )
    }

    /// Apply the graded answer to the latest durable progress in a short write phase.
    pub fn apply_pattern_answer(
        &self,
        result: PatternAnswerResult,
    ) -> CoreResult<PatternAnswerResult> {
        let mut daily = self
            .pattern_daily
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let data = self.pattern_data()?;
        daily.apply_answer(self.store.as_ref(), data.as_ref(), result, now_ms())
    }
}

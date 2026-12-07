use std::sync::atomic::Ordering;

use base64::Engine as _;

use super::{now_ms, CoreService, TURN_SEQUENCE};
use crate::dto::{
    AppConfig, LlmConfig, LogEntry, PersonaConfig, ScreenPeekConfig, ScreenPeekRequest,
    ScreenPeekResponse, TtsProviderMode,
};
use crate::error::{CoreError, CoreResult};
use crate::jp::{reading_assist, speech_text::normalize_speech_text_for_persona};
use crate::llm::client::LlmClient;

use crate::llm::session_summary::ChatHistory;

pub struct ScreenPeekAdmission {
    generation: u64,
    revision: u64,
    auto_revision: Option<u64>,
    settings: ScreenPeekConfig,
    vision: LlmConfig,
    persona: PersonaConfig,
}

fn vision_config(cfg: &AppConfig) -> LlmConfig {
    let mut vision = cfg.llm.clone();
    let (address, key) = cfg.llm.provider_connection(
        cfg.screen_peek.vision_base_url.as_deref(),
        cfg.screen_peek.vision_api_key.as_deref(),
    );
    vision.base_url = address.to_owned();
    vision.api_key = key.to_owned();
    vision.model = cfg
        .screen_peek
        .vision_model
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(&cfg.llm.model)
        .to_owned();
    vision.reasoning_effort = cfg.screen_peek.vision_reasoning_effort;
    vision
}

pub(super) fn privacy_changed(old: &AppConfig, new: &AppConfig) -> bool {
    let (before, after) = (&old.screen_peek, &new.screen_peek);
    before.capture_scope != after.capture_scope
        || before.blocked_window_keywords != after.blocked_window_keywords
        || before.send_window_title != after.send_window_title
        || before.max_image_width != after.max_image_width
        || old.llm.provider_connection(
            before.vision_base_url.as_deref(),
            before.vision_api_key.as_deref(),
        ) != new.llm.provider_connection(
            after.vision_base_url.as_deref(),
            after.vision_api_key.as_deref(),
        )
}

impl ScreenPeekAdmission {
    pub fn settings(&self) -> &ScreenPeekConfig {
        &self.settings
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn check(&self, history: &ChatHistory) -> CoreResult<()> {
        if self.generation != history.generation {
            return Err(CoreError::InvalidInput(
                "近期对话已清空，看屏已取消。".into(),
            ));
        }
        if self.revision != history.peek_revision
            || self
                .auto_revision
                .is_some_and(|r| !self.settings.auto_enabled || r != history.auto_peek_revision)
        {
            return Err(CoreError::InvalidInput("看屏设置已更改，请重试。".into()));
        }
        Ok(())
    }
}

impl CoreService {
    /// Let a host refresh its memory schedule when a screen turn advances the transcript.
    pub fn on_screen_turn_recorded(&self, listener: impl Fn() + Send + Sync + 'static) {
        let _ = self.screen_turn_listener.set(Box::new(listener));
    }

    pub fn check_screen_peek(&self, admission: &ScreenPeekAdmission) -> CoreResult<()> {
        admission.check(&self.history.read().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn admit_screen_peek(
        &self,
        generation: u64,
        auto: bool,
    ) -> CoreResult<ScreenPeekAdmission> {
        let cfg = self
            .config
            .read()
            .map_err(|e| CoreError::Config(e.to_string()))?;
        let history = self.history.read().unwrap_or_else(|e| e.into_inner());
        Ok(ScreenPeekAdmission {
            generation,
            revision: history.peek_revision,
            auto_revision: auto.then_some(history.auto_peek_revision),
            settings: cfg.screen_peek.clone(),
            vision: vision_config(&cfg),
            persona: cfg.persona.clone(),
        })
    }

    /// Analyze a screen capture JPEG via a multimodal LLM, returning Japanese commentary and
    /// 1–2 extracted vocabulary picks. Implemented by Track A in M4.
    pub fn run_screen_peek(&self, req: &ScreenPeekRequest) -> CoreResult<ScreenPeekResponse> {
        self.run_admitted_screen_peek(req, self.chat_generation())
    }

    pub fn run_admitted_screen_peek(
        &self,
        req: &ScreenPeekRequest,
        generation: u64,
    ) -> CoreResult<ScreenPeekResponse> {
        self.run_captured_screen_peek(req, &self.admit_screen_peek(generation, false)?)
    }

    pub fn run_captured_screen_peek(
        &self,
        req: &ScreenPeekRequest,
        admission: &ScreenPeekAdmission,
    ) -> CoreResult<ScreenPeekResponse> {
        const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
        let encoded = req.image_base64_jpeg.trim();
        if encoded.is_empty() {
            return Err(CoreError::InvalidInput("屏幕截图不能为空".into()));
        }
        if encoded.len() > 4 * MAX_IMAGE_BYTES.div_ceil(3) {
            return Err(CoreError::InvalidInput("屏幕截图必须不超过 2 MiB".into()));
        }
        let image = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| CoreError::InvalidInput("屏幕截图不是有效的 Base64 数据".into()))?;
        if image.is_empty() || image.len() > MAX_IMAGE_BYTES {
            return Err(CoreError::InvalidInput(
                "屏幕截图必须为非空且不超过 2 MiB".into(),
            ));
        }
        if !image.starts_with(&[0xff, 0xd8, 0xff]) {
            return Err(CoreError::InvalidInput("屏幕截图必须是 JPEG 图像".into()));
        }
        let cfg = &admission.settings;
        let check = || self.check_screen_peek(admission);
        let client = LlmClient::for_operation(&admission.vision, &check)?;
        let title = req
            .window_title
            .as_deref()
            .map(str::trim)
            .filter(|title| cfg.send_window_title && !title.is_empty());
        let output = crate::llm::screen_peek::generate(
            &client,
            cfg.style,
            title,
            req.user_hint.as_deref(),
            encoded,
            &admission.persona,
        )?;
        let created_at_ms = now_ms();
        let seq = TURN_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let ruby = reading_assist::sanitize_laugh_ruby(self.furigana(&output.reply_jp)?);
        let cloud_tts = self.get_config()?.tts.mode == TtsProviderMode::CloudAi;
        let speech_text = if cloud_tts {
            let tokenizer = self
                .tokenizer
                .read()
                .map_err(|e| CoreError::Tokenizer(e.to_string()))?
                .clone();
            reading_assist::build_cloud_speech_text_for_persona(
                &output.reply_jp,
                &ruby,
                tokenizer.as_ref(),
                &admission.persona,
            )
        } else {
            normalize_speech_text_for_persona(&output.reply_jp, &admission.persona)
        };
        let response = ScreenPeekResponse {
            turn_id: format!("peek-{created_at_ms}-{seq}"),
            speech_text,
            ruby,
            reply_jp: output.reply_jp,
            reply_zh: output.reply_zh,
            vocab_picks: output.vocab_picks,
            expression: output.expression,
            created_at_ms,
        };
        {
            let mut history = self.history.write().unwrap_or_else(|err| err.into_inner());
            admission.check(&history)?;
            let hint = req.user_hint.as_deref().unwrap_or("");
            history.observe_privacy(
                &[hint, &response.reply_jp, &response.reply_zh],
                self.store.as_ref(),
            )?;
            history.record_peek(req.user_hint.as_deref(), &response, self.store.as_ref())?;
        }
        if let Some(listener) = self.screen_turn_listener.get() {
            listener();
        }
        let _ = self.store.append_log(&LogEntry {
            id: response.turn_id.clone(),
            level: "info".into(),
            category: "peek".into(),
            message: serde_json::json!({
                "style": cfg.style,
                "hasWindowTitle": title.is_some(),
                "vocabPickCount": response.vocab_picks.len(),
            })
            .to_string(),
            created_at_ms,
        });
        Ok(response)
    }
}

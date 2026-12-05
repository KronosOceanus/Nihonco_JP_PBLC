use std::sync::atomic::Ordering;

use base64::Engine as _;

use super::{CoreService, TURN_SEQUENCE, now_ms};
use crate::dto::{LogEntry, ScreenPeekRequest, ScreenPeekResponse};
use crate::error::{CoreError, CoreResult};
use crate::jp::speech_text::normalize_speech_text;
use crate::llm::client::LlmClient;

impl CoreService {
    /// Analyze a screen capture JPEG via a multimodal LLM, returning Japanese commentary and
    /// 1–2 extracted vocabulary picks. Implemented by Track A in M4.
    pub fn run_screen_peek(&self, req: &ScreenPeekRequest) -> CoreResult<ScreenPeekResponse> {
        self.run_admitted_screen_peek(req, self.chat_generation())
    }

    pub fn run_admitted_screen_peek(&self, req: &ScreenPeekRequest, generation: u64) -> CoreResult<ScreenPeekResponse> {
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
        let cfg = self.get_config()?;
        let mut vision = cfg.llm.clone();
        vision.base_url = cfg
            .screen_peek
            .vision_base_url
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(&cfg.llm.base_url)
            .to_owned();
        vision.api_key = cfg
            .screen_peek
            .vision_api_key
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(&cfg.llm.api_key)
            .to_owned();
        vision.model = cfg
            .screen_peek
            .vision_model
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(&cfg.llm.model)
            .to_owned();
        vision.reasoning_effort = cfg.screen_peek.vision_reasoning_effort;
        let client = LlmClient::new(&vision)?;
        if generation != self.chat_generation() {
            return Err(CoreError::InvalidInput("近期对话已清空，看屏已取消。".into()));
        }
        let title = req
            .window_title
            .as_deref()
            .map(str::trim)
            .filter(|title| cfg.screen_peek.send_window_title && !title.is_empty());
        let output = crate::llm::screen_peek::generate(
            &client,
            cfg.screen_peek.style,
            title,
            req.user_hint.as_deref(),
            encoded,
        )?;
        let created_at_ms = now_ms();
        let seq = TURN_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let response = ScreenPeekResponse {
            turn_id: format!("peek-{created_at_ms}-{seq}"),
            speech_text: normalize_speech_text(&output.reply_jp),
            ruby: self.furigana(&output.reply_jp)?,
            reply_jp: output.reply_jp,
            reply_zh: output.reply_zh,
            vocab_picks: output.vocab_picks,
            expression: output.expression,
            created_at_ms,
        };
        {
            let mut history = self.history.write().unwrap_or_else(|err| err.into_inner());
            if history.generation != generation {
                return Err(CoreError::InvalidInput("近期对话已清空，看屏已取消。".into()));
            }
            history.record_peek(generation, &response);
        }
        let _ = self.store.append_log(&LogEntry {
            id: response.turn_id.clone(),
            level: "info".into(),
            category: "peek".into(),
            message: serde_json::json!({
                "style": cfg.screen_peek.style,
                "hasWindowTitle": title.is_some(),
                "vocabPickCount": response.vocab_picks.len(),
            })
            .to_string(),
            created_at_ms,
        });
        Ok(response)
    }
}

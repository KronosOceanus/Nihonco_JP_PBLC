//! OpenAI event framing and speculative inspection of a bounded top-level JSON prefix.
use std::io::{BufRead, BufReader, Read};

use serde_json::Value;

use crate::{CoreError, CoreResult};

pub(super) fn read_events(
    body: impl Read,
    limit: u64,
    mut on_delta: impl FnMut(&str),
) -> CoreResult<String> {
    let mut reader = BufReader::new(body.take(limit + 1));
    let mut used = 0;
    let mut output = String::new();
    let mut data = String::new();
    let mut first_line = true;
    loop {
        let (size, mut field) = read_event_line(&mut reader)
            .map_err(|_| CoreError::Llm("无法读取 LLM 事件流".into()))?;
        used += size as u64;
        if used > limit {
            return Err(CoreError::Llm("LLM 响应过大".into()));
        }
        if first_line {
            field = field.strip_prefix('\u{feff}').unwrap_or(&field).to_owned();
            first_line = false;
        }
        if let Some(value) = field.strip_prefix("data:") {
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
            data.push('\n');
        } else if field.is_empty() && !data.is_empty() {
            if data.trim() == "[DONE]" {
                break;
            }
            let event: Value = serde_json::from_str(&data)
                .map_err(|_| CoreError::Llm("LLM 事件格式无效".into()))?;
            if event.get("error").is_some() {
                return Err(CoreError::Llm("LLM 流式请求失败".into()));
            }
            if let Some(choice) = event["choices"]
                .as_array()
                .and_then(|items| items.iter().find(|c| c["index"].as_u64().unwrap_or(0) == 0))
            {
                if let Some(text) = choice["delta"]["content"].as_str() {
                    output.push_str(text);
                    on_delta(text);
                }
            }
            data.clear();
        }
        if size == 0 {
            break;
        }
    }
    if output.trim().is_empty() {
        return Err(CoreError::Llm("LLM 事件流中断或没有回复正文".into()));
    }
    Ok(output)
}

fn read_event_line<R: Read>(reader: &mut BufReader<R>) -> std::io::Result<(usize, String)> {
    let mut bytes = Vec::new();
    let mut consumed = 0;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok((
                consumed,
                String::from_utf8(bytes).map_err(std::io::Error::other)?,
            ));
        }
        let end = available
            .iter()
            .position(|byte| matches!(byte, b'\r' | b'\n'));
        let take = end.map_or(available.len(), |index| index + 1);
        let ended = end.is_some();
        let cr = end.is_some_and(|index| available[index] == b'\r');
        bytes.extend_from_slice(&available[..take - usize::from(ended)]);
        reader.consume(take);
        consumed += take;
        if ended {
            if cr && reader.fill_buf()?.first() == Some(&b'\n') {
                reader.consume(1);
                consumed += 1;
            }
            return Ok((
                consumed,
                String::from_utf8(bytes).map_err(std::io::Error::other)?,
            ));
        }
    }
}

// Inspect only top-level members. Let serde handle escapes, nested values and UTF-16
// surrogate pairs. Completed members are discarded. A malformed/large prefix only
// disables speculation; the complete response still goes through normal turn recovery.
pub(crate) struct FirstSentence {
    field: &'static str,
    buffer: String,
    opened: bool,
    done: bool,
    expression: Option<String>,
    sentence: Option<String>,
    reply_fallback: Option<String>,
}

impl FirstSentence {
    pub(crate) fn new(full: bool) -> Self {
        Self {
            field: if full { "speech_ja" } else { "reply_ja" },
            buffer: String::new(),
            opened: false,
            done: false,
            expression: None,
            sentence: None,
            reply_fallback: None,
        }
    }

    pub(crate) fn push(&mut self, delta: &str) -> Option<(String, String)> {
        if self.done {
            return None;
        }
        if self.buffer.len() + delta.len() > 16384 {
            self.done = true;
            return None;
        }
        self.buffer.push_str(delta);
        if !self.opened {
            let start = self.buffer.find('{')?;
            self.buffer.drain(..=start);
            self.opened = true;
        }
        loop {
            let member = self
                .buffer
                .trim_start_matches(|c: char| c.is_whitespace() || c == ',');
            let mut keys = serde_json::Deserializer::from_str(member).into_iter::<String>();
            let key = keys.next()?.ok()?;
            let value = member[keys.byte_offset()..]
                .trim_start()
                .strip_prefix(':')?
                .trim_start();
            let mut values = serde_json::Deserializer::from_str(value).into_iter::<Value>();
            let parsed = values.next()?.ok();
            if key == "expression" {
                if let Some(v) = &parsed {
                    if v.is_string() || v.is_null() {
                        self.expression = Some(v.as_str().unwrap_or("").trim().to_owned());
                    }
                }
            } else if key == "reply_ja" && self.field == "speech_ja" {
                self.reply_fallback = parsed
                    .as_ref()
                    .and_then(Value::as_str)
                    .and_then(|s| first_sentence(s, true))
                    .map(str::to_owned);
            } else if key == self.field && self.sentence.is_none() {
                // A synthetic closing quote lets serde decode a partial string. A trailing
                // escape or half a surrogate pair simply waits for the next delta.
                let partial;
                let source = if let Some(v) = &parsed {
                    v.as_str()
                } else if value.starts_with('"') {
                    partial = serde_json::from_str::<String>(&format!("{value}\"")).ok();
                    partial.as_deref()
                } else {
                    None
                };
                if self.field == "speech_ja"
                    && parsed.is_some()
                    && source.is_none_or(|s| s.trim().is_empty())
                {
                    self.field = "reply_ja";
                    self.sentence = self.reply_fallback.take();
                } else {
                    self.sentence = source
                        .and_then(|s| first_sentence(s, parsed.is_some()))
                        .map(str::to_owned);
                }
            }
            if self.sentence.is_some() && self.expression.is_some() {
                self.done = true;
                return self.sentence.take().zip(self.expression.take());
            }
            parsed?;
            let consumed = self.buffer.len() - value.len() + values.byte_offset();
            self.buffer.drain(..consumed);
        }
    }
}

pub(crate) fn first_sentence(s: &str, closed: bool) -> Option<&str> {
    let end = |ch| "。！？!?".contains(ch);
    let start = s.find(end)?;
    let rest = &s[start..];
    let rest = rest
        .trim_start_matches(end)
        .trim_start_matches(['」', '』', '）', '】', '”', '’']);
    if rest.is_empty() && !closed {
        return None;
    }
    let sentence = s[..s.len() - rest.len()].trim();
    sentence
        .chars()
        .any(char::is_alphanumeric)
        .then_some(sentence)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_bom_carriage_return_lines_and_missing_done_with_complete_json() {
        let content = r#"{"reply_ja":"はい"}"#;
        let event =
            serde_json::json!({"choices":[{"delta":{"content":content},"finish_reason":null}]})
                .to_string();
        let wire = format!("\u{feff}data: {event}\r\r");
        assert_eq!(
            read_events(wire.as_bytes(), 1024, |_| {}).unwrap(),
            r#"{"reply_ja":"はい"}"#
        );
    }

    #[test]
    fn truncated_missing_done_body_is_preserved_for_normal_turn_fallback() {
        let content = r#"{"reply_ja":"はい"#;
        let event =
            serde_json::json!({"choices":[{"delta":{"content":content},"finish_reason":null}]})
                .to_string();
        let wire = format!("data: {event}\n\n");
        let output = read_events(wire.as_bytes(), 1024, |_| {}).unwrap();
        let recovered = crate::llm::turn::build_chat_turn(
            &output,
            crate::dto::AppMode::Chat,
            true,
            "x".into(),
            0,
        )
        .unwrap();
        assert_eq!(
            recovered.reply_jp,
            "ごめん、うまく言えなかった。もう一回いい？"
        );
    }

    #[test]
    fn chunked_multiline_event_emits_one_prefix_before_translation() {
        let chunks = [
            r#"{"nested":{"expression":"wrong","reply_ja":"違う。"},"expression":"ha\"ppy","reply_ja":"うん、"#,
            r#"わかった\u3002」次"#,
            r#"も。","reply_zh":"好。"}"#,
        ];
        let mut wire = String::from(": heartbeat\r\n\r\n");
        for delta in chunks {
            wire.push_str(&format!(
                "data: {{\"choices\":\r\ndata: [{{\"delta\":{{\"content\":{}}}}}]}}\r\n\r\n",
                serde_json::to_string(delta).unwrap()
            ));
        }
        wire.push_str("data: [DONE]\n\n");
        // One byte per read splits multibyte UTF-8 and SSE delimiters.
        struct Bytes<'a>(&'a [u8]);
        impl Read for Bytes<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(&mut buf[..1])
            }
        }
        let mut scanner = FirstSentence::new(false);
        let mut hits = Vec::new();
        let mut index = 0;
        let output = read_events(Bytes(wire.as_bytes()), 8192, |delta| {
            if let Some(hit) = scanner.push(delta) {
                hits.push((index, hit));
            }
            index += 1;
        })
        .unwrap();
        assert_eq!(output, chunks.concat());
        assert_eq!(hits, [(1, ("うん、わかった。」".into(), "ha\"ppy".into()))]);
    }

    #[test]
    fn full_uses_speech_even_when_expression_arrives_last() {
        let mut scanner = FirstSentence::new(true);
        assert!(
            scanner
                .push(r#"{"reply_ja":"表示。","speech_ja":"いま、"#)
                .is_none()
        );
        assert!(scanner.push(r#"いいよ！？","expression":"#).is_none());
        assert_eq!(
            scanner.push(r#""happy","#),
            Some(("いま、いいよ！？".into(), "happy".into()))
        );
        assert!(scanner.push(r#""reply_zh":"好"}"#).is_none());
    }
}

//! Collection and validation for DashScope SpeechSynthesizer SSE responses.

use std::io::BufRead;
use std::ops::Range;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use nihonco_core::jp::mora::is_reading_separator;
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct Word {
    text: String,
    begin_index: usize,
    end_index: usize,
    begin_time: u64,
    end_time: u64,
}

#[derive(Default)]
struct Sentence {
    text: Option<String>,
    words: Vec<Word>,
}

pub(crate) struct Timestamps(Vec<Sentence>);

pub(crate) struct StreamAudio {
    pub bytes: Vec<u8>,
    pub url: Option<String>,
    pub timestamps: Option<Timestamps>,
}

pub(crate) fn parse(reader: impl BufRead, max_audio_bytes: usize) -> Option<StreamAudio> {
    let mut stream = StreamAudio {
        bytes: Vec::new(),
        url: None,
        timestamps: None,
    };
    let mut times = Some(Vec::new());
    let mut data = String::new();
    let mut finished = false;
    let mut audio_valid = true;
    for line in reader.lines().chain([Ok(String::new())]) {
        let line = line.ok()?;
        let line = line.trim_start_matches('\u{feff}');
        if let Some(value) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
        } else if line.is_empty() && !data.is_empty() {
            if data.trim() == "[DONE]" {
                finished = true;
                break;
            }
            let event: Value = serde_json::from_str(&data).ok()?;
            data.clear();
            if event["code"]
                .as_str()
                .is_some_and(|code| !code.eq_ignore_ascii_case("success"))
            {
                return None;
            }
            let output = &event["output"];
            if let Some(url) = output["audio"]["url"]
                .as_str()
                .filter(|url| !url.trim().is_empty())
            {
                stream.url = Some(url.trim().to_owned());
            }
            if audio_valid {
                if let Some(chunk) = output["audio"]["data"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                {
                    audio_valid = STANDARD.decode_vec(chunk.trim(), &mut stream.bytes).is_ok()
                        && stream.bytes.len() <= max_audio_bytes;
                    if !audio_valid {
                        stream.bytes.clear();
                    }
                }
            }
            if let Some(sentences) = &mut times {
                if !collect_timestamps(sentences, output) {
                    times = None;
                }
            }
            if output["finish_reason"] == "stop" {
                finished = true;
                break;
            }
        }
    }
    if !finished || (stream.bytes.is_empty() && stream.url.is_none()) {
        return None;
    }
    stream.timestamps = times
        .filter(|sentences| !sentences.is_empty())
        .map(Timestamps);
    Some(stream)
}

fn collect_timestamps(sentences: &mut Vec<Sentence>, output: &Value) -> bool {
    let Some(sentence) = output.get("sentence").filter(|value| !value.is_null()) else {
        return true;
    };
    let Some(index) = sentence["index"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
    else {
        return false;
    };
    if index > sentences.len() || index + 1 < sentences.len() {
        return false;
    }
    if index == sentences.len() {
        sentences.push(Sentence::default());
    }
    let current = &mut sentences[index];
    if let Some(text) = output["original_text"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        if current
            .text
            .as_deref()
            .is_some_and(|previous| previous != text)
        {
            return false;
        }
        current.text.get_or_insert_with(|| text.to_owned());
    }
    let Some(words) = sentence.get("words").filter(|value| !value.is_null()) else {
        return true;
    };
    let Ok(words) = Vec::<Word>::deserialize(words) else {
        return false;
    };
    if words.starts_with(&current.words) {
        current.words = words;
    } else if !current.words.starts_with(&words) && !current.words.ends_with(&words) {
        let overlap = current
            .words
            .iter()
            .position(|old| Some(old) == words.first());
        if let Some(overlap) = overlap {
            let suffix = &current.words[overlap..];
            if words.starts_with(suffix) {
                current.words.extend_from_slice(&words[suffix.len()..]);
            } else if !suffix.starts_with(&words) {
                return false;
            }
        } else {
            current.words.extend(words);
        }
    }
    true
}

impl Timestamps {
    pub fn phrase_samples(
        &self,
        text: &str,
        phrases: &[Range<usize>],
        sample_rate: u32,
        sample_count: usize,
    ) -> Option<Vec<Range<usize>>> {
        let mut ranges = vec![None::<Range<usize>>; phrases.len()];
        let mut cursor = 0;
        let mut last_sample = 0;
        let mut phrase_index = 0;
        for (i, sentence) in self.0.iter().enumerate() {
            let (start, surface) = if let Some(surface) = &sentence.text {
                let prefix = text[cursor..].find(surface)?;
                if !text[cursor..cursor + prefix]
                    .chars()
                    .all(is_reading_separator)
                {
                    return None;
                }
                (cursor + prefix, surface.as_str())
            } else if i + 1 == self.0.len() {
                (cursor, &text[cursor..])
            } else {
                return None;
            };
            for (bounds, word) in align_sentence(surface, &sentence.words)? {
                let begin = word.begin_time.checked_mul(u64::from(sample_rate))? / 1000;
                let end = word.end_time.checked_mul(u64::from(sample_rate))? / 1000;
                let (begin, end) = (usize::try_from(begin).ok()?, usize::try_from(end).ok()?);
                if begin < last_sample || begin >= end || end > sample_count {
                    return None;
                }
                last_sample = end;
                let bounds = start + bounds.start..start + bounds.end;
                while phrases
                    .get(phrase_index)
                    .is_some_and(|phrase| phrase.end <= bounds.start)
                {
                    phrase_index += 1;
                }
                let phrase = phrases.get(phrase_index)?;
                if phrase.start > bounds.start || bounds.end > phrase.end {
                    return None;
                }
                let samples = ranges[phrase_index].get_or_insert(begin..end);
                samples.end = end;
            }
            cursor = start + surface.len();
        }
        if !text[cursor..].chars().all(is_reading_separator) {
            return None;
        }
        ranges.into_iter().collect()
    }
}

fn align_sentence<'a>(text: &str, words: &'a [Word]) -> Option<Vec<(Range<usize>, &'a Word)>> {
    // The published offsets are sentence-local. Accept Unicode scalar, UTF-16 or byte offsets
    // only when the same interpretation matches the entire sentence and every spoken word.
    let scalar: Vec<_> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect();
    let mut utf16 = Vec::new();
    for (offset, ch) in text.char_indices() {
        utf16.push(offset);
        if ch.len_utf16() == 2 {
            utf16.push(usize::MAX);
        }
    }
    utf16.push(text.len());
    for offsets in [Some(&scalar[..]), Some(&utf16[..]), None] {
        let aligned = (|| {
            let mut previous = 0;
            let mut aligned = Vec::new();
            let at = |i| offsets.map_or(Some(i), |table| table.get(i).copied());
            for word in words {
                let start = at(word.begin_index)?;
                let end = at(word.end_index)?;
                if start < previous
                    || start >= end
                    || text.get(start..end)? != word.text
                    || !text.get(previous..start)?.chars().all(is_reading_separator)
                {
                    return None;
                }
                previous = end;
                let mut audible = word
                    .text
                    .char_indices()
                    .filter(|&(_, ch)| !is_reading_separator(ch));
                if let Some((first, ch)) = audible.next() {
                    let (last, ch) = audible.next_back().unwrap_or((first, ch));
                    aligned.push((start + first..start + last + ch.len_utf8(), word));
                }
            }
            text[previous..]
                .chars()
                .all(is_reading_separator)
                .then_some(aligned)
        })();
        if aligned.is_some() {
            return aligned;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sentence_indices_can_reset_only_when_audio_times_stay_global() {
        let mut sentences = Vec::new();
        for (i, text, start, end, index_end) in [(0, "𠮷。", 0, 150, 2), (1, "あ。", 200, 350, 1)]
        {
            let event = json!({"original_text":text,"sentence":{"index":i,"words":[{
                "text":text.chars().next().unwrap().to_string(), "begin_index":0, "end_index":index_end,
                "begin_time":start, "end_time":end
            }]}});
            assert!(collect_timestamps(&mut sentences, &event));
            assert!(collect_timestamps(&mut sentences, &event));
        }
        let mut timestamps = Timestamps(sentences);
        let phrases = [0..4, 7..10];
        assert_eq!(
            timestamps
                .phrase_samples("𠮷。あ。", &phrases, 1000, 400)
                .unwrap(),
            [0..150, 200..350]
        );
        timestamps.0[1].words[0].begin_time = 0;
        assert!(timestamps
            .phrase_samples("𠮷。あ。", &phrases, 1000, 400)
            .is_none());
    }
}

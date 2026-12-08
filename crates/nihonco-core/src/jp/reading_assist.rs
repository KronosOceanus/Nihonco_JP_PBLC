//! AI-assisted furigana and TTS reading disambiguation helpers (pure Rust, zero desktop deps).

use crate::dto::{PersonaConfig, RubySpan, Token};
use crate::jp::lang_guard::allows_japanese_for_persona;
use crate::jp::speech_text::{
    normalize_cloud_speech_for_persona, normalize_speech_text_for_persona,
    persona_name_match_has_boundary, persona_name_pattern,
};
use crate::traits::Tokenizer;

/// A validated reading disambiguation hint returned by the LLM in `light` mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadingHint {
    pub surface: String,
    pub reading: String,
}

impl ReadingHint {
    /// Validates and normalizes a raw `(surface, reading)` pair.
    /// Rejects entries without kanji, non-kana readings, or degenerate overrides.
    pub fn new(surface: &str, reading: &str) -> Option<Self> {
        let surface = surface.trim();
        let reading = katakana_to_hiragana(reading.trim());
        if surface.is_empty()
            || reading.is_empty()
            || surface.chars().count() > 24
            || reading.chars().count() > 48
            || !surface.chars().any(is_kanji)
            || !is_valid_kana_reading(&reading)
            || surface == reading
        {
            return None;
        }
        Some(Self {
            surface: surface.to_owned(),
            reading,
        })
    }
}

/// Parses inline ruby notation such as `今日[きょう]は本当[ほんとう]に楽[たの]しかった` and verifies
/// that stripping all `[reading]` annotations matches `expected_plain` strictly.
/// Returns `None` on any syntax error or plain-text mismatch so callers fall back to Lindera.
pub fn parse_inline_ruby(annotated: &str, expected_plain: &str) -> Option<Vec<RubySpan>> {
    let annotated = annotated.trim();
    let expected_plain = expected_plain.trim();
    if annotated.is_empty() || expected_plain.is_empty() {
        return None;
    }

    let mut raw_spans: Vec<RubySpan> = Vec::new();
    let mut reconstructed = String::with_capacity(expected_plain.len());
    let mut pending = String::new();
    let mut chars = annotated.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '[' {
            let mut reading_raw = String::new();
            let mut closed = false;
            for next in chars.by_ref() {
                if next == ']' {
                    closed = true;
                    break;
                }
                if next == '[' {
                    return None;
                }
                reading_raw.push(next);
            }
            if !closed {
                return None;
            }
            let reading = katakana_to_hiragana(reading_raw.trim());
            if !is_valid_kana_reading(&reading) {
                return None;
            }
            // Attach the reading to the trailing kanji-containing run in `pending`.
            let (prefix, target) = split_trailing_ruby_target(&pending);
            if !prefix.is_empty() {
                raw_spans.push(RubySpan {
                    text: prefix.to_owned(),
                    reading: None,
                });
            }
            if target.is_empty() {
                return None;
            }
            align_surface_ruby(target, &reading, &mut raw_spans);
            pending.clear();
        } else if ch == ']' {
            return None;
        } else {
            pending.push(ch);
            reconstructed.push(ch);
        }
    }

    if !pending.is_empty() {
        raw_spans.push(RubySpan {
            text: pending,
            reading: None,
        });
    }

    if !plain_text_matches(&reconstructed, expected_plain) {
        return None;
    }

    Some(merge_plain_spans(raw_spans))
}

/// Applies validated `ReadingHint` overrides onto an existing `Vec<RubySpan>` (e.g. from Lindera).
/// Matching surfaces are replaced longest-first without touching other spans.
pub fn apply_reading_hints_to_ruby(spans: Vec<RubySpan>, hints: &[ReadingHint]) -> Vec<RubySpan> {
    if spans.is_empty() || hints.is_empty() {
        return spans;
    }

    // Build full text + character-indexed mapping to the original spans.
    let mut full_text = String::new();
    let mut span_bounds: Vec<(usize, usize, &RubySpan)> = Vec::with_capacity(spans.len());
    for span in &spans {
        let start = full_text.len();
        full_text.push_str(&span.text);
        let end = full_text.len();
        span_bounds.push((start, end, span));
    }

    let matches = positioned_hints(&full_text, hints);
    if matches.is_empty() {
        return spans;
    }

    // Reconstruct spans, emitting original spans outside matches and aligned hint spans inside.
    let mut out: Vec<RubySpan> = Vec::with_capacity(spans.len() + matches.len());
    let mut cursor = 0usize;
    for (m_start, m_end, hint) in matches {
        if cursor < m_start {
            push_original_slice(&full_text, &span_bounds, cursor, m_start, &mut out);
        }
        align_surface_ruby(&hint.surface, &hint.reading, &mut out);
        cursor = m_end;
    }
    if cursor < full_text.len() {
        push_original_slice(&full_text, &span_bounds, cursor, full_text.len(), &mut out);
    }

    merge_plain_spans(out)
}

/// Locate non-overlapping hints in source order, preferring longer contextual matches.
fn positioned_hints<'a>(
    text: &str,
    hints: &'a [ReadingHint],
) -> Vec<(usize, usize, &'a ReadingHint)> {
    let mut ordered: Vec<_> = hints.iter().collect();
    ordered.sort_by(|a, b| {
        b.surface
            .chars()
            .count()
            .cmp(&a.surface.chars().count())
            .then_with(|| a.surface.cmp(&b.surface))
    });

    let mut matches = Vec::new();
    for hint in ordered {
        for (start, _) in text.match_indices(&hint.surface) {
            let end = start + hint.surface.len();
            if !matches.iter().any(|&(s, e, _)| start < e && end > s) {
                matches.push((start, end, hint));
            }
        }
    }
    matches.sort_by_key(|&(start, _, _)| start);
    matches
}

/// Light mode permits kana rewrites only at source positions covered by a reading hint.
pub fn build_assisted_speech_text(
    reply_jp: &str,
    hints: &[ReadingHint],
    speech_ja: Option<&str>,
) -> String {
    build_assisted_speech_text_for_persona(reply_jp, hints, speech_ja, &PersonaConfig::default())
}

pub fn build_assisted_speech_text_for_persona(
    reply_jp: &str,
    hints: &[ReadingHint],
    speech_ja: Option<&str>,
    persona: &PersonaConfig,
) -> String {
    build_speech_text(reply_jp, hints, speech_ja, true, persona)
}

/// Full mode permits pause changes in speech_ja. Validated ruby hints are applied afterward.
pub fn build_full_speech_text(
    reply_jp: &str,
    hints: &[ReadingHint],
    speech_ja: Option<&str>,
) -> String {
    build_full_speech_text_for_persona(reply_jp, hints, speech_ja, &PersonaConfig::default())
}

pub fn build_full_speech_text_for_persona(
    reply_jp: &str,
    hints: &[ReadingHint],
    speech_ja: Option<&str>,
    persona: &PersonaConfig,
) -> String {
    build_speech_text(reply_jp, hints, speech_ja, false, persona)
}

/// Explicit per-turn reading evidence passed to Cloud AI TTS speech planning.
///
/// Everyday Japanese stays in original kanji so black-box cloud TTS preserves word boundaries,
/// pitch accent, and particle (`は`/`へ`) parsing. Only configured persona names and verified
/// per-position reading evidence trigger selective kana rewrites.
#[derive(Debug, Default, Clone, Copy)]
pub struct CloudReadingEvidence<'a> {
    /// Explicit Light-mode `{surface, reading}` hints emitted by the LLM for this turn.
    pub light_hints: &'a [ReadingHint],
    /// Raw model-authored ruby spans in Full mode BEFORE Lindera backfill, if present.
    pub explicit_full_ruby: Option<&'a [RubySpan]>,
}

/// Curated polyphonic / person-name surfaces where an explicit same-reading annotation from the
/// LLM still warrants spelling in kana for black-box Cloud AI TTS.
fn is_high_risk_cloud_surface(surface: &str) -> bool {
    matches!(
        surface,
        "日和" | "人気" | "辛い" | "開く" | "生物" | "日本" | "行く" | "栞" | "葵" | "湊"
    )
}

/// Build position-aligned Japanese speech text tailored for black-box Cloud AI TTS.
///
/// Ordinary sentences keep original kanji (`ようには見えない`, `箱の中に入ってるよ`,
/// `今日の天気の話？`, `花はどこに飾ろうか`). Rewrites occur ONLY for:
/// 1. Configured persona names (`normalize_speech_text_for_persona`), OR
/// 2. Verified per-position reading overrides (`ruby` differs from tokenizer baseline and is not
///    an ambiguous multi-occurrence Light hint), OR
/// 3. Explicitly annotated high-risk polyphonic/name surfaces from the same LLM turn, OR
/// 4. A standalone particle は immediately before an opening quote or bracket.
///
/// Whenever a kanji token is rewritten and its reading begins with `は`/`へ`, its kanji span is
/// rendered in katakana (`ハナシ`) to avoid particle misparsing while preserving okurigana.
pub fn build_cloud_speech_text_for_persona(
    reply_jp: &str,
    ruby: &[RubySpan],
    tokenizer: &dyn Tokenizer,
    persona: &PersonaConfig,
) -> String {
    build_cloud_speech_text_with_evidence(
        reply_jp,
        ruby,
        tokenizer,
        persona,
        CloudReadingEvidence::default(),
    )
}

pub fn build_cloud_speech_text_with_evidence(
    reply_jp: &str,
    ruby: &[RubySpan],
    tokenizer: &dyn Tokenizer,
    persona: &PersonaConfig,
    evidence: CloudReadingEvidence<'_>,
) -> String {
    let rewritten = plan_cloud_speech_text(reply_jp, ruby, tokenizer, persona, evidence);
    normalize_cloud_speech_for_persona(rewritten.as_deref().unwrap_or(reply_jp), persona)
}

fn align_ruby_bounds<'a>(
    reply_jp: &str,
    ruby: &'a [RubySpan],
) -> Option<Vec<(usize, usize, &'a RubySpan)>> {
    let mut span_bounds = Vec::with_capacity(ruby.len());
    let mut offset = 0usize;
    for span in ruby {
        if !reply_jp[offset..].starts_with(span.text.as_str()) {
            let ws_len = reply_jp[offset..]
                .char_indices()
                .take_while(|&(_, ch)| ch.is_whitespace())
                .map(|(i, ch)| i + ch.len_utf8())
                .last()
                .unwrap_or(0);
            offset += ws_len;
        }
        let end = offset + span.text.len();
        if reply_jp.get(offset..end) != Some(span.text.as_str()) {
            return None;
        }
        span_bounds.push((offset, end, span));
        offset = end;
    }
    if !reply_jp[offset..].trim().is_empty() {
        return None;
    }
    Some(span_bounds)
}

fn plan_cloud_speech_text(
    reply_jp: &str,
    ruby: &[RubySpan],
    tokenizer: &dyn Tokenizer,
    persona: &PersonaConfig,
    evidence: CloudReadingEvidence<'_>,
) -> Option<String> {
    if reply_jp.is_empty() {
        return None;
    }
    // The particle rule uses exact token offsets. Ruby that omitted intervening
    // whitespace cannot authorize any of the separate kanji reading overrides.
    let span_bounds = align_ruby_bounds(reply_jp, ruby).unwrap_or_default();
    let raw_full_bounds = evidence
        .explicit_full_ruby
        .and_then(|spans| align_ruby_bounds(reply_jp, spans));

    let tokens = tokenizer.tokenize(reply_jp).ok()?;
    let mut token_bounds = Vec::with_capacity(tokens.len());
    let mut tok_offset = 0usize;
    for tok in &tokens {
        if !reply_jp[tok_offset..].starts_with(tok.surface.as_str()) {
            let ws_len = reply_jp[tok_offset..]
                .char_indices()
                .take_while(|&(_, ch)| ch.is_whitespace())
                .map(|(i, ch)| i + ch.len_utf8())
                .last()
                .unwrap_or(0);
            tok_offset += ws_len;
        }
        let end = tok_offset + tok.surface.len();
        if reply_jp.get(tok_offset..end) != Some(tok.surface.as_str()) {
            return None;
        }
        token_bounds.push((tok_offset, end, tok));
        tok_offset = end;
    }
    if !reply_jp[tok_offset..].trim().is_empty() {
        return None;
    }

    let persona_ranges: Vec<(usize, usize)> = persona_name_pattern(persona)
        .map(|pattern| {
            pattern
                .find_iter(reply_jp)
                .filter(|m| {
                    persona_name_match_has_boundary(
                        reply_jp,
                        m.start(),
                        m.end(),
                        persona.name.trim(),
                    )
                })
                .map(|m| (m.start(), m.end()))
                .collect()
        })
        .unwrap_or_default();

    let mut out = String::with_capacity(reply_jp.len() + 16);
    let mut changed = false;
    let mut span_idx = 0usize;
    let mut cursor = 0usize;

    for (tok_start, tok_end, tok) in token_bounds {
        if tok_start > cursor {
            out.push_str(&reply_jp[cursor..tok_start]);
        }
        cursor = tok_end;
        while span_idx < span_bounds.len() && span_bounds[span_idx].1 <= tok_start {
            span_idx += 1;
        }
        let overlaps_persona = persona_ranges
            .iter()
            .any(|&(ps, pe)| tok_start < pe && tok_end > ps);
        if !overlaps_persona
            && tok.surface == "は"
            && tok.pos.starts_with("助詞")
            && reply_jp[tok_end..]
                .trim_start()
                .starts_with(['「', '『', '（', '(', '"', '\'', '【', '《'])
        {
            out.push('わ');
            changed = true;
            continue;
        }
        if overlaps_persona || !tok.surface.chars().any(is_kanji) {
            out.push_str(&tok.surface);
            continue;
        }

        // Collect all ruby spans overlapping this token; kanji spans with readings must sit
        // strictly inside the token, while plain merged spans (`reading: None`) slice cleanly.
        let mut covered_end = tok_start;
        let mut token_kana = String::with_capacity(tok.surface.len());
        let mut has_verified_reading = false;
        let mut valid = true;
        let mut probe = span_idx;
        while probe < span_bounds.len() && span_bounds[probe].0 < tok_end {
            let (s_start, s_end, span) = span_bounds[probe];
            let clip_start = s_start.max(tok_start);
            let clip_end = s_end.min(tok_end);
            if clip_start != covered_end || clip_start >= clip_end {
                valid = false;
                break;
            }
            if let Some(reading) = span.reading.as_deref().filter(|r| !r.is_empty()) {
                if s_start < tok_start || s_end > tok_end {
                    valid = false;
                    break;
                }
                token_kana.push_str(reading);
                has_verified_reading = true;
            } else {
                token_kana.push_str(&reply_jp[clip_start..clip_end]);
            }
            covered_end = clip_end;
            probe += 1;
        }
        if !valid
            || covered_end != tok_end
            || !has_verified_reading
            || token_kana.chars().any(is_kanji)
        {
            out.push_str(&tok.surface);
            continue;
        }

        let baseline_hira = katakana_to_hiragana(&tok.reading_kana);
        let context_override = !baseline_hira.is_empty()
            && !baseline_hira.chars().any(is_kanji)
            && katakana_to_hiragana(&token_kana) != baseline_hira;

        let light_hint_matches = evidence
            .light_hints
            .iter()
            .any(|h| h.surface == tok.surface);
        let unique_in_reply =
            light_hint_matches && reply_jp.matches(tok.surface.as_str()).count() == 1;
        let ambiguous_light = raw_full_bounds.is_none() && light_hint_matches && !unique_in_reply;
        let explicit_full_annotated = raw_full_bounds.as_deref().is_some_and(|raw| {
            raw.iter().any(|&(rs, re, rspan)| {
                rs >= tok_start
                    && re <= tok_end
                    && rspan
                        .reading
                        .as_deref()
                        .is_some_and(|r| !r.trim().is_empty())
            })
        });
        let explicit_same_reading_high_risk = (unique_in_reply || explicit_full_annotated)
            && is_high_risk_cloud_surface(&tok.surface);

        if !ambiguous_light && (context_override || explicit_same_reading_high_risk) {
            // Rewriting a kanji whose reading begins with `は` or `へ` (e.g. `話 → はなし`,
            // `花 → はな`, `部屋 → へや`) into hiragana makes Japanese TTS parse `のはなし`
            // as particle `は(わ)` + `なし` (`わなし`). Render such kanji spans in katakana
            // (`ハナシ`) while preserving any trailing okurigana in hiragana.
            let hira_check = katakana_to_hiragana(&token_kana);
            if hira_check.starts_with(['は', 'へ']) {
                let mut katakana_out = String::with_capacity(token_kana.len());
                let mut p = span_idx;
                while p < span_bounds.len() && span_bounds[p].0 < tok_end {
                    let (s_start, s_end, span) = span_bounds[p];
                    let clip_start = s_start.max(tok_start);
                    let clip_end = s_end.min(tok_end);
                    if let Some(reading) = span.reading.as_deref().filter(|r| !r.is_empty()) {
                        katakana_out.push_str(&hiragana_to_katakana(reading));
                    } else {
                        katakana_out.push_str(&reply_jp[clip_start..clip_end]);
                    }
                    p += 1;
                }
                out.push_str(&katakana_out);
            } else {
                out.push_str(&token_kana);
            }
            changed = true;
        } else {
            out.push_str(&tok.surface);
        }
    }
    if cursor < reply_jp.len() {
        out.push_str(&reply_jp[cursor..]);
    }

    changed.then_some(out)
}

fn build_speech_text(
    reply: &str,
    hints: &[ReadingHint],
    speech: Option<&str>,
    allow_hint_rewrites: bool,
    persona: &PersonaConfig,
) -> String {
    let speech = speech.map(str::trim).filter(|speech| !speech.is_empty());
    if speech.is_some_and(|speech| !allows_japanese_for_persona(speech, persona)) {
        return normalize_speech_text_for_persona(reply, persona);
    }
    let mut positioned = positioned_hints(reply, hints);
    if let Some(pattern) = persona_name_pattern(persona).filter(|_| !positioned.is_empty()) {
        // Model-provided ruby must not override the user's configured reading.
        let names: Vec<_> = pattern
            .find_iter(reply)
            .filter(|name| {
                persona_name_match_has_boundary(
                    reply,
                    name.start(),
                    name.end(),
                    persona.name.trim(),
                )
            })
            .collect();
        positioned.retain(|&(start, end, _)| {
            !names
                .iter()
                .any(|name| start < name.end() && end > name.start())
        });
    }
    let rendered = align_speech(
        reply,
        positioned,
        speech.unwrap_or(reply),
        allow_hint_rewrites,
    );
    normalize_speech_text_for_persona(rendered.as_deref().unwrap_or(reply), persona)
}

fn align_speech(
    reply: &str,
    hints: Vec<(usize, usize, &ReadingHint)>,
    mut remaining: &str,
    allow_hint_rewrites: bool,
) -> Option<String> {
    let mut output = String::with_capacity(remaining.len());
    let mut cursor = 0;
    for (start, end, hint) in hints {
        output.push_str(take_speech_prefix(&mut remaining, &reply[cursor..start])?);
        if let Some(original) = take_speech_prefix(&mut remaining, &reply[start..end]) {
            let start = original.len() - original.trim_start_matches(is_speech_pause).len();
            output.push_str(&original[..start]);
            output.push_str(&hint.reading);
        } else if allow_hint_rewrites {
            output.push_str(take_speech_prefix(&mut remaining, &hint.reading)?);
        } else {
            return None;
        }
        cursor = end;
    }
    output.push_str(take_speech_prefix(&mut remaining, &reply[cursor..])?);
    if !remaining.chars().all(is_speech_pause) {
        return None;
    }
    output.push_str(remaining);
    Some(output)
}

fn is_speech_pause(ch: char) -> bool {
    ch.is_whitespace() || ch == '、'
}

/// Compare a prefix without pauses, retaining the matched slice of the candidate for synthesis.
fn take_speech_prefix<'a>(input: &mut &'a str, expected: &str) -> Option<&'a str> {
    let mut rest = *input;
    for ch in expected.chars().filter(|&ch| !is_speech_pause(ch)) {
        rest = rest.trim_start_matches(is_speech_pause).strip_prefix(ch)?;
    }
    let consumed = &input[..input.len() - rest.len()];
    *input = rest;
    Some(consumed)
}

/// Strips leaked inline ruby notation (`知[し]らない`, `名前[なまえ]`) from plain Japanese text.
/// Returns `(clean_plain_text, Some(original_annotated))` when valid ruby annotations were stripped,
/// or `(original, None)` if no ruby brackets were present.
pub fn strip_leaked_inline_ruby(text: &str) -> (String, Option<String>) {
    if !text.contains('[') || !text.contains(']') {
        return (text.to_owned(), None);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut stripped_any = false;

    while let Some(ch) = chars.next() {
        if ch == '[' {
            let prev_is_kanji = out.chars().next_back().is_some_and(is_kanji);
            let mut inside = String::new();
            let mut closed = false;
            let mut nested = false;
            let mut look = chars.clone();
            for next in look.by_ref() {
                if next == ']' {
                    closed = true;
                    break;
                }
                if next == '[' {
                    nested = true;
                    break;
                }
                inside.push(next);
            }
            if closed && !nested && prev_is_kanji {
                let reading = katakana_to_hiragana(inside.trim());
                if is_valid_kana_reading(&reading) {
                    chars = look;
                    stripped_any = true;
                    continue;
                }
            }
        }
        out.push(ch);
    }

    if stripped_any {
        (out, Some(text.to_owned()))
    } else {
        (text.to_owned(), None)
    }
}

/// Fills any kanji-containing span that was left unannotated by LLM full-ruby output
/// (e.g. `人気者` when the model forgot `[にんきもの]`) using local Lindera `baseline`.
pub fn backfill_missing_kanji_ruby(
    full_ruby: Vec<RubySpan>,
    baseline: &[RubySpan],
) -> Vec<RubySpan> {
    if full_ruby.is_empty() || baseline.is_empty() {
        return full_ruby;
    }
    let needs_backfill = full_ruby
        .iter()
        .any(|s| s.reading.is_none() && s.text.chars().any(is_kanji));
    if !needs_backfill {
        return full_ruby;
    }
    let full_text: String = full_ruby.iter().map(|s| s.text.as_str()).collect();
    let mut base_text = String::new();
    let mut base_bounds: Vec<(usize, usize, &RubySpan)> = Vec::with_capacity(baseline.len());
    for span in baseline {
        let start = base_text.len();
        base_text.push_str(&span.text);
        let end = base_text.len();
        base_bounds.push((start, end, span));
    }
    if full_text != base_text {
        return full_ruby;
    }

    let mut out = Vec::with_capacity(full_ruby.len() + 4);
    let mut offset = 0usize;
    for span in full_ruby {
        let next = offset + span.text.len();
        if span.reading.is_none() && span.text.chars().any(is_kanji) {
            push_original_slice(&base_text, &base_bounds, offset, next, &mut out);
        } else {
            out.push(span);
        }
        offset = next;
    }
    merge_plain_spans(out)
}

/// Clears misleading dictionary furigana on internet laughter markers like `（笑）` / `(笑)`
/// where IPADIC assigns `えみ`.
pub fn sanitize_laugh_ruby(mut spans: Vec<RubySpan>) -> Vec<RubySpan> {
    if spans.is_empty() {
        return spans;
    }
    let full: String = spans.iter().map(|s| s.text.as_str()).collect();
    let mut offset = 0usize;
    for span in &mut spans {
        let next = offset + span.text.len();
        if span.text == "笑" && span.reading.is_some() {
            let prev = full[..offset].chars().next_back();
            let after = full[next..].chars().next();
            if matches!(prev, Some('（' | '(')) && matches!(after, Some('）' | ')')) {
                span.reading = None;
            }
        }
        offset = next;
    }
    merge_plain_spans(spans)
}

/// Extracts reading hints for spans where an LLM full-ruby result disagrees with local Lindera
/// so TTS gets corrected without turning the entire sentence into flat hiragana.
pub fn diff_ruby_hints(baseline: &[RubySpan], full_ruby: &[RubySpan]) -> Vec<ReadingHint> {
    if !baseline.iter().any(|span| span.reading.is_some()) {
        return Vec::new();
    }
    let mut hints = Vec::new();
    let mut base_readings = std::collections::HashMap::<&str, Vec<&str>>::new();
    for span in baseline {
        if let Some(reading) = span.reading.as_deref() {
            base_readings
                .entry(span.text.as_str())
                .or_default()
                .push(reading);
        }
    }
    for span in full_ruby {
        let Some(reading) = span.reading.as_deref() else {
            continue;
        };
        let differs = match base_readings.get(span.text.as_str()) {
            Some(list) => !list.contains(&reading),
            None => true,
        };
        if differs {
            if let Some(hint) = ReadingHint::new(&span.text, reading) {
                if !hints
                    .iter()
                    .any(|existing: &ReadingHint| existing.surface == hint.surface)
                {
                    hints.push(hint);
                }
            }
        }
    }
    hints
}

fn push_original_slice(
    full_text: &str,
    span_bounds: &[(usize, usize, &RubySpan)],
    slice_start: usize,
    slice_end: usize,
    out: &mut Vec<RubySpan>,
) {
    for &(s, e, span) in span_bounds {
        if e <= slice_start {
            continue;
        }
        if s >= slice_end {
            break;
        }
        if s >= slice_start && e <= slice_end {
            out.push((*span).clone());
        } else {
            let sub_start = s.max(slice_start);
            let sub_end = e.min(slice_end);
            if sub_start < sub_end {
                out.push(RubySpan {
                    text: full_text[sub_start..sub_end].to_owned(),
                    reading: None,
                });
            }
        }
    }
}

fn plain_text_matches(actual: &str, expected: &str) -> bool {
    if actual == expected {
        return true;
    }
    // Allow trivial whitespace differences (e.g. joining reply_ja + next_question_ja with/without space).
    let strip_ws = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    strip_ws(actual) == strip_ws(expected)
}

/// Splits `pending` into `(prefix, ruby_target)` where `ruby_target` is the trailing run of kanji
/// (plus any trailing `々`/`〆`) right before `[reading]`. If the model placed `[reading]` after
/// a kanji+okurigana token (rare), falls back to the trailing kanji-starting segment.
fn split_trailing_ruby_target(pending: &str) -> (&str, &str) {
    let chars: Vec<(usize, char)> = pending.char_indices().collect();
    if chars.is_empty() {
        return ("", "");
    }
    // Common case: immediately preceded by kanji run (e.g., `今日は` -> `今日[きょう]`).
    let mut idx = chars.len();
    while idx > 0 && is_kanji(chars[idx - 1].1) {
        idx -= 1;
    }
    if idx < chars.len() {
        let split_at = chars[idx].0;
        return (&pending[..split_at], &pending[split_at..]);
    }
    // Fallback: model wrote e.g. `食べる[たべる]` (trailing kana attached to kanji).
    let mut k_end = chars.len();
    while k_end > 0 && is_kana(chars[k_end - 1].1) {
        k_end -= 1;
    }
    let mut k_start = k_end;
    while k_start > 0 && is_kanji(chars[k_start - 1].1) {
        k_start -= 1;
    }
    if k_start < k_end {
        let split_at = chars[k_start].0;
        return (&pending[..split_at], &pending[split_at..]);
    }
    (pending, "")
}

/// Aligns prefix/suffix okurigana in `surface` against `reading_hira` so `<ruby>` attaches to kanji.
fn align_surface_ruby(surface: &str, reading_hira: &str, out: &mut Vec<RubySpan>) {
    out.extend(super::ruby_align::split_pieces(surface, reading_hira));
}

fn merge_plain_spans(spans: Vec<RubySpan>) -> Vec<RubySpan> {
    let mut merged: Vec<RubySpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        if span.reading.is_none() {
            if let Some(last) = merged.last_mut() {
                if last.reading.is_none() {
                    last.text.push_str(&span.text);
                    continue;
                }
            }
        }
        merged.push(span);
    }
    merged
}

pub fn hiragana_to_katakana(input: &str) -> String {
    input
        .chars()
        .map(|c| match c as u32 {
            0x3041..=0x3096 => char::from_u32(c as u32 + 0x60).unwrap_or(c),
            _ => c,
        })
        .collect()
}

pub fn katakana_to_hiragana(input: &str) -> String {
    input.chars().map(to_hira_char).collect()
}

/// Selects the spans covering a verbatim excerpt. A furigana span is indivisible;
/// plain spans may straddle a sentence boundary.
pub fn ruby_for_excerpt(spans: &[RubySpan], excerpt: &str) -> Option<Vec<RubySpan>> {
    let excerpt = excerpt.trim();
    if excerpt.is_empty() {
        return None;
    }
    let surface: String = spans.iter().map(|span| span.text.as_str()).collect();
    let mut matches = surface.match_indices(excerpt);
    let (start, _) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let end = start + excerpt.len();
    let mut offset = 0;
    let mut selected = Vec::new();
    for span in spans {
        let span_end = offset + span.text.len();
        let left = start.max(offset);
        let right = end.min(span_end);
        if left < right {
            if span.reading.is_some() && (left != offset || right != span_end) {
                return None;
            }
            selected.push(RubySpan {
                text: span.text[left - offset..right - offset].to_owned(),
                reading: span.reading.clone(),
            });
        }
        offset = span_end;
    }
    Some(selected)
}

/// Expands common numeric spellings emitted by ASR before tokenization can split counters.
pub fn expand_japanese_digits_to_kana(text: &str) -> String {
    const MONTHS: [&str; 12] = [
        "いち",
        "に",
        "さん",
        "し",
        "ご",
        "ろく",
        "しち",
        "はち",
        "く",
        "じゅう",
        "じゅういち",
        "じゅうに",
    ];
    const THINGS: [&str; 9] = [
        "ひとつ",
        "ふたつ",
        "みっつ",
        "よっつ",
        "いつつ",
        "むっつ",
        "ななつ",
        "やっつ",
        "ここのつ",
    ];
    let digit = |ch: char| match ch {
        '０'..='９' => char::from_u32(ch as u32 - '０' as u32 + '0' as u32),
        '0'..='9' => Some(ch),
        _ => None,
    };
    let mut chars = text.chars().peekable();
    let mut out = String::with_capacity(text.len());
    while let Some(ch) = chars.next() {
        let Some(first) = digit(ch) else {
            out.push(ch);
            continue;
        };
        let mut digits = String::from(first);
        while let Some(next) = chars.peek().copied().and_then(digit) {
            digits.push(next);
            chars.next();
        }
        let number = digits.parse::<usize>().unwrap_or(usize::MAX);
        let counter = chars.peek().copied();
        // Keep number + 日 intact: surface alone cannot distinguish dates from durations.
        if counter == Some('日') {
            out.push_str(&digits);
            continue;
        }
        let special = match (counter, number) {
            (Some('月'), 1..=12) => {
                chars.next();
                out.push_str(MONTHS[number - 1]);
                out.push_str("がつ");
                continue;
            }
            (Some('つ'), 1..=9) => Some(THINGS[number - 1]),
            (Some('人'), 1) => Some("ひとり"),
            (Some('人'), 2) => Some("ふたり"),
            (Some('本'), 1) => Some("いっぽん"),
            (Some('本'), 2) => Some("にほん"),
            (Some('本'), 3) => Some("さんぼん"),
            (Some('本'), 4) => Some("よんほん"),
            (Some('本'), 5) => Some("ごほん"),
            (Some('本'), 6) => Some("ろっぽん"),
            (Some('本'), 7) => Some("ななほん"),
            (Some('本'), 8) => Some("はっぽん"),
            (Some('本'), 9) => Some("きゅうほん"),
            (Some('本'), 10) => Some("じゅっぽん"),
            (Some('匹'), 1) => Some("いっぴき"),
            (Some('匹'), 2) => Some("にひき"),
            (Some('匹'), 3) => Some("さんびき"),
            (Some('匹'), 4) => Some("よんひき"),
            (Some('匹'), 5) => Some("ごひき"),
            (Some('匹'), 6) => Some("ろっぴき"),
            (Some('匹'), 7) => Some("ななひき"),
            (Some('匹'), 8) => Some("はっぴき"),
            (Some('匹'), 9) => Some("きゅうひき"),
            (Some('匹'), 10) => Some("じゅっぴき"),
            (Some('杯'), 1) => Some("いっぱい"),
            (Some('杯'), 2) => Some("にはい"),
            (Some('杯'), 3) => Some("さんばい"),
            (Some('杯'), 4) => Some("よんはい"),
            (Some('杯'), 5) => Some("ごはい"),
            (Some('杯'), 6) => Some("ろっぱい"),
            (Some('杯'), 7) => Some("ななはい"),
            (Some('杯'), 8) => Some("はっぱい"),
            (Some('杯'), 9) => Some("きゅうはい"),
            (Some('杯'), 10) => Some("じゅっぱい"),
            (Some('分'), 1) => Some("いっぷん"),
            (Some('分'), 2) => Some("にふん"),
            (Some('分'), 3) => Some("さんぷん"),
            (Some('分'), 4) => Some("よんふん"),
            (Some('分'), 5) => Some("ごふん"),
            (Some('分'), 6) => Some("ろっぷん"),
            (Some('分'), 7) => Some("ななふん"),
            (Some('分'), 8) => Some("はっぷん"),
            (Some('分'), 9) => Some("きゅうふん"),
            (Some('分'), 10) => Some("じゅっぷん"),
            (Some('歳'), 1) => Some("いっさい"),
            (Some('歳'), 2) => Some("にさい"),
            (Some('歳'), 3) => Some("さんさい"),
            (Some('歳'), 4) => Some("よんさい"),
            (Some('歳'), 5) => Some("ごさい"),
            (Some('歳'), 6) => Some("ろくさい"),
            (Some('歳'), 7) => Some("ななさい"),
            (Some('歳'), 8) => Some("はっさい"),
            (Some('歳'), 9) => Some("きゅうさい"),
            (Some('歳'), 10) => Some("じゅっさい"),
            (Some('回'), 1) => Some("いっかい"),
            (Some('回'), 6) => Some("ろっかい"),
            (Some('回'), 8) => Some("はっかい"),
            (Some('回'), 10) => Some("じゅっかい"),
            (Some('階'), 3) => Some("さんがい"),
            (Some('階'), 1) => Some("いっかい"),
            (Some('階'), 6) => Some("ろっかい"),
            (Some('階'), 8) => Some("はっかい"),
            (Some('階'), 10) => Some("じゅっかい"),
            (Some('時'), 4) => Some("よじ"),
            (Some('時'), 7) => Some("しちじ"),
            (Some('時'), 9) => Some("くじ"),
            (Some('羽'), 1) => Some("いちわ"),
            (Some('羽'), 2) => Some("にわ"),
            (Some('羽'), 3) => Some("さんば"),
            (Some('羽'), 4) => Some("よんわ"),
            (Some('羽'), 5) => Some("ごわ"),
            (Some('羽'), 6) => Some("ろくわ"),
            (Some('羽'), 7) => Some("ななわ"),
            (Some('羽'), 8) => Some("はちわ"),
            (Some('羽'), 9) => Some("きゅうわ"),
            (Some('羽'), 10) => Some("じゅうわ"),
            _ => None,
        };
        if let Some(reading) = special {
            chars.next();
            out.push_str(reading);
        } else if number <= 9_999 {
            push_number_kana(&mut out, number);
            let suffix = match counter {
                Some('人') => Some("にん"),
                Some('本') => Some("ほん"),
                Some('匹') => Some("ひき"),
                Some('杯') => Some("はい"),
                Some('分') => Some("ふん"),
                Some('歳') => Some("さい"),
                Some('回') => Some("かい"),
                Some('階') => Some("かい"),
                Some('羽') => Some("わ"),
                Some('時') => Some("じ"),
                Some('月') => Some("がつ"),
                Some('つ') => Some("つ"),
                _ => None,
            };
            if let Some(suffix) = suffix {
                chars.next();
                out.push_str(suffix);
            }
        } else {
            out.push_str(&digits);
        }
    }
    out
}

fn push_number_kana(out: &mut String, number: usize) {
    const DIGITS: [&str; 10] = [
        "ぜろ",
        "いち",
        "に",
        "さん",
        "よん",
        "ご",
        "ろく",
        "なな",
        "はち",
        "きゅう",
    ];
    let thousands = number / 1000 % 10;
    let hundreds = number / 100 % 10;
    let tens = number / 10 % 10;
    let thousands_reading = match thousands {
        0 => "",
        1 => "せん",
        3 => "さんぜん",
        8 => "はっせん",
        n => {
            out.push_str(DIGITS[n]);
            "せん"
        }
    };
    out.push_str(thousands_reading);
    let hundreds_reading = match hundreds {
        0 => "",
        1 => "ひゃく",
        3 => "さんびゃく",
        6 => "ろっぴゃく",
        8 => "はっぴゃく",
        n => {
            out.push_str(DIGITS[n]);
            "ひゃく"
        }
    };
    out.push_str(hundreds_reading);
    if tens > 0 {
        if tens > 1 {
            out.push_str(DIGITS[tens]);
        }
        out.push_str("じゅう");
    }
    if !number.is_multiple_of(10) || number == 0 {
        out.push_str(DIGITS[number % 10]);
    }
}

/// Converts tokenized Japanese text into pure kana for study-mode voice input:
/// kanji-containing tokens become hiragana readings, while katakana loanwords and plain kana
/// preserve their original surface script.
pub fn tokens_to_study_kana(tokens: &[Token]) -> String {
    let mut out = String::new();
    for tok in tokens {
        if tok.surface.chars().any(is_kanji) && !tok.reading_kana.is_empty() {
            out.push_str(&katakana_to_hiragana(&tok.reading_kana));
        } else {
            out.push_str(&tok.surface);
        }
    }
    out
}

/// Detects Korean Hangul characters (used to catch Cloud ASR language drift on Japanese speech).
pub fn contains_hangul(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xD7B0..=0xD7FF
        )
    })
}

/// Aligns a Japanese sentence with its full kana reading string (e.g. from bundled JLPT pattern
/// examples) into kanji-level `RubySpan`s using memoized anchor matching.
/// Returns `None` if `reading` is empty or cannot align cleanly (callers fall back to Lindera).
pub fn align_sentence_reading(surface: &str, reading: &str) -> Option<Vec<RubySpan>> {
    let surface = surface.trim();
    let reading = reading.trim();
    if surface.is_empty() {
        return Some(Vec::new());
    }
    if !surface.chars().any(is_kanji) {
        return Some(vec![RubySpan {
            text: surface.to_owned(),
            reading: None,
        }]);
    }
    if reading.is_empty() {
        return None;
    }

    // Split `surface` into alternating kanji / non-kanji runs.
    #[derive(Clone)]
    struct Run {
        is_kanji: bool,
        text: String,
        hira_chars: Vec<char>,
    }
    let mut runs: Vec<Run> = Vec::new();
    for ch in surface.chars() {
        let k = is_kanji(ch);
        if let Some(last) = runs.last_mut() {
            if last.is_kanji == k {
                last.text.push(ch);
                last.hira_chars.push(to_hira_char(ch));
                continue;
            }
        }
        runs.push(Run {
            is_kanji: k,
            text: ch.to_string(),
            hira_chars: vec![to_hira_char(ch)],
        });
    }

    let read_chars: Vec<char> = katakana_to_hiragana(reading).chars().collect();
    if read_chars.is_empty() {
        return None;
    }

    // Memoized recursive backtracking over (run_idx, read_pos).
    // Returns the list of (start, end) reading slices for each run.
    let n_runs = runs.len();
    let n_read = read_chars.len();
    let mut failed = vec![vec![false; n_read + 1]; n_runs + 1];
    let mut ranges: Vec<(usize, usize)> = vec![(0, 0); n_runs];

    fn solve(
        run_idx: usize,
        r_pos: usize,
        runs: &[Run],
        read_chars: &[char],
        failed: &mut [Vec<bool>],
        ranges: &mut [(usize, usize)],
    ) -> bool {
        if run_idx == runs.len() {
            // Allow trailing whitespace/punctuation in reading only if empty
            return r_pos == read_chars.len();
        }
        if failed[run_idx][r_pos] {
            return false;
        }
        let run = &runs[run_idx];
        if !run.is_kanji {
            let len = run.hira_chars.len();
            if r_pos + len <= read_chars.len()
                && read_chars[r_pos..r_pos + len] == run.hira_chars[..]
            {
                ranges[run_idx] = (r_pos, r_pos + len);
                if solve(run_idx + 1, r_pos + len, runs, read_chars, failed, ranges) {
                    return true;
                }
            }
            // Tolerate skipped ASCII/fullwidth whitespace in non-kanji anchors.
            let anchor_no_ws: Vec<char> = run
                .hira_chars
                .iter()
                .copied()
                .filter(|c| !c.is_whitespace())
                .collect();
            let mut r_cursor = r_pos;
            while r_cursor < read_chars.len() && read_chars[r_cursor].is_whitespace() {
                r_cursor += 1;
            }
            let mut a_idx = 0usize;
            while a_idx < anchor_no_ws.len() && r_cursor < read_chars.len() {
                if read_chars[r_cursor].is_whitespace() {
                    r_cursor += 1;
                    continue;
                }
                if read_chars[r_cursor] != anchor_no_ws[a_idx] {
                    break;
                }
                a_idx += 1;
                r_cursor += 1;
            }
            if a_idx == anchor_no_ws.len() && r_cursor != r_pos + len {
                ranges[run_idx] = (r_pos, r_cursor);
                if solve(run_idx + 1, r_cursor, runs, read_chars, failed, ranges) {
                    return true;
                }
            }
        } else {
            // Kanji run consumes at least 1 char and at most a reasonable upper bound.
            let min_end = (r_pos + 1).min(read_chars.len());
            let max_end = (r_pos + run.hira_chars.len() * 6 + 4).min(read_chars.len());
            for end in min_end..=max_end {
                ranges[run_idx] = (r_pos, end);
                if solve(run_idx + 1, end, runs, read_chars, failed, ranges) {
                    return true;
                }
            }
        }
        failed[run_idx][r_pos] = true;
        false
    }

    if !solve(0, 0, &runs, &read_chars, &mut failed, &mut ranges) {
        return None;
    }

    let mut spans = Vec::with_capacity(n_runs);
    for (run, &(start, end)) in runs.into_iter().zip(ranges.iter()) {
        if run.is_kanji {
            let r: String = read_chars[start..end].iter().collect();
            spans.push(RubySpan {
                text: run.text,
                reading: if r.is_empty() { None } else { Some(r) },
            });
        } else {
            spans.push(RubySpan {
                text: run.text,
                reading: None,
            });
        }
    }
    Some(merge_plain_spans(spans))
}

fn to_hira_char(c: char) -> char {
    let cp = c as u32;
    if (0x30A1..=0x30F6).contains(&cp) {
        char::from_u32(cp - 0x60).unwrap_or(c)
    } else {
        c
    }
}

fn is_kanji(c: char) -> bool {
    let cp = c as u32;
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || c == '々'
        || c == '〆'
}

fn is_kana(c: char) -> bool {
    let cp = c as u32;
    (0x3041..=0x3096).contains(&cp) || (0x30A1..=0x30F6).contains(&cp) || c == 'ー'
}

fn is_valid_kana_reading(s: &str) -> bool {
    !s.is_empty()
        && s.chars().any(is_kana)
        && s.chars()
            .all(|c| is_kana(c) || matches!(c, '・' | 'ゝ' | 'ゞ' | '\u{3099}' | '\u{309a}'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, reading: Option<&str>) -> RubySpan {
        RubySpan {
            text: text.to_owned(),
            reading: reading.map(str::to_owned),
        }
    }

    #[test]
    fn validates_reading_hints_and_normalizes_katakana() {
        let hint = ReadingHint::new(" 人気 ", " ニンキ ").unwrap();
        assert_eq!(hint.surface, "人気");
        assert_eq!(hint.reading, "にんき");

        assert!(ReadingHint::new("にんき", "にんき").is_none());
        assert!(ReadingHint::new("今日", "kyou").is_none());
        assert!(ReadingHint::new("", "きょう").is_none());
    }

    #[test]
    fn parses_inline_ruby_and_rejects_mismatched_plain_text() {
        let spans = parse_inline_ruby(
            "今日[きょう]は本当[ほんとう]に楽[たの]しかったよ。",
            "今日は本当に楽しかったよ。",
        )
        .expect("valid inline ruby");
        assert_eq!(spans[0].text, "今日");
        assert_eq!(spans[0].reading.as_deref(), Some("きょう"));
        assert_eq!(spans[1].text, "は");
        assert_eq!(spans[1].reading, None);
        assert_eq!(spans[2].text, "本当");
        assert_eq!(spans[2].reading.as_deref(), Some("ほんとう"));
        assert_eq!(spans[3].text, "に");
        assert_eq!(spans[4].text, "楽");
        assert_eq!(spans[4].reading.as_deref(), Some("たの"));
        assert_eq!(spans[5].text, "しかったよ。");

        // Hallucinated character change must fail verification and fall back.
        assert!(
            parse_inline_ruby("今日[きょう]は嬉[うれ]しかった。", "今日は楽しかった。").is_none()
        );
        assert!(parse_inline_ruby("今日[きょうは", "今日は").is_none());
    }

    #[test]
    fn applies_light_reading_hints_to_ruby_and_speech_text() {
        let baseline = vec![
            span("この", None),
            span("店", Some("みせ")),
            span("は", None),
            span("人気", Some("ひとけ")),
            span("が", None),
            span("高", Some("たか")),
            span("いし、", None),
            span("開", Some("ひら")),
            span("くのも", None),
            span("早", Some("はや")),
            span("いよ。", None),
        ];
        let hints = vec![
            ReadingHint::new("人気", "にんき").unwrap(),
            ReadingHint::new("開く", "あく").unwrap(),
        ];

        let updated = apply_reading_hints_to_ruby(baseline, &hints);
        let joined: String = updated.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(joined, "この店は人気が高いし、開くのも早いよ。");
        assert!(updated
            .iter()
            .any(|s| s.text == "人気" && s.reading.as_deref() == Some("にんき")));
        assert!(updated
            .iter()
            .any(|s| s.text == "開" && s.reading.as_deref() == Some("あ")));

        let speech = build_assisted_speech_text(
            "この店は人気が高いし、開くのも早いよ。",
            &hints,
            Some("この店は、人気が高いし、開くのも早いよ。"),
        );
        assert_eq!(speech, "この店は、にんきが高いし、あくのも早いよ。");
    }

    #[test]
    fn light_aligns_contextual_readings_of_the_same_word_by_position() {
        let reply = "この店の人気は高いけど、夜は人気がないよ。";
        let hints = [
            ReadingHint::new("店の人気", "みせのにんき").unwrap(),
            ReadingHint::new("人気がない", "ひとけがない").unwrap(),
        ];
        let candidate = "このみせのにんきは高いけど、夜は、ひとけがないよ。";
        assert_eq!(
            build_assisted_speech_text(reply, &hints, Some(candidate)),
            candidate
        );
        let partial = "この店の人気は高いけど、夜は、ひとけがないよ。";
        assert_eq!(
            build_assisted_speech_text(reply, &hints, Some(partial)),
            candidate
        );
        let swapped = "このみせのひとけは高いけど、夜はにんきがないよ。";
        assert_eq!(
            build_assisted_speech_text(reply, &hints, Some(swapped)),
            reply
        );
    }

    #[test]
    fn light_rejects_unrelated_changes_even_with_an_allowed_reading() {
        let reply = "今日は行くよ。 明日はどう？";
        let hints = [ReadingHint::new("今日", "きょう").unwrap()];
        for invalid in ["きょうは行かない。 明日はどう？", "きょうは行くよ。"]
        {
            assert_eq!(
                build_assisted_speech_text(reply, &hints, Some(invalid)),
                reply
            );
        }
    }

    #[test]
    fn full_allows_pauses_and_rejects_rewording_even_with_ruby() {
        let reply = "今日は行くよ。 明日はどう？";
        let hints = [ReadingHint::new("今日", "きょう").unwrap()];
        assert_eq!(
            build_full_speech_text(reply, &hints, Some("今日は、行くよ。明日はどう？")),
            "きょうは、行くよ。明日はどう？"
        );
        for invalid in [
            "今日は行かない。 明日はどう？",
            "きょうは行くよ。 明日はどう？",
        ] {
            assert_eq!(build_full_speech_text(reply, &hints, Some(invalid)), reply);
        }
    }

    #[test]
    fn rejects_unsafe_speech_ja_override() {
        let speech =
            build_assisted_speech_text("今日は本当にいい天気だね。", &[], Some("今天天气真好。"));
        assert_eq!(speech, "今日は本当にいい天気だね。");
    }
}

#[test]
fn expands_asr_digits_before_japanese_counter_segmentation() {
    assert_eq!(
        expand_japanese_digits_to_kana("５月12日、14日、20日、24日、1つ、2人、3本、5分、24歳、33、八月、10000"),
        "ごがつ12日、14日、20日、24日、ひとつ、ふたり、さんぼん、ごふん、にじゅうよんさい、さんじゅうさん、八月、10000"
    );
    assert_eq!(expand_japanese_digits_to_kana("4月7日"), "しがつ7日");
    assert_eq!(
        expand_japanese_digits_to_kana("9999"),
        "きゅうせんきゅうひゃくきゅうじゅうきゅう"
    );
}

#[test]
fn strips_leaked_inline_ruby_and_backfills_missing_kanji_and_sanitizes_laugh() {
    let leaked = "知[し]らないってば（笑）。まだ名前[なまえ]しか知[し]らないよ。";
    let (plain, salvaged) = strip_leaked_inline_ruby(leaked);
    assert_eq!(plain, "知らないってば（笑）。まだ名前しか知らないよ。");
    assert_eq!(salvaged.as_deref(), Some(leaked));

    let full = parse_inline_ruby("彼[かれ]は人気者だよ（笑）", "彼は人気者だよ（笑）").unwrap();
    let baseline = vec![
        RubySpan {
            text: "彼".into(),
            reading: Some("かれ".into()),
        },
        RubySpan {
            text: "は".into(),
            reading: None,
        },
        RubySpan {
            text: "人気者".into(),
            reading: Some("にんきもの".into()),
        },
        RubySpan {
            text: "だよ（".into(),
            reading: None,
        },
        RubySpan {
            text: "笑".into(),
            reading: Some("えみ".into()),
        },
        RubySpan {
            text: "）".into(),
            reading: None,
        },
    ];
    let merged = sanitize_laugh_ruby(backfill_missing_kanji_ruby(full, &baseline));
    assert!(merged
        .iter()
        .any(|s| s.text == "人気者" && s.reading.as_deref() == Some("にんきもの")));
    assert!(!merged.iter().any(|s| s.text == "笑" && s.reading.is_some()));
}

#[cfg(test)]
#[test]
fn persona_reading_takes_priority_over_model_speech_hints() {
    let persona = PersonaConfig {
        name: "桜".into(),
        reading_kana: "さくら".into(),
        ..PersonaConfig::default()
    };
    let hints = [ReadingHint::new("桜", "おう").unwrap()];
    assert_eq!(
        build_assisted_speech_text_for_persona("桜だよ。", &hints, Some("おうだよ。"), &persona),
        "さくらだよ。"
    );
    assert_eq!(
        build_full_speech_text_for_persona("桜だよ。", &hints, Some("桜だよ。"), &persona),
        "さくらだよ。"
    );
    let short = PersonaConfig {
        name: "星".into(),
        reading_kana: "せい".into(),
        ..PersonaConfig::default()
    };
    let contextual = [ReadingHint::new("星空", "ほしぞら").unwrap()];
    assert_eq!(
        build_assisted_speech_text_for_persona("星空がきれい", &contextual, None, &short),
        "ほしぞらがきれい"
    );
    assert_eq!(
        build_assisted_speech_text_for_persona("星は元気？", &[], None, &short),
        "せいは元気？"
    );
}

#[cfg(test)]
#[test]
fn empty_baseline_never_rewrites_all_kanji_to_kana() {
    let reply = "なんでもない話、けっこう好きだよ。";
    let baseline = vec![RubySpan {
        text: reply.into(),
        reading: None,
    }];
    let full = parse_inline_ruby("なんでもない話[はなし]、けっこう好[す]きだよ。", reply).unwrap();
    let hints = diff_ruby_hints(&baseline, &full);
    assert!(hints.is_empty());
    assert_eq!(build_full_speech_text(reply, &hints, None), reply);
}

#[cfg(test)]
mod cloud_speech_tests {
    use super::*;
    use crate::error::CoreResult;
    use crate::traits::SurfaceReadingRisk;

    struct ScriptedTokenizer {
        tokens: Vec<Token>,
        risks: Vec<(&'static str, SurfaceReadingRisk)>,
    }

    impl Tokenizer for ScriptedTokenizer {
        fn tokenize(&self, _text: &str) -> CoreResult<Vec<Token>> {
            Ok(self.tokens.clone())
        }
        fn furigana(&self, _text: &str) -> CoreResult<Vec<RubySpan>> {
            Ok(Vec::new())
        }
        fn reading_risk(&self, surface: &str) -> SurfaceReadingRisk {
            self.risks
                .iter()
                .find(|(k, _)| *k == surface)
                .map(|(_, r)| *r)
                .unwrap_or(SurfaceReadingRisk {
                    dictionary_available: true,
                    distinct_readings: 1,
                    has_person_name: false,
                })
        }
    }

    fn tok(surface: &str, reading_kana: &str) -> Token {
        Token {
            surface: surface.into(),
            base_form: surface.into(),
            reading_kana: reading_kana.into(),
            pos: "名詞".into(),
        }
    }

    #[test]
    fn quoted_particle_requires_pos_and_respects_persona_name() {
        let reply = "私は「いもうと」";
        let mut tokenizer = ScriptedTokenizer {
            tokens: vec![
                tok("私", "わたし"),
                tok("は", "は"),
                tok("「いもうと」", "いもうと"),
            ],
            risks: Vec::new(),
        };
        assert_eq!(
            build_cloud_speech_text_for_persona(reply, &[], &tokenizer, &PersonaConfig::default()),
            reply
        );
        tokenizer.tokens[1].pos = "助詞,係助詞".into();
        assert_eq!(
            build_cloud_speech_text_for_persona(reply, &[], &tokenizer, &PersonaConfig::default()),
            "私わ「いもうと」"
        );
        let persona = PersonaConfig {
            name: "私は".into(),
            reading_kana: "わたしは".into(),
            ..Default::default()
        };
        assert_eq!(
            build_cloud_speech_text_for_persona(reply, &[], &tokenizer, &persona),
            "わたしは「いもうと」"
        );
    }

    #[test]
    fn rewrites_only_explicit_positions_and_keeps_everyday_kanji_intact() {
        let reply = "人気の店も夜は人気がない。";
        let full_raw =
            parse_inline_ruby("人気[にんき]の店も夜は人気[ひとけ]がない。", reply).unwrap();
        let display_ruby = parse_inline_ruby(
            "人気[にんき]の店[みせ]も夜[よる]は人気[ひとけ]がない。",
            reply,
        )
        .unwrap();
        let tokenizer = ScriptedTokenizer {
            tokens: vec![
                tok("人気", "にんき"),
                tok("の", "の"),
                tok("店", "みせ"),
                tok("も", "も"),
                tok("夜", "よる"),
                tok("は", "は"),
                tok("人気", "にんき"),
                tok("が", "が"),
                tok("ない", "ない"),
                tok("。", "。"),
            ],
            risks: vec![(
                "人気",
                SurfaceReadingRisk {
                    dictionary_available: true,
                    distinct_readings: 2,
                    has_person_name: false,
                },
            )],
        };
        // Full mode explicit per-position annotations rewrite both targeted positions while
        // keeping Lindera-backfilled `店` and `夜` in kanji.
        assert_eq!(
            build_cloud_speech_text_with_evidence(
                reply,
                &display_ruby,
                &tokenizer,
                &PersonaConfig::default(),
                CloudReadingEvidence {
                    light_hints: &[],
                    explicit_full_ruby: Some(&full_raw),
                },
            ),
            "にんきの店も夜はひとけがない。"
        );

        // Light mode with an unanchored hint on a surface that occurs twice must NOT rewrite
        // either occurrence into the wrong reading.
        let light_hints = vec![ReadingHint::new("人気", "ひとけ").unwrap()];
        let light_ruby = apply_reading_hints_to_ruby(
            parse_inline_ruby(
                "人気[にんき]の店[みせ]も夜[よる]は人気[にんき]がない。",
                reply,
            )
            .unwrap(),
            &light_hints,
        );
        assert_eq!(
            build_cloud_speech_text_with_evidence(
                reply,
                &light_ruby,
                &tokenizer,
                &PersonaConfig::default(),
                CloudReadingEvidence {
                    light_hints: &light_hints,
                    explicit_full_ruby: None,
                },
            ),
            reply
        );
    }

    #[test]
    fn persona_replacement_preserves_neighboring_explicit_disambiguation_and_okurigana() {
        let reply = "星、今日は日和が開くね。";
        let full_raw =
            parse_inline_ruby("星[ほし]、今日は日和[ひより]が開[あ]くね。", reply).unwrap();
        let ruby =
            parse_inline_ruby("星[ほし]、今日[きょう]は日和[ひより]が開[あ]くね。", reply).unwrap();
        let tokenizer = ScriptedTokenizer {
            tokens: vec![
                tok("星", "ほし"),
                tok("、", "、"),
                tok("今日", "きょう"),
                tok("は", "は"),
                tok("日和", "ひより"),
                tok("が", "が"),
                tok("開く", "ひらく"),
                tok("ね", "ね"),
                tok("。", "。"),
            ],
            risks: vec![],
        };
        let persona = PersonaConfig {
            name: "星".into(),
            reading_kana: "せい".into(),
            ..PersonaConfig::default()
        };
        assert_eq!(
            build_cloud_speech_text_with_evidence(
                reply,
                &ruby,
                &tokenizer,
                &persona,
                CloudReadingEvidence {
                    light_hints: &[],
                    explicit_full_ruby: Some(&full_raw),
                },
            ),
            "せい、今日はひよりがあくね。"
        );
    }

    #[test]
    fn ha_and_he_initial_cloud_rewrites_use_katakana_only_when_explicitly_overridden() {
        let reply = "それとも今日の天気の話？";
        let baseline_ruby =
            parse_inline_ruby("それとも今日[きょう]の天気[てんき]の話[はなし]？", reply).unwrap();
        let tokenizer = ScriptedTokenizer {
            tokens: vec![
                tok("それとも", "それとも"),
                tok("今日", "きょう"),
                tok("の", "の"),
                tok("天気", "てんき"),
                tok("の", "の"),
                tok("話", "はなし"),
                tok("？", "？"),
            ],
            risks: vec![(
                "話",
                SurfaceReadingRisk {
                    dictionary_available: true,
                    distinct_readings: 3,
                    has_person_name: false,
                },
            )],
        };
        // Without explicit context override, ordinary sentence keeps original kanji.
        assert_eq!(
            build_cloud_speech_text_for_persona(
                reply,
                &baseline_ruby,
                &tokenizer,
                &PersonaConfig::default()
            ),
            reply
        );
        // When a context override rewrites a ha/he-initial token, katakana still protects it.
        let override_tok = ScriptedTokenizer {
            tokens: vec![
                tok("それとも", "それとも"),
                tok("今日", "きょう"),
                tok("の", "の"),
                tok("天気", "てんき"),
                tok("の", "の"),
                tok("話", "わ"),
                tok("？", "？"),
            ],
            risks: vec![],
        };
        assert_eq!(
            build_cloud_speech_text_for_persona(
                reply,
                &baseline_ruby,
                &override_tok,
                &PersonaConfig::default()
            ),
            "それとも今日の天気のハナシ？"
        );
    }

    #[test]
    fn missing_dictionary_never_mass_converts_kanji_for_cloud_tts() {
        let reply = "今日は可愛い名前だね。";
        let ruby =
            parse_inline_ruby("今日[きょう]は可愛[かわい]い名前[なまえ]だね。", reply).unwrap();
        let mock = crate::service::MockTokenizer;
        assert_eq!(
            build_cloud_speech_text_for_persona(reply, &ruby, &mock, &PersonaConfig::default()),
            reply
        );
    }
}

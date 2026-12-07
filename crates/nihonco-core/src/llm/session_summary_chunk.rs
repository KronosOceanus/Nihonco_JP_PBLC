//! Size the exact compact JSON placed in the summary model's user message.

use super::{HISTORY_CHARS, SummaryTurn, bounded};
use serde::Serialize;

#[derive(Serialize)]
struct Input<'a> {
    previous_summary: Option<&'a str>,
    turns: &'a [SummaryTurn],
}

impl Input<'_> {
    fn to_json(&self) -> String {
        serde_json::to_string(self).expect("summary input contains only strings and arrays")
    }
}

pub(super) struct SerializedChunk {
    pub(super) previous: Option<String>,
    pub(super) turns: Vec<SummaryTurn>,
    // Keep the original for the privacy check even when a long first turn was clipped.
    pub(super) unclipped_first: Option<SummaryTurn>,
    remaining: usize,
}

impl SerializedChunk {
    pub(super) fn new(previous: Option<String>) -> Self {
        let envelope = Input {
            previous_summary: previous.as_deref(),
            turns: &[],
        }
        .to_json();
        Self {
            previous,
            turns: Vec::new(),
            unclipped_first: None,
            remaining: HISTORY_CHARS - envelope.chars().count(),
        }
    }

    pub(super) fn push(&mut self, turn: SummaryTurn) -> bool {
        let separator = usize::from(!self.turns.is_empty());
        let size = encoded_len(&turn);
        if size + separator <= self.remaining {
            self.turns.push(turn);
            self.remaining -= size + separator;
            return true;
        }
        if !self.turns.is_empty() {
            return false;
        }
        // One unusually long turn must make progress. Cap the length of each field
        // evenly, measuring the real JSON after escaping on every bisection step.
        let limit = turn
            .user
            .chars()
            .count()
            .max(
                turn.reply_ja
                    .as_deref()
                    .map_or(0, |text| text.chars().count()),
            )
            .max(
                turn.reply_zh
                    .as_deref()
                    .map_or(0, |text| text.chars().count()),
            );
        let mut low = 0;
        let mut high = limit;
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if encoded_len(&clip(&turn, middle)) <= self.remaining {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        self.turns.push(clip(&turn, low));
        self.unclipped_first = Some(turn);
        self.remaining = 0;
        true
    }

    pub(super) fn to_json(&self) -> String {
        Input {
            previous_summary: self.previous.as_deref(),
            turns: &self.turns,
        }
        .to_json()
    }
}

fn encoded_len(turn: &SummaryTurn) -> usize {
    serde_json::to_string(turn)
        .expect("summary turn contains only strings")
        .chars()
        .count()
}

fn clip(turn: &SummaryTurn, max_chars: usize) -> SummaryTurn {
    let clipped = |text: &str| bounded(text, max_chars).to_owned();
    SummaryTurn {
        user: clipped(&turn.user),
        practice_scene: turn.practice_scene.clone(),
        reply_ja: turn.reply_ja.as_deref().map(clipped),
        reply_zh: turn.reply_zh.as_deref().map(clipped),
    }
}

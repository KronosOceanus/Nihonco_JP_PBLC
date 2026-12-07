//! Native Sudachi tokenizer backed by the external mmap `system_core.dic`.
use std::path::{Path, PathBuf};

use nihonco_core::dto::{RubySpan, Token};
use nihonco_core::jp::reading_assist::katakana_to_hiragana;
use nihonco_core::jp::ruby_align::align_tokens_to_ruby;
use nihonco_core::pause_comma::SyntaxBoundary;
use nihonco_core::traits::Tokenizer;

use crate::pause_syntax::{self, Morpheme};
use nihonco_core::{CoreError, CoreResult};
use suiko_sudachi::analysis::stateless_tokenizer::StatelessTokenizer;
use suiko_sudachi::analysis::{Mode, Tokenize};
use suiko_sudachi::config::Config;
use suiko_sudachi::dic::dictionary::JapaneseDictionary;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SudachiSplitMode {
    #[default]
    A,
    B,
}

impl From<SudachiSplitMode> for Mode {
    fn from(value: SudachiSplitMode) -> Self {
        match value {
            SudachiSplitMode::A => Mode::A,
            SudachiSplitMode::B => Mode::B,
        }
    }
}

/// Sudachi's dictionary internally memory-maps the external binary dictionary.
pub struct SudachiTokenizer {
    dictionary: JapaneseDictionary,
    mode: SudachiSplitMode,
}

impl SudachiTokenizer {
    pub fn from_dir(dict_dir: impl AsRef<Path>, mode: SudachiSplitMode) -> CoreResult<Self> {
        let path = dict_dir.as_ref().join("system_core.dic");
        if !path.is_file() {
            return Err(CoreError::Tokenizer(format!(
                "Sudachi Core dictionary does not exist: {}",
                path.display()
            )));
        }
        let config = Config::new(
            None,
            dict_dir.as_ref().parent().map(Path::to_path_buf),
            Some(path),
        )
        .map_err(|error| CoreError::Tokenizer(format!("failed to configure Sudachi: {error}")))?;
        let dictionary = JapaneseDictionary::from_cfg(&config).map_err(|error| {
            CoreError::Tokenizer(format!("failed to mmap Sudachi dictionary: {error}"))
        })?;
        Ok(Self { dictionary, mode })
    }

    pub fn mode(&self) -> SudachiSplitMode {
        self.mode
    }
    pub fn dictionary_path(dict_dir: impl AsRef<Path>) -> PathBuf {
        dict_dir.as_ref().join("system_core.dic")
    }

    fn pause_morphemes(&self, text: &str) -> Vec<Morpheme> {
        let tokenizer = StatelessTokenizer::new(&self.dictionary);
        let Ok(list) = tokenizer.tokenize(text, self.mode.into(), false) else {
            return Vec::new();
        };
        let mut end = 0;
        let mut syntax = Vec::with_capacity(list.len());
        for token in list.iter() {
            let span = token.begin()..token.end();
            if span.is_empty() || span.start != end || text.get(span.clone()) != Some(&*token.surface()) {
                return Vec::new();
            }
            end = span.end;
            let pos: Vec<_> = token.part_of_speech().iter().map(String::as_str).collect();
            let role = pause_syntax::role(&pos, token.is_oov());
            syntax.push(Morpheme { span, role });
        }
        if end != text.len() {
            return Vec::new();
        }
        syntax
    }
}

impl Tokenizer for SudachiTokenizer {
    fn tokenize(&self, text: &str) -> CoreResult<Vec<Token>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let tokenizer = StatelessTokenizer::new(&self.dictionary);
        let list = tokenizer
            .tokenize(text, self.mode.into(), false)
            .map_err(|error| CoreError::Tokenizer(format!("Sudachi tokenize failed: {error}")))?;
        let mut out = Vec::with_capacity(list.len());
        for morpheme in list.iter() {
            if morpheme.begin() == morpheme.end() {
                continue;
            }
            let surface = morpheme.surface().to_string();
            if surface.is_empty() {
                continue;
            }
            let reading = morpheme.reading_form();
            let reading = if reading.is_empty() || reading == "*" {
                surface.clone()
            } else {
                katakana_to_hiragana(reading)
            };
            let base = morpheme.dictionary_form();
            let base_form = if base.is_empty() || base == "*" {
                surface.clone()
            } else {
                base.to_owned()
            };
            out.push(Token {
                surface,
                base_form,
                reading_kana: reading,
                pos: morpheme.part_of_speech().join(","),
            });
        }
        Ok(out)
    }

    fn pause_comma_boundaries(&self, text: &str) -> Vec<SyntaxBoundary> {
        pause_syntax::boundaries(text, &self.pause_morphemes(text))
    }

    fn pause_comma_model_boundaries(&self, text: &str, proposals: &[usize]) -> Vec<SyntaxBoundary> {
        pause_syntax::model_boundaries(text, &self.pause_morphemes(text), proposals)
    }

    fn furigana(&self, text: &str) -> CoreResult<Vec<RubySpan>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let tokens = self.tokenize(text)?;
        Ok(align_tokens_to_ruby(&tokens))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_external_dictionary_fails_clearly_and_never_embeds() {
        let path = std::env::temp_dir().join("nihonco-sudachi-dict-does-not-exist");
        let _ = std::fs::remove_dir_all(&path);
        let error = match SudachiTokenizer::from_dir(&path, SudachiSplitMode::B) {
            Err(error) => error,
            Ok(_) => panic!("missing system dictionary must not load"),
        };
        assert!(error.to_string().contains("system_core.dic"));
    }

    #[test]
    fn real_external_dictionary_tokenizes_and_aligns_when_available() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime/sudachi/20261015");
        if !path.join("system_core.dic").is_file() {
            return;
        }
        let tokenizer_a = SudachiTokenizer::from_dir(&path, SudachiSplitMode::A).unwrap();
        let tokens_a = tokenizer_a.tokenize("東京都立大学で学生生活を始めた").unwrap();
        assert_eq!(
            tokens_a.iter().map(|token| token.surface.as_str()).collect::<String>(),
            "東京都立大学で学生生活を始めた"
        );
        let tokenizer = SudachiTokenizer::from_dir(path, SudachiSplitMode::B).unwrap();
        let tokens = tokenizer
            .tokenize("今日は二人でお買い物をしました")
            .unwrap();
        assert!(!tokens.is_empty());
        assert_eq!(
            tokens
                .iter()
                .map(|token| token.surface.as_str())
                .collect::<String>(),
            "今日は二人でお買い物をしました"
        );
        let spans = tokenizer.furigana("お買い物").unwrap();
        assert_eq!(
            spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>(),
            "お買い物"
        );
    }

    #[test]
    fn mode_defaults_to_a() {
        assert_eq!(SudachiSplitMode::default(), SudachiSplitMode::A);
    }
}

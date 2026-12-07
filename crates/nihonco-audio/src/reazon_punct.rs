//! Optional punctuation proposals for ReazonSpeech. Align and render them in the chat layer.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{atomic::AtomicBool, Mutex};
use std::time::SystemTime;

use nihonco_core::assets::{reazon_punct_filenames, validate_reazon_punct};
use tokenizers::{NormalizedString, Normalizer, Tokenizer};
use unicode_segmentation::UnicodeSegmentation;

mod ort;

type FileStamp = (u64, SystemTime, SystemTime);

pub(super) struct PunctuationModel {
    directory: PathBuf,
    dll: PathBuf,
    cache: Mutex<Option<CachedModel>>,
}

struct CachedModel {
    stamp: Vec<FileStamp>,
    session: Option<ModelSession>,
}

impl PunctuationModel {
    pub(super) fn new(directory: &Path, runtime: &Path) -> Self {
        Self {
            directory: directory.to_owned(),
            dll: runtime.join("onnxruntime.dll"),
            cache: Mutex::new(None),
        }
    }

    pub(super) fn proposals(&self, text: &str) -> Vec<usize> {
        self.try_proposals(text).unwrap_or_default()
    }

    fn try_proposals(&self, text: &str) -> Option<Vec<usize>> {
        // Bound inference work for long ASR segments without inventing a new end of sentence.
        if text.is_empty() || text.chars().count() > 512 {
            return None;
        }
        let mut cache = self.cache.lock().ok()?;
        let stamp: Option<Vec<_>> = reazon_punct_filenames()
            .map(|name| self.directory.join(name))
            .into_iter()
            .chain([self.dll.clone()])
            .map(|path| {
                let meta = fs::symlink_metadata(path).ok()?;
                meta.is_file()
                    .then_some((meta.len(), meta.created().ok()?, meta.modified().ok()?))
            })
            .collect();
        let Some(stamp) = stamp else {
            *cache = None;
            return None;
        };
        if cache.as_ref().is_none_or(|cached| cached.stamp != stamp) {
            *cache = Some(CachedModel {
                stamp,
                session: ModelSession::load(&self.directory, &self.dll),
            });
        }
        let cached = cache.as_mut()?;
        let result = cached.session.as_ref()?.proposals(text);
        if result.is_none() {
            cached.session = None;
        }
        result
    }
}

struct ModelSession {
    tokenizer: Tokenizer,
    ort: ort::Session,
}

impl ModelSession {
    fn load(directory: &Path, dll: &Path) -> Option<Self> {
        validate_reazon_punct(directory, &AtomicBool::new(false)).ok()?;
        // The pinned asset contains the postprocessor and vocabulary in tokenizer.json.
        // The pinned config defines the five logits in order: O, 、, 。, ？, ！.
        let tokenizer = Tokenizer::from_file(directory.join("tokenizer.json")).ok()?;
        let ort = ort::Session::load(dll, &directory.join("punct_4class.int8.onnx"))?;
        Some(Self { tokenizer, ort })
    }

    fn proposals(&self, text: &str) -> Option<Vec<usize>> {
        if let Some(normalizer) = self.tokenizer.get_normalizer() {
            let mut normalized = NormalizedString::from(text);
            if normalizer.normalize(&mut normalized).is_err() || normalized.get() != text {
                return Some(Vec::new());
            }
        }
        let Ok(encoding) = self.tokenizer.encode(text, true) else {
            return Some(Vec::new());
        };
        let mut ids: Vec<_> = encoding.get_ids().iter().map(|&id| i64::from(id)).collect();
        let mut mask: Vec<_> = encoding
            .get_attention_mask()
            .iter()
            .map(|&m| i64::from(m))
            .collect();
        let logits = self.ort.logits(&mut ids, &mut mask)?;
        Some(proposed_offsets(text, &encoding, &logits, |token| {
            self.tokenizer
                .get_added_vocabulary()
                .is_special_token(token)
        }))
    }
}

fn proposed_offsets(
    text: &str,
    encoding: &tokenizers::Encoding,
    logits: &[[f32; 5]],
    is_special: impl Fn(&str) -> bool,
) -> Vec<usize> {
    let edges: Vec<_> = text
        .grapheme_indices(true)
        .map(|(offset, _)| offset)
        .collect();
    encoding
        .get_offsets()
        .iter()
        .zip(encoding.get_tokens())
        .zip(encoding.get_special_tokens_mask())
        .zip(logits)
        .filter_map(|(((&(start, end), token), &special), scores)| {
            let slice = text.get(start..end)?;
            if special != 0
                || is_special(token)
                || slice.is_empty()
                || edges.binary_search(&start).is_err()
                || edges.binary_search(&end).is_err()
                || token.replace('▁', " ") != slice
            {
                return None;
            }
            predicts_boundary(scores).then_some(end)
        })
        .collect()
}

fn predicts_boundary(scores: &[f32; 5]) -> bool {
    if !scores.iter().all(|score| score.is_finite()) {
        return false;
    }
    let max = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let normalizer: f32 = scores.iter().map(|score| (score - max).exp()).sum();
    let comma_allowed = (scores[1] - max).exp() / normalizer >= 0.8;
    // Apply the publisher's gates before argmax. Lower label IDs win exact ties.
    (comma_allowed && scores[1] > scores[0]) || scores[2].max(scores[3]) > scores[0]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sudachi_tokenizer::{SudachiSplitMode, SudachiTokenizer};
    use crate::tokenizer::LinderaTokenizer;
    use nihonco_core::traits::Tokenizer as Dictionary;

    fn with_dictionaries(check: impl Fn(&dyn Dictionary)) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime");
        let ipadic = root.join("lindera-ipadic");
        if ipadic.join("metadata.json").is_file() {
            check(&LinderaTokenizer::from_dir(ipadic).unwrap());
        }
        let sudachi = root.join("sudachi/20261015");
        if sudachi.join("system_core.dic").is_file() {
            for mode in [SudachiSplitMode::A, SudachiSplitMode::B] {
                check(&SudachiTokenizer::from_dir(&sudachi, mode).unwrap());
            }
        }
    }

    const BOUNDARIES: [(&str, &str); 4] = [
        ("さっき聞けなかった", "もう一度言う"),
        ("さっききけなかった", "もういちどいう"),
        (
            "ごめんなさい",
            "もうもう一度言っていいのかな私さっきちょっと",
        ),
        (
            "ごめんなさい",
            "もうもういちどいっていいのかなわたしさっきちょっと",
        ),
    ];

    #[test]
    fn dictionary_accepts_model_clause_edges_and_blocks_unsafe_proposals() {
        with_dictionaries(|dictionary| {
            for (left, right) in BOUNDARIES {
                let text = format!("{left}{right}");
                assert_eq!(
                    dictionary
                        .pause_comma_model_boundaries(&text, &[left.len()])
                        .len(),
                    1,
                    "{left} | {right}"
                );
            }
            for (left, right) in [
                ("気象", "庁"),
                ("食べて", "いる"),
                ("あの", "ゴール"),
                ("私", "さっき"),
                ("雨が降った", "、早く帰る"),
                ("雨が降った、", "早く帰る"),
                ("走った", "からすぐ帰る"),
                ("き", "って"),
                ("スー", "パー"),
            ] {
                assert!(
                    dictionary
                        .pause_comma_model_boundaries(&format!("{left}{right}"), &[left.len()],)
                        .is_empty(),
                    "{left} | {right}"
                );
            }
        });
    }

    #[test]
    fn logits_gate_comma_and_never_propose_exclamations() {
        assert!(!predicts_boundary(&[0., 1., -3., -3., -3.]));
        assert!(predicts_boundary(&[0., 3., -3., -3., -3.]));
        assert!(!predicts_boundary(&[0., -3., -3., -3., 10.]));
        assert!(predicts_boundary(&[0., 5., 4., -3., 10.]));
        assert!(!predicts_boundary(&[0., f32::NAN, 5., 5., 5.]));
    }

    #[test]
    fn offsets_require_original_bytes_and_whole_graphemes() {
        use tokenizers::Encoding;
        let text = "あいが字";
        let encoding = Encoding::new(
            vec![1; 5],
            vec![0; 5],
            ["あ", "イ", "か", "字", "字"].map(str::to_owned).to_vec(),
            vec![None; 5],
            vec![(0, 3), (3, 6), (6, 9), (12, 15), (13, 15)],
            vec![0, 0, 0, 1, 0],
            vec![1; 5],
            Vec::new(),
            Default::default(),
        );
        let logits = [[0., 0., 3., 0., 0.]; 5];
        assert_eq!(proposed_offsets(text, &encoding, &logits, |_| false), [3]);
        assert!(proposed_offsets(text, &encoding, &logits, |token| token == "あ").is_empty());
    }

    #[test]
    fn absent_or_corrupt_bundle_falls_back() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("bundle");
        let model = PunctuationModel::new(&bundle, tmp.path());
        assert!(model.proposals("ごめんなさいもう一度言う").is_empty());
        fs::create_dir(&bundle).unwrap();
        fs::write(tmp.path().join("onnxruntime.dll"), b"invalid").unwrap();
        for name in reazon_punct_filenames() {
            fs::write(bundle.join(name), b"invalid").unwrap();
        }
        assert!(model.proposals("ごめんなさいもう一度言う").is_empty());
        assert!(model
            .cache
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .session
            .is_none());
    }

    #[test]
    #[ignore = "requires the verified optional bundle and sherpa 1.23.2 runtime DLL"]
    fn reazon_punctuation_real_onnx() {
        let bundle = PathBuf::from(std::env::var_os("NIHONCO_PUNCT_TEST_BUNDLE").unwrap());
        let runtime = PathBuf::from(std::env::var_os("NIHONCO_PUNCT_TEST_RUNTIME").unwrap());
        let model = PunctuationModel::new(&bundle, &runtime);
        use nihonco_core::dto::{AsrBackendInfo, AsrOptions, AsrResult, AsrSegment};
        use nihonco_core::pause_comma::{SegmentPauses, TimedBoundary};
        use nihonco_core::service::MockAsrEngine;
        use nihonco_core::traits::{AsrEngine, AsrInputEvidence};
        use nihonco_core::{CoreResult, CoreService};
        use std::sync::Arc;

        struct TestAsr {
            model: PunctuationModel,
            text: String,
            cut: usize,
            with_valley: bool,
        }

        impl AsrEngine for TestAsr {
            fn active_backend(&self) -> AsrBackendInfo {
                MockAsrEngine.active_backend()
            }

            fn transcribe(&self, _: &[f32], _: &AsrOptions) -> CoreResult<AsrResult> {
                Ok(AsrResult {
                    text: self.text.clone(),
                    segments: vec![AsrSegment {
                        text: self.text.clone(),
                        start_ms: 0,
                        end_ms: 4_000,
                        intonation: None,
                    }],
                    backend: self.active_backend(),
                    elapsed_ms: 0,
                })
            }

            fn transcribe_with_pauses(
                &self,
                pcm: &[f32],
                options: &AsrOptions,
                _: AsrInputEvidence,
            ) -> CoreResult<(AsrResult, Vec<SegmentPauses>)> {
                let pauses = self.with_valley.then(|| SegmentPauses {
                    segment: 0,
                    anchors: vec![TimedBoundary {
                        byte: self.cut,
                        sample: 24_000,
                    }],
                    valleys: std::iter::once(20_000..28_000).collect(),
                });
                Ok((self.transcribe(pcm, options)?, pauses.into_iter().collect()))
            }

            fn pause_comma_proposals(&self, text: &str) -> Vec<usize> {
                assert!(
                    self.with_valley,
                    "no model inference without a qualified valley"
                );
                self.model.proposals(text)
            }
        }

        for (left, right) in BOUNDARIES {
            let text = format!("{left}{right}");
            assert!(model.proposals(&text).contains(&left.len()), "{text}");
        }
        let core = CoreService::with_mocks();
        let mut config = core.get_config().unwrap();
        config.asr.provider_mode = nihonco_core::dto::AsrProviderMode::ReazonSpeechLocal;
        config.asr.reazon_pause_comma = true;
        core.update_config(config).unwrap();
        let ipadic =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime/lindera-ipadic");
        core.set_tokenizer(Arc::new(LinderaTokenizer::from_dir(ipadic).unwrap()))
            .unwrap();
        for (left, right, with_valley) in BOUNDARIES
            .map(|(left, right)| (left, right, true))
            .into_iter()
            .chain([(
                "ごめんなさいもうもう一度言っていいのかな私",
                "さっきちょっと",
                false,
            )])
        {
            let text = format!("{left}{right}");
            core.set_asr_engine(Arc::new(TestAsr {
                model: PunctuationModel::new(&bundle, &runtime),
                text: text.clone(),
                cut: left.len(),
                with_valley,
            }))
            .unwrap();
            let (result, commas) = core
                .transcribe_chat_pcm_on_route(
                    &[],
                    &AsrOptions::default(),
                    AsrInputEvidence::RawPtt,
                    None,
                )
                .unwrap();
            assert_eq!(result.text, text);
            assert_eq!(
                commas.render(&result.text, &result.text),
                with_valley.then(|| format!("{left}、{right}")),
            );
        }
        for text in ["気象庁", "食べている", "あのゴールでいいのかな？"] {
            assert!(model.proposals(text).is_empty(), "{text}");
        }
    }
}

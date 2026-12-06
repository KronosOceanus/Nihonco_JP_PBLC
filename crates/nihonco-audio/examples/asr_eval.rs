//! Evaluates one ASR engine against a JSON manifest using real inference.
//! Run with: cargo run --locked -p nihonco-audio --example asr_eval -- --help

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Instant;

use nihonco_audio::asr_cloud::{CloudAiAsrConfig, CloudAiAsrEngine};
use nihonco_audio::asr_reazon::ReazonSpeechEngine;
use nihonco_audio::asr_whisper::{WhisperConfig, WhisperDynamicEngine};
use nihonco_audio::{wav, AsrEngine};
use nihonco_core::dto::{AsrBackendInfo, AsrBackendPreference, AsrOptions, ReazonModelVariant};
use serde::{Deserialize, Serialize};

const USAGE: &str = "\
asr_eval --manifest <path> --engine <whisper|reazon|cloud> [options]
  Local engines: --model <path> --runtime-dir <path>
  Whisper:       --backend <auto|vulkan|cuda|cpu> (default: auto)
  ReazonSpeech:  --variant <int8|fp32> (default: int8) --vad <path>
  Cloud:         --cloud-url <url> --cloud-key-env <variable> [--cloud-model <name>]
  All engines:   --language <override> --out <report.json>

Manifest: [{\"id\":\"hello\",\"wav\":\"hello.wav\",\"reference\":\"こんにちは\",
            \"language\":\"ja\",\"category\":\"ja\",\"expected_exact\":true}]
Relative WAV paths are resolved from the manifest directory. Categories are
ja, zh, mixed, short_cmd, negative, and noise. Languages are ja, zh, and auto.
The summary is printed to stdout. --out also records each sample and its result.";

const FLAGS: &[&str] = &[
    "--manifest",
    "--engine",
    "--model",
    "--runtime-dir",
    "--variant",
    "--vad",
    "--backend",
    "--language",
    "--cloud-url",
    "--cloud-key-env",
    "--cloud-model",
    "--out",
];

type EvalResult<T> = Result<T, Box<dyn Error>>;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Category {
    Ja,
    Zh,
    Mixed,
    ShortCmd,
    Negative,
    Noise,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Language {
    Ja,
    Zh,
    Auto,
}

impl Language {
    fn code(self) -> &'static str {
        match self {
            Self::Ja => "ja",
            Self::Zh => "zh",
            Self::Auto => "auto",
        }
    }
}

#[derive(Debug, Deserialize)]
struct Sample {
    id: String,
    wav: PathBuf,
    reference: String,
    language: Language,
    category: Category,
    expected_exact: Option<bool>,
}

#[derive(Serialize)]
struct SampleResult {
    id: String,
    wav: PathBuf,
    language: String,
    category: Category,
    reference: String,
    transcript: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_exact: Option<bool>,
    exact_match: bool,
    edit_distance: usize,
    reference_chars: usize,
    elapsed_ms: f64,
}

#[derive(Serialize)]
struct Metrics {
    samples: usize,
    cer: Option<f64>,
    short_cmd_exact_rate: Option<f64>,
    negative_false_trigger_rate: Option<f64>,
    p50_ms: Option<f64>,
    p90_ms: Option<f64>,
    max_ms: Option<f64>,
}

#[derive(Serialize)]
struct Summary<'a> {
    engine: &'a str,
    backend: AsrBackendInfo,
    overall: Metrics,
    by_category: BTreeMap<Category, Metrics>,
}

#[derive(Serialize)]
struct Report<'a> {
    summary: Summary<'a>,
    samples: Vec<SampleResult>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}

fn require<'a>(flags: &'a BTreeMap<String, String>, flag: &str) -> io::Result<&'a str> {
    flags
        .get(flag)
        .map(String::as_str)
        .ok_or_else(|| invalid(format!("missing {flag}")))
}

fn open_engine(engine: &str, flags: &BTreeMap<String, String>) -> EvalResult<Box<dyn AsrEngine>> {
    match engine {
        "whisper" => {
            let backend_preference =
                match flags.get("--backend").map(String::as_str).unwrap_or("auto") {
                    "auto" => AsrBackendPreference::Auto,
                    "vulkan" => AsrBackendPreference::Vulkan,
                    "cuda" => AsrBackendPreference::Cuda,
                    "cpu" => AsrBackendPreference::Cpu,
                    _ => return Err(invalid("--backend must be auto, vulkan, cuda, or cpu").into()),
                };
            Ok(Box::new(WhisperDynamicEngine::new(WhisperConfig {
                runtime_dir: require(flags, "--runtime-dir")?.into(),
                model_path: require(flags, "--model")?.into(),
                backend_preference,
                n_threads: 0,
                flash_attn: true,
            })?))
        }
        "reazon" => {
            let variant = match flags.get("--variant").map(String::as_str).unwrap_or("int8") {
                "int8" => ReazonModelVariant::Int8,
                "fp32" => ReazonModelVariant::Fp32,
                _ => return Err(invalid("--variant must be int8 or fp32").into()),
            };
            Ok(Box::new(ReazonSpeechEngine::new(
                Path::new(require(flags, "--model")?),
                Path::new(require(flags, "--runtime-dir")?),
                variant,
                flags.get("--vad").map(Path::new),
            )?))
        }
        "cloud" => {
            let url = require(flags, "--cloud-url")?;
            let key_name = require(flags, "--cloud-key-env")?;
            let key = env::var(key_name).map_err(|_| {
                invalid("cannot read API key from the requested environment variable")
            })?;
            Ok(Box::new(CloudAiAsrEngine::new(CloudAiAsrConfig::new(
                url,
                key,
                flags.get("--cloud-model").cloned(),
            ))?))
        }
        _ => Err(invalid("--engine must be whisper, reazon, or cloud").into()),
    }
}

fn parse_manifest(json: &[u8]) -> EvalResult<Vec<Sample>> {
    let samples: Vec<Sample> = serde_json::from_slice(json)?;
    if samples.is_empty() {
        return Err(invalid("the manifest must contain at least one sample").into());
    }
    Ok(samples)
}

fn normalize(text: &str) -> Vec<char> {
    const PUNCTUATION: &str =
        "、。，．？！：；・…‥「」『』（）【】《》〈〉〔〕［］｛｝“”‘’〜～—–,.?!:;\"'()[]{}<>-";
    text.chars()
        .filter(|c| !c.is_whitespace() && !PUNCTUATION.contains(*c))
        .collect()
}

fn edit_distance(reference: &[char], transcript: &[char]) -> usize {
    let mut row: Vec<_> = (0..=transcript.len()).collect();
    for (i, expected) in reference.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, actual) in transcript.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(expected != actual))
                .min(row[j] + 1)
                .min(above + 1);
            diagonal = above;
        }
    }
    row[transcript.len()]
}

fn ratio(numerator: usize, denominator: usize) -> Option<f64> {
    (denominator > 0).then(|| numerator as f64 / denominator as f64)
}

// Nearest-rank percentile. Input latencies are sorted and percent is in 1..=100.
fn percentile(sorted: &[f64], percent: usize) -> Option<f64> {
    let rank = (sorted.len() * percent).div_ceil(100);
    sorted.get(rank.checked_sub(1)?).copied()
}

fn summarize(samples: &[&SampleResult]) -> Metrics {
    let mut edits = 0;
    let mut reference_chars = 0;
    let mut short_commands = 0;
    let mut short_matches = 0;
    let mut negatives = 0;
    let mut false_triggers = 0;
    let mut latencies = Vec::with_capacity(samples.len());
    for sample in samples {
        edits += sample.edit_distance;
        reference_chars += sample.reference_chars;
        latencies.push(sample.elapsed_ms);
        match sample.category {
            Category::ShortCmd => {
                short_commands += 1;
                short_matches += usize::from(sample.exact_match);
            }
            Category::Negative => {
                negatives += 1;
                false_triggers += usize::from(!sample.transcript.trim().is_empty());
            }
            _ => {}
        }
    }
    latencies.sort_unstable_by(f64::total_cmp);
    Metrics {
        samples: samples.len(),
        // Corpus CER is the sum of edits divided by the sum of reference lengths.
        cer: ratio(edits, reference_chars),
        short_cmd_exact_rate: ratio(short_matches, short_commands),
        negative_false_trigger_rate: ratio(false_triggers, negatives),
        p50_ms: percentile(&latencies, 50),
        p90_ms: percentile(&latencies, 90),
        max_ms: latencies.last().copied(),
    }
}

fn evaluate(
    engine: &dyn AsrEngine,
    samples: Vec<Sample>,
    base_dir: &Path,
    language_override: Option<&str>,
) -> EvalResult<Vec<SampleResult>> {
    let mut results = Vec::with_capacity(samples.len());
    for sample in samples {
        let wav_path = base_dir.join(&sample.wav);
        let bytes = fs::read(&wav_path).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", wav_path.display()))
        })?;
        let pcm = wav::wav_to_16k_f32(&bytes)
            .map_err(|error| invalid(format!("sample {}: {error}", sample.id)))?;
        let options = AsrOptions {
            language: language_override.unwrap_or(sample.language.code()).into(),
            ..AsrOptions::default()
        };
        let start = Instant::now();
        let result = engine
            .transcribe(&pcm, &options)
            .map_err(|error| io::Error::other(format!("sample {}: {error}", sample.id)))?;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1_000.0;
        let reference = normalize(&sample.reference);
        let transcript = normalize(&result.text);
        results.push(SampleResult {
            id: sample.id,
            wav: sample.wav,
            language: options.language,
            category: sample.category,
            reference: sample.reference,
            transcript: result.text,
            expected_exact: sample.expected_exact,
            exact_match: reference == transcript,
            edit_distance: edit_distance(&reference, &transcript),
            reference_chars: reference.len(),
            elapsed_ms,
        });
    }
    Ok(results)
}

fn run() -> EvalResult<()> {
    let mut args = env::args().skip(1).peekable();
    if args
        .peek()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        println!("{USAGE}");
        return Ok(());
    }
    let mut flags = BTreeMap::new();
    while let Some(flag) = args.next() {
        if !FLAGS.contains(&flag.as_str()) {
            return Err(invalid("unknown option (see --help)").into());
        }
        let value = args
            .next_if(|arg| !arg.starts_with("--") && !arg.trim().is_empty())
            .ok_or_else(|| invalid(format!("missing value for {flag}")))?;
        if flags.contains_key(&flag) {
            return Err(invalid(format!("duplicate option {flag}")).into());
        }
        flags.insert(flag, value);
    }

    let manifest = Path::new(require(&flags, "--manifest")?);
    let engine_name = require(&flags, "--engine")?;
    let samples = parse_manifest(&fs::read(manifest)?)?;
    let engine = open_engine(engine_name, &flags)?;
    let results = evaluate(
        engine.as_ref(),
        samples,
        manifest.parent().unwrap_or_else(|| Path::new(".")),
        flags.get("--language").map(|lang| lang.trim()),
    )?;

    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for sample in &results {
        groups.entry(sample.category).or_default().push(sample);
    }
    let summary = Summary {
        engine: engine_name,
        backend: engine.active_backend(),
        overall: summarize(&results.iter().collect::<Vec<_>>()),
        by_category: groups
            .into_iter()
            .map(|(category, samples)| (category, summarize(&samples)))
            .collect(),
    };
    println!("{}", serde_json::to_string_pretty(&summary)?);
    if let Some(out) = flags.get("--out") {
        fs::write(
            out,
            serde_json::to_vec_pretty(&Report {
                summary,
                samples: results,
            })?,
        )?;
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("asr_eval: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_cjk_and_ascii_punctuation_but_keeps_letters_and_kana_marks() {
        assert_eq!(
            normalize("「 コーヒー 」\u{3000}你好，世界！ (OpenAI)…"),
            "コーヒー你好世界OpenAI".chars().collect::<Vec<_>>()
        );
    }

    #[test]
    fn calculates_character_edit_distance_and_cer() {
        let reference = normalize("今日は晴れ。");
        assert_eq!(edit_distance(&reference, &normalize("今日は晴れ！")), 0);
        assert_eq!(edit_distance(&reference, &normalize("今日は雨")), 2);
        assert_eq!(ratio(2, reference.len()), Some(0.4));
        assert_eq!(edit_distance(&[], &normalize("音")), 1);
        assert_eq!(ratio(1, 0), None);
    }

    #[test]
    fn uses_nearest_rank_for_latency_percentiles() {
        let latencies = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];
        assert_eq!(percentile(&latencies, 50), Some(5.0));
        assert_eq!(percentile(&latencies, 90), Some(9.0));
        assert_eq!(percentile(&[5.25], 90), Some(5.25));
        assert_eq!(percentile(&[], 50), None);
    }

    #[test]
    fn parses_manifest_with_optional_exact_expectations_and_validates_enums() {
        let samples = parse_manifest(
            br#"[
                {"id":"command","wav":"clip.wav","reference":"go","language":"auto",
                 "category":"short_cmd","expected_exact":true},
                {"id":"quiet","wav":"samples/quiet.wav","reference":"","language":"zh",
                 "category":"negative"}
            ]"#,
        )
        .unwrap();
        assert_eq!(samples[0].id, "command");
        assert_eq!(samples[0].wav, Path::new("clip.wav"));
        assert_eq!(samples[0].language.code(), "auto");
        assert_eq!(samples[0].category, Category::ShortCmd);
        assert_eq!(samples[0].expected_exact, Some(true));
        assert_eq!(samples[1].category, Category::Negative);
        assert_eq!(samples[1].expected_exact, None);
        assert!(parse_manifest(b"[]").is_err());
        assert!(parse_manifest(
            br#"[{"id":"x","wav":"x.wav","reference":"","language":"en","category":"noise"}]"#
        )
        .is_err());
        assert!(parse_manifest(
            br#"[{"id":"x","wav":"x.wav","reference":"","language":"ja","category":"other"}]"#
        )
        .is_err());
    }
}

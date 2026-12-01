//! Native WASAPI / OS-level microphone recorder (`cpal`, Windows `eConsole` capture).
//!
//! Why native Rust capture instead of WebView2 `getUserMedia`:
//! - Chromium / WebView2 on Windows opens microphones through the `Communications` audio
//!   category / WebRTC APM path, which triggers Windows 80% Communications ducking and
//!   Realtek / Intel SST "voice call" speaker EQ degradation even on external speakers.
//! - Native `cpal` WASAPI opens the default `eConsole` capture endpoint directly — identical
//!   to OBS / native voice apps — leaving video/music playback at 100% original volume & quality.
//! - Keeps 16 kHz mono PCM entirely in-process (zero Base64 WAV IPC round-trips) and exposes
//!   real OS device names immediately without browser permission redaction.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use nihonco_core::dto::{MicConfig, MicKeepAliveMode};
use nihonco_core::{CoreError, CoreResult};

use crate::wav;

/// Target ASR sample rate (whisper.cpp expects 16 kHz mono f32).
pub const ASR_SAMPLE_RATE: u32 = 16_000;
/// Minimum utterance length required before submitting to ASR.
pub const MIN_RECORDING_MS: u32 = 300;
/// Safety cap on a single recording session (prevents unbounded RAM if left open).
const MAX_RECORDING_SECS: usize = 120;
/// Periodic check interval while a warm stream is idle so hot-plugged Bluetooth headsets
/// or default-device switches are detected promptly without busy-spinning.
const IDLE_DEVICE_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Snapshot of the native microphone state (safe to serialize across IPC).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMicStatus {
    pub device_name: Option<String>,
    pub is_bluetooth: bool,
    pub effective_mode: MicKeepAliveMode,
    pub stream_open: bool,
    pub recording: bool,
}

/// Captured utterance ready to feed directly into `AsrEngine::transcribe`.
#[derive(Debug, Clone)]
pub struct CapturedAudio {
    pub pcm_16k: Vec<f32>,
    pub duration_ms: u32,
}

/// Returns `true` when an OS audio input device name looks like a Bluetooth HFP/HSP headset mic.
pub fn is_bluetooth_mic_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const ASCII_NEEDLES: &[&str] = &[
        "hands-free",
        "hands_free",
        "hands free",
        "handsfree",
        "bluetooth",
        "bth-hf",
        "bth_hf",
        "bth hf",
        "bthhf",
        "ag audio",
        "ag-audio",
        "ag_audio",
        "airpods",
    ];
    if ASCII_NEEDLES.iter().any(|needle| lower.contains(needle)) {
        return true;
    }
    const CJK_NEEDLES: &[&str] = &["免提", "ハンズフリー", "ブルートゥース", "蓝牙", "藍牙"];
    CJK_NEEDLES.iter().any(|needle| trimmed.contains(needle))
}

/// Computes the effective keep-alive policy after applying Bluetooth auto-downgrade protection.
pub fn effective_keep_alive_mode(config: &MicConfig, device_name: Option<&str>) -> MicKeepAliveMode {
    let is_bt = device_name.is_some_and(is_bluetooth_mic_name);
    if is_bt && config.auto_downgrade_bluetooth {
        MicKeepAliveMode::OnDemand
    } else {
        config.mode
    }
}

enum WorkerCmd {
    Configure(MicConfig, Sender<NativeMicStatus>),
    Start(Sender<CoreResult<NativeMicStatus>>),
    Stop(Sender<CoreResult<(CapturedAudio, NativeMicStatus)>>),
    Cancel(Sender<NativeMicStatus>),
    Status(Sender<NativeMicStatus>),
    Shutdown,
}

/// Thread-safe handle to the native WASAPI / OS microphone capture worker.
///
/// Because `cpal::Stream` on Windows owns a COM apartment handle (`!Send`), all stream
/// creation and destruction happens strictly on a dedicated background worker thread.
pub struct NativeMicRecorder {
    tx: Mutex<Option<Sender<WorkerCmd>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl NativeMicRecorder {
    /// Spawns the native microphone worker and applies `initial_config`.
    pub fn new(initial_config: MicConfig) -> Self {
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let cfg = initial_config;
        let handle = thread::Builder::new()
            .name("nihonco-native-mic".into())
            .spawn(move || worker_loop(cfg, rx))
            .expect("spawn nihonco-native-mic worker thread");
        Self {
            tx: Mutex::new(Some(tx)),
            worker: Mutex::new(Some(handle)),
        }
    }

    /// Updates keep-alive settings immediately and returns the refreshed device/mode status.
    pub fn configure(&self, config: MicConfig) -> CoreResult<NativeMicStatus> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.send(WorkerCmd::Configure(config, reply_tx))?;
        reply_rx
            .recv()
            .map_err(|_| CoreError::Audio("native mic worker exited unexpectedly".into()))
    }

    /// Opens the capture gate (opening the OS stream first if not already warm).
    pub fn start_recording(&self) -> CoreResult<NativeMicStatus> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.send(WorkerCmd::Start(reply_tx))?;
        reply_rx
            .recv()
            .map_err(|_| CoreError::Audio("native mic worker exited unexpectedly".into()))?
    }

    /// Closes the capture gate, applies the keep-alive policy (`alwaysOn` / `timed` / `onDemand`),
    /// resamples captured speech to 16 kHz mono f32, and validates minimum duration.
    pub fn stop_recording(&self) -> CoreResult<(CapturedAudio, NativeMicStatus)> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.send(WorkerCmd::Stop(reply_tx))?;
        reply_rx
            .recv()
            .map_err(|_| CoreError::Audio("native mic worker exited unexpectedly".into()))?
    }

    /// Aborts an in-progress recording, discards buffered samples, and reconciles idle release.
    pub fn cancel_recording(&self) -> CoreResult<NativeMicStatus> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.send(WorkerCmd::Cancel(reply_tx))?;
        reply_rx
            .recv()
            .map_err(|_| CoreError::Audio("native mic worker exited unexpectedly".into()))
    }

    /// Queries the current default OS microphone name, Bluetooth flag, and effective mode.
    pub fn status(&self) -> CoreResult<NativeMicStatus> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.send(WorkerCmd::Status(reply_tx))?;
        reply_rx
            .recv()
            .map_err(|_| CoreError::Audio("native mic worker exited unexpectedly".into()))
    }

    fn send(&self, cmd: WorkerCmd) -> CoreResult<()> {
        let guard = self
            .tx
            .lock()
            .map_err(|e| CoreError::Audio(format!("mic mutex poisoned: {e}")))?;
        let tx = guard
            .as_ref()
            .ok_or_else(|| CoreError::Audio("native mic recorder already shut down".into()))?;
        tx.send(cmd)
            .map_err(|_| CoreError::Audio("native mic worker channel closed".into()))
    }
}

impl Drop for NativeMicRecorder {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(WorkerCmd::Shutdown);
            }
        }
        if let Ok(mut worker) = self.worker.lock() {
            if let Some(handle) = worker.take() {
                let _ = handle.join();
            }
        }
    }
}

struct ActiveStream {
    _stream: cpal::Stream,
    device_name: String,
    sample_rate: u32,
    channels: u16,
    gate: Arc<AtomicBool>,
    broken: Arc<AtomicBool>,
    buffer: Arc<Mutex<Vec<f32>>>,
}

struct WorkerState {
    config: MicConfig,
    device_name: Option<String>,
    stream: Option<ActiveStream>,
    recording: bool,
    idle_deadline: Option<Instant>,
}

impl WorkerState {
    fn new(config: MicConfig) -> Self {
        let mut state = Self {
            config,
            device_name: None,
            stream: None,
            recording: false,
            idle_deadline: None,
        };
        state.refresh_device_info();
        state.reconcile_idle();
        state
    }

    fn status(&self) -> NativeMicStatus {
        let name = self
            .stream
            .as_ref()
            .map(|s| s.device_name.clone())
            .or_else(|| self.device_name.clone());
        let is_bluetooth = name.as_deref().is_some_and(is_bluetooth_mic_name);
        let effective_mode = effective_keep_alive_mode(&self.config, name.as_deref());
        NativeMicStatus {
            device_name: name,
            is_bluetooth,
            effective_mode,
            stream_open: self.stream.is_some(),
            recording: self.recording,
        }
    }

    fn refresh_device_info(&mut self) {
        let host = cpal::default_host();
        let next_name = host
            .default_input_device()
            .and_then(|dev| dev.name().ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let broken = self
            .stream
            .as_ref()
            .is_some_and(|s| s.broken.load(Ordering::Acquire));
        let switched = self
            .stream
            .as_ref()
            .is_some_and(|s| next_name.as_deref() != Some(s.device_name.as_str()));

        self.device_name = next_name;

        if (broken || switched) && !self.recording {
            self.close_stream();
        }
    }

    fn close_stream(&mut self) {
        if let Some(stream) = self.stream.take() {
            stream.gate.store(false, Ordering::Release);
            drop(stream);
        }
        self.idle_deadline = None;
    }

    fn ensure_stream(&mut self) -> CoreResult<()> {
        if let Some(stream) = &self.stream {
            if !stream.broken.load(Ordering::Acquire) {
                return Ok(());
            }
            self.close_stream();
        }

        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| CoreError::Audio("未检测到可用的默认麦克风设备".into()))?;
        let device_name = device
            .name()
            .unwrap_or_else(|_| "默认麦克风".into())
            .trim()
            .to_string();
        let supported = device
            .default_input_config()
            .map_err(|e| CoreError::Audio(format!("无法读取麦克风默认采样格式: {e}")))?;

        let sample_rate = supported.sample_rate().0;
        let channels = supported.channels().max(1);
        let max_mono_samples = sample_rate as usize * MAX_RECORDING_SECS;

        let gate = Arc::new(AtomicBool::new(false));
        let broken = Arc::new(AtomicBool::new(false));
        let buffer = Arc::new(Mutex::new(Vec::<f32>::new()));

        let gate_cb = Arc::clone(&gate);
        let buf_cb = Arc::clone(&buffer);
        let broken_cb = Arc::clone(&broken);
        let ch = channels as usize;

        let err_fn = move |err: cpal::StreamError| {
            tracing::warn!("native mic stream error: {err}");
            broken_cb.store(true, Ordering::Release);
        };

        let stream_cfg: cpal::StreamConfig = supported.clone().into();
        let stream = match supported.sample_format() {
            SampleFormat::F32 => device.build_input_stream(
                &stream_cfg,
                move |data: &[f32], _| {
                    if !gate_cb.load(Ordering::Acquire) {
                        return;
                    }
                    push_downmixed_f32(&buf_cb, data, ch, max_mono_samples);
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_input_stream(
                &stream_cfg,
                move |data: &[i16], _| {
                    if !gate_cb.load(Ordering::Acquire) {
                        return;
                    }
                    push_downmixed_i16(&buf_cb, data, ch, max_mono_samples);
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_input_stream(
                &stream_cfg,
                move |data: &[u16], _| {
                    if !gate_cb.load(Ordering::Acquire) {
                        return;
                    }
                    push_downmixed_u16(&buf_cb, data, ch, max_mono_samples);
                },
                err_fn,
                None,
            ),
            other => {
                return Err(CoreError::Audio(format!(
                    "不支持的麦克风采样格式: {other:?}"
                )));
            }
        }
        .map_err(|e| CoreError::Audio(format!("打开系统麦克风失败: {e}")))?;

        stream
            .play()
            .map_err(|e| CoreError::Audio(format!("启动系统麦克风采集失败: {e}")))?;

        self.device_name = Some(device_name.clone());
        self.stream = Some(ActiveStream {
            _stream: stream,
            device_name,
            sample_rate,
            channels,
            gate,
            broken,
            buffer,
        });
        Ok(())
    }

    fn reconcile_idle(&mut self) {
        if self.recording {
            return;
        }
        let effective = effective_keep_alive_mode(&self.config, self.device_name.as_deref());
        match effective {
            MicKeepAliveMode::AlwaysOn => {
                self.idle_deadline = None;
                if self.stream.is_none() {
                    if let Err(err) = self.ensure_stream() {
                        tracing::warn!("could not pre-open always-on native mic: {err}");
                    }
                }
            }
            MicKeepAliveMode::Timed => {
                if self.stream.is_some() {
                    let deadline =
                        Instant::now() + Duration::from_secs(u64::from(self.config.release_after_secs.max(5)));
                    self.idle_deadline = Some(match self.idle_deadline {
                        Some(existing) => existing.min(deadline),
                        None => deadline,
                    });
                } else {
                    self.idle_deadline = None;
                }
            }
            MicKeepAliveMode::OnDemand => {
                self.close_stream();
            }
        }
    }

    fn start_recording(&mut self) -> CoreResult<NativeMicStatus> {
        if self.recording {
            return Err(CoreError::InvalidInput("录音已在进行中".into()));
        }
        self.idle_deadline = None;
        self.refresh_device_info();
        self.ensure_stream()?;

        let stream = self
            .stream
            .as_ref()
            .ok_or_else(|| CoreError::Audio("麦克风尚未就绪".into()))?;
        if let Ok(mut buf) = stream.buffer.lock() {
            buf.clear();
        }
        stream.gate.store(true, Ordering::Release);
        self.recording = true;
        Ok(self.status())
    }

    fn stop_recording(&mut self) -> CoreResult<(CapturedAudio, NativeMicStatus)> {
        if !self.recording {
            return Err(CoreError::InvalidInput("当前未在录音".into()));
        }
        self.recording = false;

        let (mono, sample_rate, broken) = if let Some(stream) = &self.stream {
            stream.gate.store(false, Ordering::Release);
            let samples = stream
                .buffer
                .lock()
                .map(|mut guard| std::mem::take(&mut *guard))
                .unwrap_or_default();
            let broken = stream.broken.load(Ordering::Acquire);
            let _ = stream.channels;
            (samples, stream.sample_rate, broken)
        } else {
            return Err(CoreError::Audio("麦克风流已断开".into()));
        };

        if broken {
            self.close_stream();
        } else {
            self.after_capture_release();
        }

        let status = self.status();
        let captured = finalize_captured_mono(&mono, sample_rate)?;
        Ok((captured, status))
    }

    fn cancel_recording(&mut self) -> NativeMicStatus {
        self.recording = false;
        if let Some(stream) = &self.stream {
            stream.gate.store(false, Ordering::Release);
            if let Ok(mut buf) = stream.buffer.lock() {
                buf.clear();
            }
            if stream.broken.load(Ordering::Acquire) {
                self.close_stream();
            } else {
                self.after_capture_release();
            }
        }
        self.status()
    }

    fn after_capture_release(&mut self) {
        let effective = effective_keep_alive_mode(&self.config, self.device_name.as_deref());
        match effective {
            MicKeepAliveMode::AlwaysOn => {
                self.idle_deadline = None;
            }
            MicKeepAliveMode::Timed => {
                // Every recording resets the countdown timer cleanly.
                let secs = u64::from(self.config.release_after_secs.max(5));
                self.idle_deadline = Some(Instant::now() + Duration::from_secs(secs));
            }
            MicKeepAliveMode::OnDemand => {
                self.close_stream();
            }
        }
    }

    fn next_wait_timeout(&self) -> Option<Duration> {
        if self.recording {
            return None;
        }
        match (self.idle_deadline, self.stream.is_some()) {
            (Some(deadline), true) => {
                let until_release = deadline.saturating_duration_since(Instant::now());
                Some(until_release.min(IDLE_DEVICE_POLL_INTERVAL))
            }
            (None, true) => Some(IDLE_DEVICE_POLL_INTERVAL),
            _ => None,
        }
    }

    fn on_idle_tick(&mut self) {
        if self.recording {
            return;
        }
        if let Some(deadline) = self.idle_deadline {
            if Instant::now() >= deadline {
                self.close_stream();
                return;
            }
        }
        let previous = self.device_name.clone();
        self.refresh_device_info();
        if self.device_name != previous || self.stream.is_none() {
            self.reconcile_idle();
        }
    }
}

fn worker_loop(initial_config: MicConfig, rx: mpsc::Receiver<WorkerCmd>) {
    let mut state = WorkerState::new(initial_config);
    loop {
        let cmd = match state.next_wait_timeout() {
            Some(timeout) => match rx.recv_timeout(timeout) {
                Ok(cmd) => cmd,
                Err(RecvTimeoutError::Timeout) => {
                    state.on_idle_tick();
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => break,
            },
        };

        match cmd {
            WorkerCmd::Configure(config, reply) => {
                let mode_changed = state.config.mode != config.mode
                    || state.config.release_after_secs != config.release_after_secs;
                state.config = config;
                if mode_changed && !state.recording {
                    state.idle_deadline = None;
                }
                state.refresh_device_info();
                state.reconcile_idle();
                let _ = reply.send(state.status());
            }
            WorkerCmd::Start(reply) => {
                let _ = reply.send(state.start_recording());
            }
            WorkerCmd::Stop(reply) => {
                let _ = reply.send(state.stop_recording());
            }
            WorkerCmd::Cancel(reply) => {
                let _ = reply.send(state.cancel_recording());
            }
            WorkerCmd::Status(reply) => {
                if !state.recording {
                    state.refresh_device_info();
                    state.reconcile_idle();
                }
                let _ = reply.send(state.status());
            }
            WorkerCmd::Shutdown => {
                state.close_stream();
                break;
            }
        }
    }
}

fn push_downmixed_f32(buf: &Arc<Mutex<Vec<f32>>>, data: &[f32], channels: usize, max_samples: usize) {
    let Ok(mut guard) = buf.lock() else {
        return;
    };
    if guard.len() >= max_samples {
        return;
    }
    let ch = channels.max(1);
    let remaining = max_samples - guard.len();
    for frame in data.chunks_exact(ch).take(remaining) {
        let sum: f32 = frame.iter().copied().sum();
        guard.push((sum / ch as f32).clamp(-1.0, 1.0));
    }
}

fn push_downmixed_i16(buf: &Arc<Mutex<Vec<f32>>>, data: &[i16], channels: usize, max_samples: usize) {
    let Ok(mut guard) = buf.lock() else {
        return;
    };
    if guard.len() >= max_samples {
        return;
    }
    let ch = channels.max(1);
    let remaining = max_samples - guard.len();
    for frame in data.chunks_exact(ch).take(remaining) {
        let sum: f32 = frame.iter().map(|&s| s as f32 / 32768.0).sum();
        guard.push((sum / ch as f32).clamp(-1.0, 1.0));
    }
}

fn push_downmixed_u16(buf: &Arc<Mutex<Vec<f32>>>, data: &[u16], channels: usize, max_samples: usize) {
    let Ok(mut guard) = buf.lock() else {
        return;
    };
    if guard.len() >= max_samples {
        return;
    }
    let ch = channels.max(1);
    let remaining = max_samples - guard.len();
    for frame in data.chunks_exact(ch).take(remaining) {
        let sum: f32 = frame
            .iter()
            .map(|&s| (s as f32 / 32768.0) - 1.0)
            .sum();
        guard.push((sum / ch as f32).clamp(-1.0, 1.0));
    }
}

fn finalize_captured_mono(mono: &[f32], sample_rate: u32) -> CoreResult<CapturedAudio> {
    if sample_rate == 0 || mono.is_empty() {
        return Err(CoreError::InvalidInput("未采集到麦克风音频，请再试一次".into()));
    }
    let raw_duration_ms = (mono.len() as u64 * 1000) / u64::from(sample_rate);
    if raw_duration_ms < u64::from(MIN_RECORDING_MS) {
        return Err(CoreError::InvalidInput(format!(
            "录音至少需要 {:.1} 秒，请再试一次",
            MIN_RECORDING_MS as f64 / 1000.0
        )));
    }
    let pcm_16k = wav::resample_mono(mono, sample_rate, ASR_SAMPLE_RATE);
    let duration_ms = ((pcm_16k.len() as u64 * 1000) / u64::from(ASR_SAMPLE_RATE)).max(1) as u32;
    Ok(CapturedAudio {
        pcm_16k,
        duration_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bluetooth_mic_detection_and_auto_downgrade() {
        assert!(is_bluetooth_mic_name("AirPods Pro Hands-Free AG Audio"));
        assert!(is_bluetooth_mic_name("耳机 (WH-1000XM5 免提)"));
        assert!(is_bluetooth_mic_name("Bluetooth Headset BTH_HF"));
        assert!(!is_bluetooth_mic_name(
            "麦克风阵列 (适用于数字麦克风的英特尔® 智音技术)"
        ));
        assert!(!is_bluetooth_mic_name("HyperX SoloCast"));

        let cfg = MicConfig {
            mode: MicKeepAliveMode::AlwaysOn,
            release_after_secs: 60,
            auto_downgrade_bluetooth: true,
        };
        assert_eq!(
            effective_keep_alive_mode(&cfg, Some("AirPods Hands-Free")),
            MicKeepAliveMode::OnDemand
        );
        assert_eq!(
            effective_keep_alive_mode(&cfg, Some("麦克风阵列 (Intel SST)")),
            MicKeepAliveMode::AlwaysOn
        );

        let no_downgrade = MicConfig {
            auto_downgrade_bluetooth: false,
            ..cfg
        };
        assert_eq!(
            effective_keep_alive_mode(&no_downgrade, Some("AirPods Hands-Free")),
            MicKeepAliveMode::AlwaysOn
        );
    }

    #[test]
    fn finalize_enforces_min_duration_and_resamples_to_16k() {
        let too_short = vec![0.1_f32; 4800]; // 100ms @ 48kHz
        assert!(finalize_captured_mono(&too_short, 48_000).is_err());

        let half_sec = vec![0.25_f32; 24_000]; // 500ms @ 48kHz
        let out = finalize_captured_mono(&half_sec, 48_000).expect("500ms should succeed");
        assert!((out.pcm_16k.len() as i64 - 8_000).abs() <= 2);
        assert!((out.duration_ms as i32 - 500).abs() <= 5);
    }

    #[test]
    fn native_mic_real_hardware_capture_smoke() {
        let host = cpal::default_host();
        if host.default_input_device().is_none() {
            // CI / headless machines without a mic skip gracefully.
            return;
        }
        let recorder = NativeMicRecorder::new(MicConfig {
            mode: MicKeepAliveMode::OnDemand,
            release_after_secs: 5,
            auto_downgrade_bluetooth: true,
        });
        let st0 = recorder.status().expect("status");
        assert!(st0.device_name.is_some());
        assert!(!st0.stream_open);

        let st_start = recorder.start_recording().expect("start");
        assert!(st_start.recording);
        assert!(st_start.stream_open);

        thread::sleep(Duration::from_millis(450));
        let (captured, st_end) = recorder.stop_recording().expect("stop");
        assert!(captured.duration_ms >= 350);
        assert!(!captured.pcm_16k.is_empty());
        assert!(!st_end.recording);
        // OnDemand closes stream immediately after stop.
        assert!(!st_end.stream_open);
    }
}

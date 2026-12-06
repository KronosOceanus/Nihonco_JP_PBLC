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

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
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
    pub continuous_active: bool,
    pub hard_muted: bool,
    pub standby_active: bool,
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
pub fn effective_keep_alive_mode(
    config: &MicConfig,
    device_name: Option<&str>,
) -> MicKeepAliveMode {
    let is_bt = device_name.is_some_and(is_bluetooth_mic_name);
    if is_bt && config.auto_downgrade_bluetooth {
        MicKeepAliveMode::OnDemand
    } else {
        config.mode
    }
}

/// Single producer (audio callback), single consumer (mic worker).
struct SampleQueue {
    slots: Box<[AtomicU32]>,
    write: AtomicUsize,
    read: AtomicUsize,
    dropped_samples: AtomicU64,
}

impl SampleQueue {
    fn new(capacity: usize) -> Self {
        assert!(capacity.is_power_of_two());
        Self {
            slots: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
            write: 0.into(),
            read: 0.into(),
            dropped_samples: 0.into(),
        }
    }

    fn push(&self, value: f32) {
        let write = self.write.load(Ordering::Relaxed);
        if write.wrapping_sub(self.read.load(Ordering::Acquire)) == self.slots.len() {
            self.dropped_samples.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.slots[write & (self.slots.len() - 1)].store(value.to_bits(), Ordering::Relaxed);
        self.write.store(write.wrapping_add(1), Ordering::Release);
    }

    fn drain(&self, out: &mut Vec<f32>) {
        let read = self.read.load(Ordering::Relaxed);
        let end = self.write.load(Ordering::Acquire);
        out.clear();
        for offset in 0..end.wrapping_sub(read) {
            let bits = self.slots[read.wrapping_add(offset) & (self.slots.len() - 1)]
                .load(Ordering::Relaxed);
            out.push(f32::from_bits(bits));
        }
        self.read.store(end, Ordering::Release);
    }
}

pub const HISTORY_LEN: usize = 64_000;

pub struct SampleHistory {
    samples: Vec<f32>,
    latest: u64,
    valid: usize,
}

impl Default for SampleHistory {
    fn default() -> Self {
        Self {
            samples: vec![0.0; HISTORY_LEN],
            latest: 0,
            valid: 0,
        }
    }
}

impl SampleHistory {
    fn append(&mut self, input: &[f32]) {
        for &s in input {
            self.samples[(self.latest % HISTORY_LEN as u64) as usize] = s;
            self.latest += 1;
        }
        self.valid = (self.valid + input.len()).min(HISTORY_LEN);
    }

    pub fn read_range(&self, start_sample: u64, end_sample: u64) -> Vec<f32> {
        (start_sample.max(self.latest - self.valid as u64)..end_sample.min(self.latest))
            .map(|n| self.samples[(n % HISTORY_LEN as u64) as usize])
            .collect()
    }
}

pub struct ContinuousChunk {
    pub frame_start_sample: u64,
    pub samples: Vec<f32>,
}

pub struct ContinuousInput {
    pub rx: mpsc::Receiver<ContinuousChunk>,
    pub latest_captured_sample: Arc<AtomicU64>,
}

enum WorkerCmd {
    Standby(
        Option<mpsc::SyncSender<ContinuousChunk>>,
        Sender<CoreResult<NativeMicStatus>>,
    ),
    History(u64, u64, Sender<Vec<f32>>),
    Promote(
        u64,
        mpsc::SyncSender<ContinuousChunk>,
        Sender<CoreResult<NativeMicStatus>>,
    ),
    Continuous(
        mpsc::SyncSender<ContinuousChunk>,
        Sender<CoreResult<NativeMicStatus>>,
    ),
    FlushContinuous(Sender<u64>),
    StopContinuous(Sender<NativeMicStatus>),
    Mute(bool, Sender<NativeMicStatus>),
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
    latest: Arc<AtomicU64>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl NativeMicRecorder {
    /// Spawns the native microphone worker and applies `initial_config`.
    pub fn new(initial_config: MicConfig) -> Self {
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let cfg = initial_config;
        let latest = Arc::new(AtomicU64::new(0));
        let clock = latest.clone();
        let handle = thread::Builder::new()
            .name("nihonco-native-mic".into())
            .spawn(move || worker_loop(cfg, rx, clock))
            .expect("spawn nihonco-native-mic worker thread");
        Self {
            tx: Mutex::new(Some(tx)),
            latest,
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

    pub fn set_standby_enabled(
        &self,
        enabled: bool,
    ) -> CoreResult<(NativeMicStatus, Option<ContinuousInput>)> {
        let (frames, rx) = mpsc::sync_channel(160);
        let (tx, reply) = mpsc::channel();
        self.send(WorkerCmd::Standby(enabled.then_some(frames), tx))?;
        let status = reply
            .recv()
            .map_err(|e| CoreError::Audio(e.to_string()))??;
        Ok((
            status,
            enabled.then(|| ContinuousInput {
                rx,
                latest_captured_sample: self.latest.clone(),
            }),
        ))
    }
    pub fn read_history_range(&self, start: u64, end: u64) -> CoreResult<Vec<f32>> {
        let (tx, rx) = mpsc::channel();
        self.send(WorkerCmd::History(start, end, tx))?;
        rx.recv().map_err(|e| CoreError::Audio(e.to_string()))
    }
    pub fn promote_standby(
        &self,
        replay_start: u64,
    ) -> CoreResult<(NativeMicStatus, ContinuousInput)> {
        let (frames, rx) = mpsc::sync_channel(160);
        let (tx, reply) = mpsc::channel();
        self.send(WorkerCmd::Promote(replay_start, frames, tx))?;
        let status = reply
            .recv()
            .map_err(|e| CoreError::Audio(e.to_string()))??;
        Ok((
            status,
            ContinuousInput {
                rx,
                latest_captured_sample: self.latest.clone(),
            },
        ))
    }
    pub fn start_continuous(&self) -> CoreResult<(NativeMicStatus, ContinuousInput)> {
        let (frames, rx) = mpsc::sync_channel(160);
        let (tx, reply) = mpsc::channel();
        self.send(WorkerCmd::Continuous(frames, tx))?;
        let status = reply
            .recv()
            .map_err(|e| CoreError::Audio(e.to_string()))??;
        Ok((
            status,
            ContinuousInput {
                rx,
                latest_captured_sample: self.latest.clone(),
            },
        ))
    }

    /// Drain the device queue and reset resampling across a recognition-route boundary.
    pub fn flush_continuous(&self) -> CoreResult<u64> {
        let (tx, rx) = mpsc::channel();
        self.send(WorkerCmd::FlushContinuous(tx))?;
        rx.recv().map_err(|e| CoreError::Audio(e.to_string()))
    }

    pub fn stop_continuous(&self) -> CoreResult<NativeMicStatus> {
        let (tx, reply) = mpsc::channel();
        self.send(WorkerCmd::StopContinuous(tx))?;
        reply.recv().map_err(|e| CoreError::Audio(e.to_string()))
    }

    pub fn set_hard_muted(&self, muted: bool) -> CoreResult<NativeMicStatus> {
        let (tx, reply) = mpsc::channel();
        self.send(WorkerCmd::Mute(muted, tx))?;
        reply.recv().map_err(|e| CoreError::Audio(e.to_string()))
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
    converter: wav::StreamingResampler,
    gate: Arc<AtomicBool>,
    broken: Arc<AtomicBool>,
    buffer: Arc<SampleQueue>,
}

struct WorkerState {
    standby: Option<mpsc::SyncSender<ContinuousChunk>>,
    hard_muted: bool,
    continuous: Option<mpsc::SyncSender<ContinuousChunk>>,
    recorded: Vec<f32>,
    input_count: usize,
    scratch: Vec<f32>,
    history: SampleHistory,
    latest: Arc<AtomicU64>,
    config: MicConfig,
    device_name: Option<String>,
    stream: Option<ActiveStream>,
    recording: bool,
    idle_deadline: Option<Instant>,
}

impl WorkerState {
    fn new(config: MicConfig, latest: Arc<AtomicU64>) -> Self {
        let mut state = Self {
            standby: None,
            hard_muted: false,
            continuous: None,
            recorded: Vec::new(),
            input_count: 0,
            scratch: Vec::new(),
            history: SampleHistory::default(),
            latest,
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
            continuous_active: self.continuous.is_some(),
            hard_muted: self.hard_muted,
            standby_active: self.standby.is_some(),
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

        if (broken || switched) && !self.recording && self.continuous.is_none() {
            self.close_stream();
        }
    }

    fn detach_standby(&mut self) {
        if self.standby.take().is_some() {
            if let Some(s) = &mut self.stream {
                s.gate.store(false, Ordering::Release);
                s.buffer.drain(&mut self.scratch);
                s.converter.reset();
            }
            self.history.valid = 0;
        }
    }
    fn attach_standby(
        &mut self,
        sender: mpsc::SyncSender<ContinuousChunk>,
    ) -> CoreResult<NativeMicStatus> {
        self.refresh_device_info();
        if self.hard_muted
            || self.recording
            || self.continuous.is_some()
            || effective_keep_alive_mode(&self.config, self.device_name.as_deref())
                != MicKeepAliveMode::AlwaysOn
        {
            return Err(CoreError::Audio("当前麦克风策略暂停语音唤醒".into()));
        }
        // The keep-alive policy alone owns opening the OS stream.
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| CoreError::Audio("常开麦克风不可用".into()))?;
        stream.buffer.drain(&mut self.scratch);
        stream.converter.reset();
        self.history.valid = 0;
        self.standby = Some(sender);
        stream.gate.store(true, Ordering::Release);
        Ok(self.status())
    }
    fn close_stream(&mut self) {
        self.detach_standby();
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

        let gate = Arc::new(AtomicBool::new(false));
        let broken = Arc::new(AtomicBool::new(false));
        let buffer = Arc::new(SampleQueue::new(65_536));

        let gate_cb = Arc::clone(&gate);
        let buf_cb = Arc::clone(&buffer);
        let broken_cb = Arc::clone(&broken);
        let ch = channels as usize;

        let err_fn = move |_: cpal::StreamError| {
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
                    push_downmixed(&buf_cb, data, ch, |s| s);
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
                    push_downmixed(&buf_cb, data, ch, |s| s as f32 / 32768.0);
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
                    push_downmixed(&buf_cb, data, ch, |s| s as f32 / 32768.0 - 1.0);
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
            converter: wav::StreamingResampler::new(sample_rate, ASR_SAMPLE_RATE),
            gate,
            broken,
            buffer,
        });
        Ok(())
    }

    fn reconcile_idle(&mut self) {
        if self.hard_muted || self.continuous.is_some() || self.recording {
            return;
        }
        let effective = effective_keep_alive_mode(&self.config, self.device_name.as_deref());
        if effective != MicKeepAliveMode::AlwaysOn {
            self.detach_standby();
        }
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
                    let deadline = Instant::now()
                        + Duration::from_secs(u64::from(self.config.release_after_secs.max(5)));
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

    fn begin(&mut self) -> CoreResult<()> {
        if self.hard_muted {
            return Err(CoreError::InvalidInput(
                "当前处于彻底闭麦状态，请先解除闭麦".into(),
            ));
        }
        if self.recording || self.continuous.is_some() {
            return Err(CoreError::InvalidInput("录音已在进行中".into()));
        }
        self.detach_standby();
        self.refresh_device_info();
        self.ensure_stream()?;
        let stream = self.stream.as_mut().unwrap();
        stream.buffer.drain(&mut self.scratch);
        stream.converter.reset();
        self.recorded.clear();
        self.input_count = 0;
        self.history.valid = 0;
        self.idle_deadline = None;
        stream.gate.store(true, Ordering::Release);
        Ok(())
    }

    fn start_recording(&mut self) -> CoreResult<NativeMicStatus> {
        self.begin()?;
        self.recording = true;
        Ok(self.status())
    }

    fn drain(&mut self) {
        let Some(stream) = &mut self.stream else {
            return;
        };
        stream.buffer.drain(&mut self.scratch);
        let dropped = stream.buffer.dropped_samples.swap(0, Ordering::AcqRel);
        if dropped > 0 && !self.recording {
            // The callback dropped input before this drain. Start a fresh resampling
            // segment and expose a clock discontinuity to both streaming consumers.
            self.history.valid = 0;
            self.history.latest += (dropped + self.scratch.len() as u64)
                * u64::from(ASR_SAMPLE_RATE)
                / u64::from(stream.sample_rate)
                + 1;
            self.latest.store(self.history.latest, Ordering::Release);
            stream.converter.reset();
            return;
        }
        if self.recording {
            let capacity = stream.sample_rate as usize * MAX_RECORDING_SECS;
            self.scratch.truncate(capacity - self.input_count);
            self.input_count += self.scratch.len();
        }
        let mut samples = Vec::new();
        stream.converter.process(&self.scratch, &mut samples);
        if self.recording {
            self.recorded.extend_from_slice(&samples);
        }
        if samples.is_empty() {
            return;
        }
        let frame_start_sample = self.history.latest;
        self.history.append(&samples);
        self.latest.store(self.history.latest, Ordering::Release);
        if let Some(tx) = self.continuous.as_ref().or(self.standby.as_ref()) {
            // Absolute indices let the consumer discard incomplete utterances after a gap.
            let _ = tx.try_send(ContinuousChunk {
                frame_start_sample,
                samples,
            });
        }
    }

    fn stop_recording(&mut self) -> CoreResult<(CapturedAudio, NativeMicStatus)> {
        if !self.recording {
            return Err(CoreError::InvalidInput("当前未在录音".into()));
        }
        let stream = self
            .stream
            .as_ref()
            .ok_or_else(|| CoreError::Audio("麦克风流已断开".into()))?;
        let rate = stream.sample_rate;
        stream.gate.store(false, Ordering::Release);
        self.drain();
        let before_tail = self.recorded.len();
        self.stream
            .as_mut()
            .unwrap()
            .converter
            .finish(&mut self.recorded);
        self.history.append(&self.recorded[before_tail..]);
        self.latest.store(self.history.latest, Ordering::Release);
        let input_count = self.input_count;
        let pcm = std::mem::take(&mut self.recorded);
        let status = self.cancel_recording();
        Ok((finalize_capture(pcm, input_count, rate)?, status))
    }

    fn release(&mut self) {
        if let Some(stream) = &self.stream {
            stream.gate.store(false, Ordering::Release);
            if stream.broken.load(Ordering::Acquire) {
                self.close_stream();
                return;
            }
        }
        self.after_capture_release();
    }

    fn cancel_recording(&mut self) -> NativeMicStatus {
        if !self.recording {
            return self.status();
        }
        self.recording = false;
        self.recorded.clear();
        self.input_count = 0;
        self.history.valid = 0;
        if self.continuous.is_none() {
            self.release();
        }
        self.status()
    }

    fn mute(&mut self, muted: bool) {
        self.hard_muted = muted;
        if muted {
            self.close_stream();
            self.continuous = None;
            self.recording = false;
            self.recorded.clear();
            self.input_count = 0;
            self.scratch.clear();
            self.history.valid = 0;
        } else {
            self.reconcile_idle();
        }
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
        if self.standby.is_some() || self.recording || self.continuous.is_some() {
            return Some(Duration::from_millis(12));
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
        if self.recording || self.continuous.is_some() {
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

fn worker_loop(initial_config: MicConfig, rx: mpsc::Receiver<WorkerCmd>, latest: Arc<AtomicU64>) {
    let mut state = WorkerState::new(initial_config, latest);
    let mut next_device_poll = Instant::now();
    loop {
        if state.standby.is_some() || state.recording || state.continuous.is_some() {
            state.drain();
            if state.continuous.is_some()
                && state
                    .stream
                    .as_ref()
                    .is_some_and(|s| s.broken.load(Ordering::Acquire))
            {
                state.continuous = None;
                state.close_stream();
            }
        }
        let cmd = match state.next_wait_timeout() {
            Some(timeout) => match rx.recv_timeout(timeout) {
                Ok(cmd) => cmd,
                Err(RecvTimeoutError::Timeout) => {
                    if state.standby.is_none() || Instant::now() >= next_device_poll {
                        state.on_idle_tick();
                        next_device_poll = Instant::now() + IDLE_DEVICE_POLL_INTERVAL;
                    }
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
            WorkerCmd::Standby(sender, reply) => {
                state.detach_standby();
                let result = match sender {
                    Some(tx) => state.attach_standby(tx),
                    None => Ok(state.status()),
                };
                let _ = reply.send(result);
            }
            WorkerCmd::History(start, end, reply) => {
                let _ = reply.send(if state.standby.is_some() {
                    state.history.read_range(start, end)
                } else {
                    Vec::new()
                });
            }
            WorkerCmd::Promote(start, tx, reply) => {
                state.refresh_device_info();
                let oldest = state
                    .history
                    .latest
                    .saturating_sub(state.history.valid as u64);
                let result = if state.standby.take().is_some() {
                    let end = state.history.latest;
                    let clamped_start = start.max(oldest);
                    let samples = state.history.read_range(clamped_start, end);
                    let _ = tx.try_send(ContinuousChunk {
                        frame_start_sample: end - samples.len() as u64,
                        samples,
                    });
                    state.history.valid = 0;
                    state.continuous = Some(tx);
                    Ok(state.status())
                } else {
                    Err(CoreError::Audio("唤醒待机已暂停".into()))
                };
                let _ = reply.send(result);
            }
            WorkerCmd::Continuous(tx, reply) => {
                let status = state.begin().map(|()| {
                    state.continuous = Some(tx);
                    state.status()
                });
                let _ = reply.send(status);
            }
            WorkerCmd::FlushContinuous(reply) => {
                state.drain();
                if let Some(stream) = &mut state.stream {
                    stream.converter.reset();
                }
                let _ = reply.send(state.history.latest);
            }
            WorkerCmd::StopContinuous(reply) => {
                if state.continuous.take().is_some() {
                    state.release();
                }
                let _ = reply.send(state.status());
            }
            WorkerCmd::Mute(muted, reply) => {
                state.mute(muted);
                let _ = reply.send(state.status());
            }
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
                if !state.recording && state.continuous.is_none() {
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

fn push_downmixed<T: Copy>(
    queue: &SampleQueue,
    data: &[T],
    channels: usize,
    convert: impl Fn(T) -> f32,
) {
    for frame in data.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().map(&convert).sum();
        queue.push((sum / channels as f32).clamp(-1.0, 1.0));
    }
}

#[cfg(test)]
fn finalize_captured_mono(mono: &[f32], sample_rate: u32) -> CoreResult<CapturedAudio> {
    finalize_capture(
        wav::resample_mono(mono, sample_rate, ASR_SAMPLE_RATE),
        mono.len(),
        sample_rate,
    )
}

fn finalize_capture(
    pcm_16k: Vec<f32>,
    input_count: usize,
    sample_rate: u32,
) -> CoreResult<CapturedAudio> {
    if sample_rate == 0 || input_count == 0 {
        return Err(CoreError::InvalidInput(
            "未采集到麦克风音频，请再试一次".into(),
        ));
    }
    let raw_duration_ms = (input_count as u64 * 1000) / u64::from(sample_rate);
    if raw_duration_ms < u64::from(MIN_RECORDING_MS) {
        return Err(CoreError::InvalidInput(format!(
            "录音至少需要 {:.1} 秒，请再试一次",
            MIN_RECORDING_MS as f64 / 1000.0
        )));
    }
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
    fn spsc_wrap_and_overflow_preserve_fifo() {
        let q = SampleQueue::new(4);
        let mut out = Vec::new();
        for n in 0..6 {
            q.push(n as f32);
        }
        q.drain(&mut out);
        assert_eq!(out, [0., 1., 2., 3.]);
        assert_eq!(q.dropped_samples.load(Ordering::Relaxed), 2);
        q.push(9.0);
        q.drain(&mut out);
        assert_eq!(out, [9.0]);
    }
    #[test]
    fn spsc_producer_and_consumer_wrap_without_reordering() {
        let queue = Arc::new(SampleQueue::new(32));
        let writer = queue.clone();
        let producer = thread::spawn(move || {
            for value in 0..10_000 {
                // Wait for room in this test so every sample must be observed.
                while writer
                    .write
                    .load(Ordering::Relaxed)
                    .wrapping_sub(writer.read.load(Ordering::Acquire))
                    == 32
                {
                    thread::yield_now();
                }
                writer.push(value as f32);
            }
        });
        let mut expected = 0;
        let mut batch = Vec::new();
        while expected < 10_000 {
            queue.drain(&mut batch);
            for &sample in &batch {
                assert_eq!(sample, expected as f32);
                expected += 1;
            }
            thread::yield_now();
        }
        producer.join().unwrap();
        assert_eq!(queue.dropped_samples.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn four_second_history_clips_absolute_range() {
        let mut h = SampleHistory::default();
        h.append(&(0..65000).map(|i| i as f32).collect::<Vec<_>>());
        assert_eq!(h.read_range(0, 65001).len(), 64000);
        assert_eq!(h.read_range(999, 1002), [1000., 1001.]);
        assert_eq!(h.read_range(31999, 32002), [31999., 32000., 32001.]);
    }
    #[test]
    fn standby_never_opens_timed_on_demand_or_muted_streams() {
        for mode in [MicKeepAliveMode::OnDemand, MicKeepAliveMode::Timed] {
            let mic = NativeMicRecorder::new(MicConfig {
                mode,
                ..Default::default()
            });
            assert!(mic.set_standby_enabled(true).is_err());
            let status = mic.status().unwrap();
            assert!(!status.stream_open && !status.standby_active);
            assert!(mic.read_history_range(0, u64::MAX).unwrap().is_empty());
            mic.set_hard_muted(true).unwrap();
            mic.configure(MicConfig {
                mode: MicKeepAliveMode::AlwaysOn,
                ..Default::default()
            })
            .unwrap();
            assert!(mic.set_standby_enabled(true).is_err());
            assert!(!mic.status().unwrap().stream_open);
        }
    }

    #[test]
    fn hard_mute_blocks_both_capture_paths_without_config_changes() {
        let recorder = NativeMicRecorder::new(MicConfig {
            mode: MicKeepAliveMode::OnDemand,
            ..Default::default()
        });
        assert!(recorder.set_hard_muted(true).unwrap().hard_muted);
        assert!(recorder.start_recording().is_err());
        assert!(recorder.start_continuous().is_err());
        assert!(!recorder.status().unwrap().stream_open);
        assert!(!recorder.set_hard_muted(false).unwrap().hard_muted);
    }
    #[test]
    fn hard_mute_releases_an_active_stream_and_freezes_the_watermark() {
        if cpal::default_host().default_input_device().is_none() {
            return;
        }
        let recorder = NativeMicRecorder::new(MicConfig {
            mode: MicKeepAliveMode::OnDemand,
            ..Default::default()
        });
        recorder.start_recording().unwrap();
        let status = recorder.set_hard_muted(true).unwrap();
        assert!(!status.stream_open && !status.recording);
        assert!(recorder.stop_recording().is_err());
        recorder.set_hard_muted(false).unwrap();
        let (_, input) = recorder.start_continuous().unwrap();
        input.rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let status = recorder.set_hard_muted(true).unwrap();
        assert!(!status.stream_open && !status.continuous_active);
        let end = input.latest_captured_sample.load(Ordering::Acquire);
        while input.rx.recv_timeout(Duration::from_millis(100)).is_ok() {}
        assert_eq!(input.latest_captured_sample.load(Ordering::Acquire), end);
        assert!(!recorder.set_hard_muted(false).unwrap().stream_open);
    }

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

//! Records the Windows default render endpoint as a voice-cloning reference.

use std::path::Path;

use nihonco_core::dto::VoiceCloneSampleDto;
use nihonco_core::{CoreError, CoreResult};

#[cfg(any(windows, test))]
const MAX_OUTPUT_RATE: u32 = 48_000;
#[cfg(any(windows, test))]
const MAX_SECONDS: u32 = 25;

#[cfg(any(windows, test))]
fn mix_frame(samples: impl Iterator<Item = f32>, channels: usize) -> f32 {
    let sum: f32 = samples.filter(|sample| sample.is_finite()).sum();
    (sum / channels as f32).clamp(-1.0, 1.0)
}

#[cfg(any(windows, test))]
fn recording_wav(samples: &[f32], sample_rate: u32) -> CoreResult<(Vec<u8>, f32)> {
    let samples = &samples[..samples.len().min((sample_rate * MAX_SECONDS) as usize)];
    if samples.len() < (sample_rate * 3) as usize {
        return Err(CoreError::Audio(
            "录制时间不足 3 秒，请重新录制 5–20 秒。".into(),
        ));
    }
    if !samples.iter().any(|sample| sample.abs() >= 1e-4) {
        return Err(CoreError::Audio(
            "未检测到电脑发声，请播放音频后重新录制。".into(),
        ));
    }
    let output_rate = sample_rate.min(MAX_OUTPUT_RATE);
    let resampled;
    let mono = if output_rate == sample_rate {
        samples
    } else {
        resampled = crate::wav::resample_mono(samples, sample_rate, output_rate);
        &resampled
    };
    let seconds = mono.len() as f32 / output_rate as f32;
    Ok((crate::wav::encode_wav_pcm16(mono, output_rate), seconds))
}

#[cfg(windows)]
pub use windows::SystemAudioCapture;

#[cfg(not(windows))]
#[derive(Default)]
pub struct SystemAudioCapture {
    _private: (),
}

#[cfg(not(windows))]
impl SystemAudioCapture {
    pub fn start(&self) -> CoreResult<u32> {
        unsupported()
    }

    pub fn stop(&self, _session_id: u32, _temp_dir: &Path) -> CoreResult<VoiceCloneSampleDto> {
        unsupported()
    }

    pub fn cancel(&self, _session_id: u32) -> CoreResult<()> {
        unsupported()
    }
}

#[cfg(not(windows))]
fn unsupported<T>() -> CoreResult<T> {
    Err(CoreError::Audio(
        "当前系统暂不支持监听电脑声音，请手动选择本地音频文件".into(),
    ))
}

#[cfg(windows)]
mod windows {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamInstant};
    use std::io::Write;
    use std::sync::mpsc::{self, RecvTimeoutError, Sender};
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};
    use tempfile::NamedTempFile;

    #[derive(Default)]
    pub struct SystemAudioCapture {
        state: Mutex<CaptureState>,
    }

    #[derive(Default)]
    struct CaptureState {
        last_id: u32,
        active: Option<Recording>,
        sample_file: Option<NamedTempFile>,
    }

    enum Signal {
        Stop,
        Cancel,
        DeviceError(String),
    }

    struct Recording {
        id: u32,
        signal: Sender<Signal>,
        worker: JoinHandle<CoreResult<Option<Captured>>>,
    }

    struct Captured {
        samples: Vec<f32>,
        rate: u32,
    }

    struct OpenCapture {
        stream: cpal::Stream,
        buffer: Arc<Mutex<Buffer>>,
        rate: u32,
        start: Instant,
    }

    impl SystemAudioCapture {
        pub fn start(&self) -> CoreResult<u32> {
            let mut state = lock(&self.state)?;
            if state
                .active
                .as_ref()
                .is_some_and(|recording| !recording.worker.is_finished())
            {
                return Err(CoreError::Audio(
                    "已有电脑声音录制，请先停止或取消。".into(),
                ));
            }
            state.active = None;
            let id = state.last_id.wrapping_add(1);
            let (signal, receiver) = mpsc::channel();
            let on_error = signal.clone();
            let (ready, started) = mpsc::sync_channel(0);
            let worker = thread::Builder::new()
                .name("nihonco-wasapi-loopback".into())
                .spawn(move || {
                    let OpenCapture {
                        stream,
                        buffer,
                        rate,
                        start,
                    } = match open_stream(on_error) {
                        Ok(stream) => stream,
                        Err(error) => {
                            let _ = ready.send(Err(error));
                            return Ok(None);
                        }
                    };
                    if ready.send(Ok(())).is_err() {
                        return Ok(None);
                    }
                    let duration = Duration::from_secs(u64::from(MAX_SECONDS));
                    let signal = receiver.recv_timeout(duration.saturating_sub(start.elapsed()));
                    let elapsed = start.elapsed().min(duration);
                    drop(stream);
                    match signal {
                        Ok(Signal::Stop) | Err(RecvTimeoutError::Timeout) => {
                            let mut samples = std::mem::take(&mut lock(&buffer)?.samples);
                            samples.resize(frames_at(rate, elapsed), 0.0);
                            Ok(Some(Captured { samples, rate }))
                        }
                        Ok(Signal::DeviceError(error)) => Err(CoreError::Audio(error)),
                        Ok(Signal::Cancel) | Err(RecvTimeoutError::Disconnected) => Ok(None),
                    }
                })
                .map_err(|error| CoreError::Audio(format!("无法启动电脑声音录制：{error}")))?;
            started
                .recv_timeout(Duration::from_secs(5))
                .map_err(|error| {
                    CoreError::Audio(match error {
                        RecvTimeoutError::Timeout => "启动电脑声音录制超时。".into(),
                        RecvTimeoutError::Disconnected => "电脑声音录制任务意外结束。".into(),
                    })
                })??;
            state.last_id = id;
            state.active = Some(Recording { id, signal, worker });
            Ok(id)
        }

        pub fn stop(&self, session_id: u32, temp_dir: &Path) -> CoreResult<VoiceCloneSampleDto> {
            let mut state = lock(&self.state)?;
            let recording = take_recording(&mut state, session_id)
                .ok_or_else(|| CoreError::Audio("当前没有可停止的电脑声音录制。".into()))?;
            let Captured { samples, rate } = recording
                .finish(Signal::Stop)?
                .ok_or_else(|| CoreError::Audio("电脑声音录制已取消。".into()))?;
            let (wav, duration_secs) = recording_wav(&samples, rate)?;
            let mut file = std::fs::create_dir_all(temp_dir)
                .and_then(|()| {
                    tempfile::Builder::new()
                        .prefix("system-audio-")
                        .suffix(".wav")
                        .tempfile_in(temp_dir)
                })
                .map_err(|error| {
                    CoreError::Audio(format!("无法创建电脑声音录制临时文件：{error}"))
                })?;
            file.write_all(&wav)
                .map_err(|error| CoreError::Audio(format!("无法保存电脑声音录制：{error}")))?;
            let mut sample = crate::voice_clone::inspect_sample(file.path())?;
            sample.duration_secs = Some(duration_secs);
            sample.preview_data_uri = Some(crate::voice_clone::audio_data_uri("audio/wav", &wav));
            state.sample_file = Some(file);
            Ok(sample)
        }

        pub fn cancel(&self, session_id: u32) -> CoreResult<()> {
            let mut state = lock(&self.state)?;
            if let Some(recording) = take_recording(&mut state, session_id) {
                let _ = recording.finish(Signal::Cancel);
            }
            Ok(())
        }
    }

    impl Drop for SystemAudioCapture {
        fn drop(&mut self) {
            if let Ok(state) = self.state.get_mut() {
                if let Some(recording) = state.active.take() {
                    let _ = recording.finish(Signal::Cancel);
                }
            }
        }
    }

    #[test]
    fn stopped_system_audio_preview_matches_the_saved_wav() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let capture = SystemAudioCapture::default();
        let (signal, receiver) = mpsc::channel();
        let worker = thread::spawn(move || {
            assert!(matches!(receiver.recv(), Ok(Signal::Stop)));
            Ok(Some(Captured { samples: vec![0.25; 48_000], rate: 16_000 }))
        });
        lock(&capture.state).unwrap().active = Some(Recording { id: 1, signal, worker });
        let dir = tempfile::tempdir().unwrap();
        let sample = capture.stop(1, dir.path()).unwrap();
        let preview = sample.preview_data_uri.unwrap();
        let wav = STANDARD.decode(preview.strip_prefix("data:audio/wav;base64,").unwrap()).unwrap();
        assert_eq!(wav, std::fs::read(sample.path).unwrap());
        assert_eq!(sample.duration_secs, Some(3.0));
    }

    impl Recording {
        fn finish(self, signal: Signal) -> CoreResult<Option<Captured>> {
            let _ = self.signal.send(signal);
            self.worker
                .join()
                .map_err(|_| CoreError::Audio("电脑声音录制任务意外结束。".into()))?
        }
    }

    fn take_recording(state: &mut CaptureState, id: u32) -> Option<Recording> {
        if state
            .active
            .as_ref()
            .is_some_and(|recording| recording.id == id)
        {
            return state.active.take();
        }
        None
    }

    fn lock<T>(mutex: &Mutex<T>) -> CoreResult<MutexGuard<'_, T>> {
        mutex
            .lock()
            .map_err(|_| CoreError::Audio("无法读取电脑声音录制状态。".into()))
    }

    #[derive(Default)]
    struct Buffer {
        samples: Vec<f32>,
        start: Option<Instant>,
        // Align packets across render idle periods, when WASAPI may send no packets.
        anchor: Option<(StreamInstant, usize)>,
    }

    fn frames_at(rate: u32, time: Duration) -> usize {
        (time.as_secs_f64() * f64::from(rate)).round() as usize
    }

    fn open_stream(on_error: Sender<Signal>) -> CoreResult<OpenCapture> {
        let host = cpal::host_from_id(cpal::HostId::Wasapi)
            .map_err(|error| CoreError::Audio(format!("无法初始化 WASAPI：{error}")))?;
        let device = host
            .default_output_device()
            .ok_or_else(|| CoreError::Audio("未找到 Windows 默认扬声器或耳机。".into()))?;
        let supported = device
            .default_output_config()
            .map_err(|error| CoreError::Audio(format!("无法读取默认播放设备格式：{error}")))?;
        let config = supported.config();
        let rate = config.sample_rate.0;
        let buffer = Arc::new(Mutex::new(Buffer::default()));
        // CPAL sets AUDCLNT_STREAMFLAGS_LOOPBACK when opening input on a WASAPI render device.
        let stream = match supported.sample_format() {
            SampleFormat::U8 => input_stream::<u8>(&device, &config, &buffer, on_error),
            SampleFormat::I16 => input_stream::<i16>(&device, &config, &buffer, on_error),
            SampleFormat::I32 => input_stream::<i32>(&device, &config, &buffer, on_error),
            SampleFormat::I64 => input_stream::<i64>(&device, &config, &buffer, on_error),
            SampleFormat::F32 => input_stream::<f32>(&device, &config, &buffer, on_error),
            _ => {
                return Err(CoreError::Audio(
                    "默认播放设备的音频格式暂不支持录制。".into(),
                ))
            }
        }?;
        let start = Instant::now();
        lock(&buffer)?.start = Some(start);
        stream
            .play()
            .map_err(|error| CoreError::Audio(format!("无法开始监听电脑声音：{error}")))?;
        Ok(OpenCapture {
            stream,
            buffer,
            rate,
            start,
        })
    }

    fn input_stream<T: SizedSample>(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        buffer: &Arc<Mutex<Buffer>>,
        on_error: Sender<Signal>,
    ) -> CoreResult<cpal::Stream>
    where
        f32: FromSample<T>,
    {
        let channels = usize::from(config.channels);
        let rate = config.sample_rate.0;
        let max_frames = (rate * MAX_SECONDS) as usize;
        let buffer = Arc::clone(buffer);
        device
            .build_input_stream(
                config,
                move |data: &[T], info| {
                    let Ok(mut buffer) = buffer.lock() else {
                        return;
                    };
                    let Some(start) = buffer.start else { return };
                    let ts = info.timestamp();
                    let (anchor, offset) = *buffer.anchor.get_or_insert_with(|| {
                        let delay = ts.callback.duration_since(&ts.capture).unwrap_or_default();
                        (
                            ts.capture,
                            frames_at(rate, start.elapsed().saturating_sub(delay)),
                        )
                    });
                    let packet_offset =
                        frames_at(rate, ts.capture.duration_since(&anchor).unwrap_or_default());
                    let position = offset.saturating_add(packet_offset).min(max_frames);
                    if position > buffer.samples.len() + 2 {
                        buffer.samples.resize(position, 0.0);
                    }
                    let remaining = max_frames - buffer.samples.len();
                    buffer
                        .samples
                        .extend(data.chunks_exact(channels).take(remaining).map(|frame| {
                            mix_frame(
                                frame.iter().copied().map(Sample::to_sample::<f32>),
                                channels,
                            )
                        }));
                },
                move |error| {
                    let _ =
                        on_error.send(Signal::DeviceError(format!("监听电脑声音中断：{error}")));
                },
                None,
            )
            .map_err(|error| {
                CoreError::Audio(format!("无法打开默认播放设备的 WASAPI Loopback：{error}"))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_interleaved_channels_to_mono() {
        let stereo = [0.5, 0.25, 0.5, -0.5, f32::NAN, 0.25];
        let (frames, _) = stereo.as_chunks::<2>();
        let mono: Vec<_> = frames
            .iter()
            .map(|frame| mix_frame(frame.iter().copied(), frame.len()))
            .collect();
        assert_eq!(mono, [0.375, 0.0, 0.125]);
    }

    #[test]
    fn keeps_native_rates_through_48_khz_and_caps_higher_rates() {
        for (input_rate, output_rate) in [(44_100, 44_100), (48_000, 48_000), (96_000, 48_000)] {
            let mut samples = vec![0.25; input_rate * 3];
            samples[input_rate] = -0.5;
            let (wav, seconds) = recording_wav(&samples, input_rate as u32).unwrap();
            assert_eq!(seconds, 3.0);
            assert_eq!(&wav[20..24], &[1, 0, 1, 0]);
            assert_eq!(&wav[34..36], &16u16.to_le_bytes());
            let decoded = crate::wav::decode_wav(&wav).unwrap();
            assert_eq!(decoded.sample_rate, output_rate as u32);
            assert_eq!(decoded.channels, 1);
            assert_eq!(decoded.samples.len(), output_rate * 3);
            if input_rate == output_rate {
                assert_eq!(
                    wav,
                    crate::wav::encode_wav_pcm16(&samples, input_rate as u32)
                );
            }
        }
    }

    #[test]
    fn rejects_short_and_silent_recordings() {
        assert!(recording_wav(&vec![0.25; 2 * 24_000], 24_000)
            .unwrap_err()
            .to_string()
            .contains("不足 3 秒"));
        assert!(recording_wav(&vec![0.0; 3 * 24_000], 24_000)
            .unwrap_err()
            .to_string()
            .contains("未检测到电脑发声"));
    }

    #[test]
    fn caps_wav_at_25_seconds_below_upload_limit() {
        let (wav, seconds) = recording_wav(&vec![0.25; 26 * 48_000], 48_000).unwrap();
        assert_eq!(seconds, 25.0);
        assert_eq!(wav.len(), 44 + 25 * 48_000 * 2);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a Windows playback device and microphone and plays a test tone"]
    fn wasapi_loopback_runs_with_always_on_microphone() {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        use cpal::SampleFormat;
        use nihonco_core::dto::{MicConfig, MicKeepAliveMode};
        use std::thread;
        use std::time::Duration;

        let mic = crate::mic::NativeMicRecorder::new(MicConfig {
            auto_downgrade_bluetooth: false,
            ..MicConfig::default()
        });
        let mic_status = mic.start_recording().expect("open default microphone");
        assert_eq!(mic_status.effective_mode, MicKeepAliveMode::AlwaysOn);
        assert!(mic_status.stream_open && mic_status.recording);

        let host = cpal::host_from_id(cpal::HostId::Wasapi).unwrap();
        let device = host
            .default_output_device()
            .expect("Windows default render device");
        let supported = device.default_output_config().unwrap();
        let config = supported.config();
        fn tone_stream<T: cpal::SizedSample + cpal::FromSample<f32>>(
            device: &cpal::Device,
            config: &cpal::StreamConfig,
        ) -> cpal::Stream {
            use cpal::traits::DeviceTrait;
            let mut phase = 0.0_f32;
            let step = std::f32::consts::TAU * 440.0 / config.sample_rate.0 as f32;
            let channels = usize::from(config.channels);
            device
                .build_output_stream(
                    config,
                    move |data: &mut [T], _| {
                        for frame in data.chunks_exact_mut(channels) {
                            frame.fill(T::from_sample(0.08 * phase.sin()));
                            phase = (phase + step) % std::f32::consts::TAU;
                        }
                    },
                    |error| panic!("test tone interrupted: {error}"),
                    None,
                )
                .unwrap()
        }
        let tone = match supported.sample_format() {
            SampleFormat::F32 => tone_stream::<f32>(&device, &config),
            SampleFormat::I16 => tone_stream::<i16>(&device, &config),
            SampleFormat::I32 => tone_stream::<i32>(&device, &config),
            SampleFormat::I64 => tone_stream::<i64>(&device, &config),
            SampleFormat::U8 => tone_stream::<u8>(&device, &config),
            other => panic!("unexpected default output sample format: {other}"),
        };
        eprintln!(
            "Render device: {}. Microphone: {:?}.",
            device.name().unwrap(),
            mic_status.device_name
        );
        let temp = tempfile::tempdir().unwrap();
        let capture = SystemAudioCapture::default();
        let id = capture
            .start()
            .expect("start loopback alongside microphone");
        assert!(capture.start().is_err());
        tone.play().unwrap();
        thread::sleep(Duration::from_secs(4));
        let sample = capture
            .stop(id, temp.path())
            .expect("save actual loopback audio");
        tone.pause().unwrap();
        let wav = crate::wav::decode_wav(&std::fs::read(&sample.path).unwrap()).unwrap();
        let output_rate = config.sample_rate.0.min(MAX_OUTPUT_RATE);
        assert_eq!((wav.sample_rate, wav.channels), (output_rate, 1));
        assert!(sample.duration_secs.unwrap() >= 4.0);
        assert!(sample
            .preview_data_uri
            .unwrap()
            .starts_with("data:audio/wav;base64,"));
        let second = output_rate as usize;
        let crossings = wav.samples[second..2 * second]
            .windows(2)
            .filter(|pair| pair[0] <= 0.0 && pair[1] > 0.0)
            .count();
        assert!(
            (430..=450).contains(&crossings),
            "expected 440 Hz, got {crossings} positive crossings"
        );
        let (mic_audio, mic_status) = mic
            .stop_recording()
            .expect("microphone records throughout loopback");
        assert!(
            mic_audio.duration_ms >= 3_800,
            "microphone captured {} ms",
            mic_audio.duration_ms
        );
        assert!(mic_status.stream_open && !mic_status.recording);

        let canceled_id = capture.start().expect("start a new recording");
        assert!(capture.stop(id, temp.path()).is_err());
        capture.cancel(canceled_id).unwrap();
        assert!(capture.stop(canceled_id, temp.path()).is_err());
        assert!(Path::new(&sample.path).is_file());
        eprintln!(
            "Loopback WAV: {:.2} s, {} bytes, {crossings} Hz. Concurrent microphone: {} ms.",
            sample.duration_secs.unwrap(),
            sample.size_bytes,
            mic_audio.duration_ms
        );

        let id = capture.start().expect("start recording for automatic stop");
        tone.play().unwrap();
        thread::sleep(Duration::from_millis(400));
        tone.pause().unwrap();
        thread::sleep(Duration::from_secs(u64::from(MAX_SECONDS)));
        let capped = capture
            .stop(id, temp.path())
            .expect("collect automatically stopped recording");
        assert_eq!(capped.duration_secs, Some(25.0));
        assert_eq!(capped.size_bytes, 44 + 25 * output_rate * 2);
        assert!(mic.status().unwrap().stream_open);
        eprintln!(
            "Automatic stop: exactly 25.00 s, {} bytes; microphone still open.",
            capped.size_bytes
        );
    }
}

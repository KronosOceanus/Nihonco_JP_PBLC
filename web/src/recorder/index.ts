const WAV_SAMPLE_RATE = 16_000;
export const MIN_RECORDING_MS = 300;

export interface RecordedAudio {
  wavBase64: string;
  durationMs: number;
}

interface Capture {
  stream?: MediaStream;
  context?: AudioContext;
  source?: MediaStreamAudioSourceNode;
  node?: AudioWorkletNode;
  chunks: Float32Array[];
  ready: boolean;
  flush?: { resolve: () => void; reject: (error: Error) => void };
  failure?: Error;
  closing?: Promise<void>;
}

export class MicRecorder {
  private capture: Capture | null = null;

  async start(): Promise<void> {
    if (this.capture) throw new Error("录音已启动");
    if (!navigator.mediaDevices?.getUserMedia) throw new Error("当前环境无法访问麦克风");

    const capture: Capture = { chunks: [], ready: false };
    this.capture = capture;
    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: { channelCount: 1, echoCancellation: true },
      });
      if (this.capture !== capture) {
        stream.getTracks().forEach((track) => track.stop());
        return;
      }
      capture.stream = stream;

      const context = new AudioContext();
      capture.context = context;
      await context.audioWorklet.addModule(new URL("./capture.worklet.js", import.meta.url));
      if (this.capture !== capture) return;

      const source = context.createMediaStreamSource(stream);
      capture.source = source;
      const node = new AudioWorkletNode(context, "nihonco-mic-capture", {
        channelCount: 1,
        channelCountMode: "explicit",
        channelInterpretation: "speakers",
      });
      capture.node = node;
      node.port.onmessage = ({ data }) => {
        if (data === "flushed") capture.flush?.resolve();
        if (data instanceof Float32Array) capture.chunks.push(data);
      };
      node.onprocessorerror = () => {
        capture.failure = new Error("麦克风音频处理失败");
        capture.flush?.reject(capture.failure);
      };
      source.connect(node);
      // The worklet outputs silence while keeping the input graph running.
      node.connect(context.destination);
      await context.resume();
      capture.ready = true;
    } catch (error) {
      await this.release(capture);
      throw error;
    }
  }

  async stop(): Promise<RecordedAudio> {
    const capture = this.capture;
    if (!capture?.ready || !capture.node || !capture.context || capture.flush) {
      throw new Error("麦克风尚未就绪");
    }

    const { node, context, chunks } = capture;
    try {
      if (capture.failure) throw capture.failure;
      await new Promise<void>((resolve, reject) => {
        const timeout = window.setTimeout(() => reject(new Error("读取录音超时")), 1500);
        capture.flush = {
          resolve: () => { clearTimeout(timeout); resolve(); },
          reject: (error) => { clearTimeout(timeout); reject(error); },
        };
        node.port.postMessage("flush");
      });
    } finally {
      await this.release(capture);
    }

    const frames = chunks.reduce((count, chunk) => count + chunk.length, 0);
    if (frames * 1000 < MIN_RECORDING_MS * context.sampleRate) {
      throw new Error(`录音至少需要 ${MIN_RECORDING_MS / 1000} 秒，请再试一次`);
    }

    const audio = new Float32Array(frames);
    let offset = 0;
    for (const chunk of chunks) {
      audio.set(chunk, offset);
      offset += chunk.length;
    }
    const samples = await resample(audio, context.sampleRate);
    return {
      wavBase64: encodeWav(samples),
      durationMs: Math.round(samples.length * 1000 / WAV_SAMPLE_RATE),
    };
  }

  async cancel(): Promise<void> {
    if (!this.capture) return;
    this.capture.flush?.reject(new Error("录音已取消"));
    await this.release(this.capture);
  }

  private release(capture: Capture): Promise<void> {
    if (capture.closing) return capture.closing;
    if (this.capture === capture) this.capture = null;
    capture.stream?.getTracks().forEach((track) => track.stop());
    capture.source?.disconnect();
    capture.node?.port.close();
    capture.node?.disconnect();
    capture.closing = capture.context?.close() ?? Promise.resolve();
    return capture.closing;
  }
}

async function resample(samples: Float32Array<ArrayBuffer>, sampleRate: number): Promise<Float32Array> {
  if (sampleRate === WAV_SAMPLE_RATE) return samples;
  const frames = Math.round(samples.length * WAV_SAMPLE_RATE / sampleRate);
  const offline = new OfflineAudioContext(1, frames, WAV_SAMPLE_RATE);
  const source = offline.createBufferSource();
  source.buffer = offline.createBuffer(1, samples.length, sampleRate);
  source.buffer.copyToChannel(samples, 0);
  source.connect(offline.destination);
  source.start();
  return (await offline.startRendering()).getChannelData(0);
}

function encodeWav(samples: Float32Array): string {
  const dataSize = samples.length * 2;
  const wav = new ArrayBuffer(44 + dataSize);
  const header = new DataView(wav);
  header.setUint32(0, 0x52494646); // RIFF
  header.setUint32(4, 36 + dataSize, true);
  header.setUint32(8, 0x57415645); // WAVE
  header.setUint32(12, 0x666d7420); // fmt
  header.setUint32(16, 16, true);
  header.setUint16(20, 1, true); // PCM
  header.setUint16(22, 1, true); // mono
  header.setUint32(24, WAV_SAMPLE_RATE, true);
  header.setUint32(28, WAV_SAMPLE_RATE * 2, true);
  header.setUint16(32, 2, true);
  header.setUint16(34, 16, true);
  header.setUint32(36, 0x64617461); // data
  header.setUint32(40, dataSize, true);
  for (let i = 0; i < samples.length; i++) {
    const sample = Math.max(-1, Math.min(1, samples[i]));
    header.setInt16(44 + i * 2, Math.round(sample * (sample < 0 ? 32768 : 32767)), true);
  }

  const bytes = new Uint8Array(wav);
  let binary = "";
  for (let offset = 0; offset < bytes.length; offset += 8192) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + 8192));
  }
  return btoa(binary);
}
